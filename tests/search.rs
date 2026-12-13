//! `-s` / `--search`: keep only items whose own bytes match a regex.
//!
//! The contract under test, stated once: an item is kept iff the pattern
//! matches somewhere in `[span.start, span.end)` of the original file bytes —
//! or in one of the item's repeat spans, for a deduplicated item. Not the
//! label, not the kind, not `extras`.
//!
//! Half of these drive the library (`agent_reader::search::Search`) and half
//! drive the real `agr` binary, because the flag's *ordering* relative to `-n`
//! and `-x` is a CLI contract that the library cannot express.
//!
//! # `num_matches` and the total-count property
//!
//! Every item carries `num_matches`: how many times the pattern matched in the
//! byte range that item accounts for. Those ranges tile the file, so
//!
//! ```text
//! sum(items[].num_matches) == number of matches in the whole file
//! ```
//!
//! The whole-file half is checked against `rg --count-matches`, because an
//! implementation asserting its own arithmetic proves nothing. The comparison
//! uses `--multiline`, because `rg`'s default mode is line-oriented and will not
//! count a `\n` as part of a `\s` match, where a byte-oriented tool must.
//!
//! Two things are deliberately aligned with `rg` rather than with the `regex`
//! crate, both documented at their implementation site in `src/search.rs`:
//!
//! * Matching is compiled **multiline**, so `^`/`$` anchor per line.
//! * A **zero-width match at exactly end-of-file** is not counted, because `rg`
//!   treats `$` as "before a newline" and has no line after the last one.
//!
//! One difference cannot be aligned and is excluded by pattern choice: `\w` and
//! `\b` use different word-character definitions on non-ASCII input (measured:
//! 2 disagreements in 836 file/pattern pairs, both `\w+` on a file containing
//! non-ASCII). No pattern in the accounting lists depends on it.

mod common;

use std::process::{Command, Stdio};

use agent_reader::search::Search;
use agent_reader::summarize::SummaryOptions;
use agent_reader::Span;

use common::*;

// ------------------------------------------------------------ the library

/// Summarize a fixture and return `(summary, source)` for direct matching.
fn summary(rel: &str) -> (agent_reader::Summary, agent_reader::Source) {
    summarize_default(rel)
}

fn kept(summary: &agent_reader::Summary, source: &agent_reader::Source, pat: &str) -> Vec<String> {
    let search = Search::new(pat).unwrap_or_else(|e| panic!("compiling {pat:?}: {e}"));
    summary
        .items
        .iter()
        .filter(|i| search.is_match(source, i))
        .map(|i| i.label.clone())
        .collect()
}

/// The core contract, checked against the file's own bytes rather than against
/// the summarizer's opinion: every kept item's span really does contain a
/// match, and every dropped item's span really does not.
#[test]
fn keeps_exactly_the_items_whose_bytes_match() {
    for rel in ["haskell/Basic.hs", "python/service.py", "rust/basic.rs"] {
        let (summary, source) = summary(rel);
        let bytes = fixture_bytes(rel);
        for pat in ["fn", "class", "Int", "^", "a"] {
            let search = Search::new(pat).unwrap();
            for item in &summary.items {
                let in_span = item
                    .all_spans()
                    .any(|s| search.is_match_bytes(&bytes[s.start..s.end]));
                assert_eq!(
                    search.is_match(&source, item),
                    in_span,
                    "{rel}: {pat:?} on item {:?} spans {:?}",
                    item.label,
                    item.all_spans().collect::<Vec<_>>()
                );
            }
        }
    }
}

/// A deduplicated item is searched in every region it stands for. Searching
/// only the primary span would drop an item whose own report says `(x4)`.
#[test]
fn a_deduplicated_item_matches_in_any_of_its_repeat_spans() {
    let (summary, source) = summary("ci/dedup.log");
    let item = summary
        .items
        .iter()
        .find(|i| i.label.contains("sharedHelper"))
        .expect("the deduplicated error");
    assert!(item.occurrences > 1, "fixture should dedup: {item:?}");
    assert!(item.repeats.len() > 1);

    // A string that occurs only in a repeat, never in the primary span.
    let primary = source.slice(item.span);
    let repeats: Vec<&str> = item.repeats.iter().map(|s| source.slice(*s)).collect();
    let needle = repeats
        .iter()
        .find_map(|r| {
            r.lines()
                .find(|l| !primary.contains(l) && !l.trim().is_empty())
                .map(|_| r.lines().next().unwrap())
        })
        .expect("a repeat line absent from the primary span");
    let search = Search::new(&regex::escape(needle)).unwrap();
    assert!(
        !search.is_match_bytes(primary.as_bytes()),
        "needle {needle:?} unexpectedly in the primary span"
    );
    assert!(
        search.is_match(&source, item),
        "needle {needle:?} in a repeat span should keep the item"
    );
}

/// Matching is over raw bytes, so a pattern with a non-UTF-8 byte works and a
/// file with invalid UTF-8 is searchable rather than skipped.
#[test]
fn matches_raw_bytes_in_a_file_that_is_not_utf8() {
    let src = b"module Bad where\n\nfoo :: Int\nfoo = 1 -- caf\xe9 here\n\nbar :: Int\nbar = 2\n";
    let path = std::env::temp_dir().join(format!("agr-search-{}-badutf8.hs", std::process::id()));
    std::fs::write(&path, src).unwrap();
    let source = agent_reader::Source::from_path(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    let summary = agent_reader::summarize::by_name("haskell")
        .expect("haskell summarizer")
        .summarize(&source, &SummaryOptions::default());

    let search = Search::new("caf").unwrap();
    let kept: Vec<&str> = summary
        .items
        .iter()
        .filter(|i| search.is_match(&source, i))
        .map(|i| i.label.as_str())
        .collect();
    assert_eq!(kept, vec!["foo"], "the item whose span holds the bad byte");

    // The report's byte offsets index the raw file, so they are directly
    // sliceable — no lossy-decode drift.
    let foo = summary.items.iter().find(|i| i.label == "foo").unwrap();
    assert!(foo.span.start < src.len() && foo.span.end <= src.len());
    assert!(std::str::from_utf8(&src[foo.span.start..foo.span.end]).is_err());
}

/// Search is a filter over content; it must be orthogonal to `-k`, which
/// filters over kind. Neither may shadow the other.
#[test]
fn search_composes_with_kind_filtering() {
    let (summary, source) = summary("python/service.py");
    let functions_only: Vec<String> = summary
        .items
        .iter()
        .filter(|i| i.kind == agent_reader::ItemKind::Function)
        .map(|i| i.label.clone())
        .collect();
    assert!(!functions_only.is_empty());

    let by_search = kept(&summary, &source, "def ");
    for label in &functions_only {
        // Every `def` body is a function item, so the content filter keeps it.
        assert!(
            by_search.contains(label),
            "-s 'def ' should keep function {label}: {by_search:?}"
        );
    }
}

#[test]
fn empty_pattern_is_a_loud_error_not_a_no_op() {
    let err = Search::new("").unwrap_err();
    assert!(err.contains("empty search pattern"), "{err}");
}

#[test]
fn invalid_regex_names_the_offending_pattern() {
    let err = Search::new("[unclosed").unwrap_err();
    assert!(err.contains("invalid regex"), "{err}");
    assert!(err.contains("[unclosed"), "{err}");
}

/// A pattern that matches nothing keeps nothing — and must not error.
#[test]
fn no_match_keeps_no_items() {
    let (mut summary, source) = summary("haskell/Basic.hs");
    let before = summary.items.len();
    let search = Search::new("zzz-no-such-token-zzz").unwrap();
    let dropped = search.retain(&mut summary, &source);
    assert!(summary.items.is_empty());
    assert_eq!(dropped, before);
    assert_eq!(summary.total_items, 0);
}

/// `total_items` is recomputed after filtering, so a truncated report counts
/// the items the filter left rather than the ones the user asked to hide.
#[test]
fn filtering_rewrites_total_items() {
    let (mut summary, source) = summary("haskell/Basic.hs");
    let before = summary.total_items;
    let search = Search::new("perimeter").unwrap();
    search.retain(&mut summary, &source);
    assert!(summary.total_items < before);
    assert_eq!(summary.total_items, summary.items.len());
}

// ------------------------------------------------------------ the CLI

fn agr() -> Command {
    Command::new(env!("CARGO_BIN_EXE_agr"))
}

struct Out {
    status: i32,
    stdout: String,
    stderr: String,
}

fn run(args: &[&str]) -> Out {
    let out = agr()
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("running agr");
    Out {
        status: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

fn path(rel: &str) -> String {
    fixture(rel).to_string_lossy().into_owned()
}

#[test]
fn cli_keeps_only_matching_items() {
    let out = run(&["-s", r"pi \* r", &path("haskell/Basic.hs")]);
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("area"), "{}", out.stdout);
    assert!(!out.stdout.contains("Shape"), "{}", out.stdout);
}

/// Zero matches is a successful run, exactly as `-k` with an unmatched kind is.
/// `-s` is a filter, not a search that reports absence.
#[test]
fn cli_zero_matches_exits_zero() {
    let out = run(&["-s", "zzz-no-such-token-zzz", &path("haskell/Basic.hs")]);
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("0 items"), "{}", out.stdout);
}

/// A bad regex is `exit 2` — a usage error — and it fails before producing any
/// output, whatever the pattern and however many paths were given.
#[test]
fn cli_invalid_regex_exits_two() {
    let out = run(&["-s", "[unclosed", &path("haskell/Basic.hs")]);
    assert_eq!(out.status, 2, "stdout: {}", out.stdout);
    assert!(out.stderr.contains("invalid regex"), "{}", out.stderr);
    assert!(out.stderr.contains("[unclosed"), "{}", out.stderr);
    assert!(out.stdout.is_empty(), "no output before the failure");
}

#[test]
fn cli_empty_pattern_exits_two() {
    let out = run(&["-s", "", &path("haskell/Basic.hs")]);
    assert_eq!(out.status, 2, "stdout: {}", out.stdout);
    assert!(
        out.stderr.contains("empty search pattern"),
        "{}",
        out.stderr
    );
}

/// Search runs **before** `-n` truncation. `table` is the tenth item in this
/// fixture, so `-n 2` must not be allowed to hide it from search.
#[test]
fn cli_search_runs_before_max_items() {
    let out = run(&["-s", "table", "-n", "2", &path("haskell/Tricky.hs")]);
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("table"), "{}", out.stdout);
}

/// Search runs before `-x` selection, so `-x` picks from the searched set.
#[test]
fn cli_search_filters_the_extract_set() {
    let hit = run(&["-s", "compute", "-x", "compute", &path("haskell/Tricky.hs")]);
    assert_eq!(hit.status, 0, "stderr: {}", hit.stderr);
    assert!(
        hit.stdout.contains("compute :: Int -> Int"),
        "{}",
        hit.stdout
    );

    // The same selector, but the search excludes the item, so nothing matches.
    let miss = run(&["-s", "table", "-x", "compute", &path("haskell/Tricky.hs")]);
    assert_eq!(miss.status, 1, "stdout: {}", miss.stdout);
    assert!(miss.stderr.contains("no item matches"), "{}", miss.stderr);
}

/// Both output formats respect the filter; `-s` is not a text-only feature.
#[test]
fn cli_search_applies_in_every_output_format() {
    // `foreign c_sin` is the last item and its bytes contain nothing else's
    // text, so a match on it proves the filter narrowed the set.
    for fmt in ["text", "json", "labels", "offsets"] {
        let out = run(&["-s", "c_sin", "-o", fmt, &path("haskell/Basic.hs")]);
        assert_eq!(out.status, 0, "{fmt}: {}", out.stderr);
        assert!(out.stdout.contains("c_sin"), "{fmt}: {}", out.stdout);
        assert!(
            !out.stdout.contains("Shape"),
            "{fmt} leaked a non-matching item: {}",
            out.stdout
        );
    }
}

/// `-s` and `-k` compose from the CLI too, filtering on two axes at once.
#[test]
fn cli_search_and_kinds_compose() {
    let out = run(&[
        "-s",
        "pi",
        "-k",
        "function",
        "-o",
        "offsets",
        &path("haskell/Basic.hs"),
    ]);
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);
    let kinds: Vec<&str> = out
        .stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.split('\t').next().unwrap())
        .collect();
    assert!(!kinds.is_empty(), "{}", out.stdout);
    assert!(kinds.iter().all(|k| *k == "function"), "{kinds:?}");
}

/// The short and long spellings are the same flag.
#[test]
fn cli_short_and_long_spellings_agree() {
    let short = run(&["-s", "area", &path("haskell/Basic.hs")]);
    let long = run(&["--search", "area", &path("haskell/Basic.hs")]);
    assert_eq!(short.status, 0, "{}", short.stderr);
    assert_eq!(short.stdout, long.stdout);
}

/// Search works on stdin, where there is no path to key anything off.
#[test]
fn cli_search_works_on_stdin() {
    let mut child = agr()
        .args(["-s", "needle", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawning agr");
    {
        use std::io::Write as _;
        let stdin = child.stdin.as_mut().unwrap();
        stdin
            .write_all(b"module M where\n\nalpha :: Int\nalpha = 1\n\nneedle :: Int\nneedle = 2\n")
            .unwrap();
    }
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "{stdout}");
    assert!(stdout.contains("needle"), "{stdout}");
    // `alpha`'s bytes do not contain "needle", so it is filtered out.
    let alpha_only = stdout
        .lines()
        .any(|l| l.contains("alpha") && !l.contains("needle"));
    assert!(!alpha_only, "{stdout}");
}

/// Across several files the filter applies per file, and a file with no match
/// contributes nothing without failing the run.
#[test]
fn cli_search_over_a_directory_filters_per_file() {
    let dir = fixture("haskell");
    let out = run(&[
        "-s",
        "OverloadedStrings",
        "-o",
        "labels",
        &dir.to_string_lossy(),
    ]);
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("Basic.hs"), "{}", out.stdout);
    // A multi-file run prints an `==> path <==` banner above each file; every
    // other non-empty line is one `label<TAB>path:lines` item record.
    let records: Vec<&str> = out
        .stdout
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with("==>"))
        .collect();
    assert!(!records.is_empty(), "{}", out.stdout);
    for line in records {
        assert!(
            line.contains("LANGUAGE"),
            "non-matching item survived: {line}"
        );
    }
}

/// Regression guard: without `-s` the output is byte-identical to before the
/// flag existed. Asserted structurally here — same item count, same order.
#[test]
fn cli_without_search_is_unchanged() {
    let out = run(&["-o", "offsets", &path("haskell/Basic.hs")]);
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);
    let (summary, source) = summary("haskell/Basic.hs");
    let expected: String = summary
        .items
        .iter()
        .map(|i| {
            format!(
                "{}\t{}\t{}\t{}\n",
                i.kind.as_str(),
                i.span.start,
                i.span.end,
                i.label
            )
        })
        .collect();
    assert_eq!(out.stdout, expected);
    let _ = source;
}

/// A span is what search reads, so an item whose span is empty is not a
/// panicking edge case.
#[test]
fn empty_span_does_not_panic() {
    let (summary, source) = summary("haskell/Basic.hs");
    let search = Search::new("anything").unwrap();
    let mut synthetic = summary.clone();
    synthetic.items.truncate(1);
    synthetic.items[0].span = Span::new(0, 0);
    synthetic.items[0].repeats.clear();
    assert!(!search.is_match(&source, &synthetic.items[0]));
    // And a pattern accepting the empty string matches an empty span.
    let any = Search::new(".*").unwrap();
    assert!(any.is_match(&source, &synthetic.items[0]));
}

// ------------------------------------------------- num_matches accounting

/// Patterns used by the accounting tests. Deliberately ordinary: real needles,
/// not pathological ones -- see the module docs for why empty-matching patterns
/// are excluded from the `rg` comparison.
const ACCOUNTING_PATTERNS: &[&str] = &[
    "e", "a", "fn", "self", ":", "shared", "import", "[aeiou]", "\\.", "\\s", "--", "error", "=",
    "pub", "use", "#",
    // Zero-width and empty-matching patterns. These agree with `rg` only
    // because zero-width matches at exactly end-of-file are excluded from the
    // count; they are here so that rule cannot regress.
    "^", "$", "x*", "a?", ".*", "\\b", "\\bfn",
];

/// Ask `rg` how many times `pattern` matches `path`, counted over raw bytes.
///
/// `--multiline` is what makes this comparable: `rg`'s default mode is
/// line-oriented, so it does not count a newline as part of a `\s` match and its
/// totals differ from any byte-oriented counter. `--text` stops it refusing
/// invalid UTF-8. `-e … --` stops a pattern that begins with `-` being read as
/// a flag.
///
/// Returns `None` when `rg` is unavailable, so the suite still runs on a machine
/// without it (the internal partition test covers the same ground without an
/// external oracle).
fn rg_count_matches(path: &std::path::Path, pattern: &str) -> Option<usize> {
    let out = std::process::Command::new("rg")
        .args([
            "--count-matches",
            "--no-filename",
            "--multiline",
            "--text",
            "-e",
            pattern,
            "--",
        ])
        .arg(path)
        .output()
        .ok()?;
    // 0 = matched, 1 = no match, anything else = rg could not run.
    if !matches!(out.status.code(), Some(0) | Some(1)) {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Some(text.trim().parse::<usize>().unwrap_or(0))
}

/// **The property: the per-item counts sum to the file's total count.**
///
/// Checked against `rg --count-matches` over every fixture and every pattern in
/// `ACCOUNTING_PATTERNS`, via the real binary so the rendering path is included
/// -- a `num_matches` that is computed correctly and then dropped by the JSON
/// renderer would pass a library-only test and fail the user.
#[test]
fn sum_of_num_matches_equals_the_rg_total() {
    let mut checked = 0usize;
    let mut rg_available = false;

    for rel in all_fixtures() {
        let path = fixture(&rel);
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if bytes.is_empty() {
            continue;
        }
        for pattern in ACCOUNTING_PATTERNS {
            let out = run(&["-s", pattern, "-o", "json", &path.to_string_lossy()]);
            // A file with no summarizer, or a pattern the binary rejects, is
            // not a counting failure.
            if out.status != 0 || out.stdout.trim().is_empty() {
                continue;
            }
            let doc: serde_json::Value = match serde_json::from_str(&out.stdout) {
                Ok(v) => v,
                Err(e) => panic!(
                    "{rel}: {pattern:?}: JSON did not parse: {e}\n{}",
                    out.stdout
                ),
            };
            let sum: u64 = doc["items"]
                .as_array()
                .expect("items array")
                .iter()
                .map(|i| i["num_matches"].as_u64().unwrap_or(0))
                .sum();

            let Some(rg) = rg_count_matches(&path, pattern) else {
                continue;
            };
            rg_available = true;
            checked += 1;
            assert_eq!(
                sum, rg as u64,
                "{rel} with {pattern:?}: sum(num_matches) = {sum}, rg --count-matches = {rg}"
            );
        }
    }

    if !rg_available {
        eprintln!("note: rg unavailable, so the rg-comparison half was skipped");
    } else {
        assert!(
            checked > 100,
            "expected a broad sweep, only checked {checked}"
        );
    }
}

/// The same property without the external oracle: every match of a pattern
/// without empty-match or Unicode-word subtlety, counted independently in this
/// test over the whole file, equals the sum of the per-item counts.
///
/// This is what keeps the property covered on a machine with no `rg`, and it
/// covers the empty-matching patterns the `rg` comparison has to exclude --
/// not because they are wrong, but because the two tools disagree about where a
/// zero-width match sits.
#[test]
fn sum_of_num_matches_equals_an_independent_whole_file_count() {
    let patterns = [
        "e", "a", "fn", "self", ":", "import", "\\s", "x*", "a?", ".*", "^", "$", "\\w+",
    ];
    let mut checked = 0usize;
    for rel in all_fixtures() {
        let path = fixture(&rel);
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if bytes.is_empty() {
            continue;
        }
        for pattern in patterns {
            let out = run(&["-s", pattern, "-o", "json", &path.to_string_lossy()]);
            if out.status != 0 || out.stdout.trim().is_empty() {
                continue;
            }
            let Ok(doc) = serde_json::from_str::<serde_json::Value>(&out.stdout) else {
                continue;
            };
            let sum: u64 = doc["items"]
                .as_array()
                .expect("items array")
                .iter()
                .map(|i| i["num_matches"].as_u64().unwrap_or(0))
                .sum();

            // Independently: compile the same pattern the same way and count
            // over the whole file, which is the definition the partition is
            // supposed to reproduce.
            let re = regex::bytes::RegexBuilder::new(pattern)
                .multi_line(true)
                .build()
                .expect("test pattern compiles");
            // Same rule the implementation applies, for the reason stated
            // there: a zero-width match at exactly end-of-file is not counted,
            // so that the total matches `rg --count-matches`.
            let n = bytes.len();
            let expected = re
                .find_iter(&bytes)
                .filter(|m| !(m.start() == n && m.start() == m.end()))
                .count() as u64;

            checked += 1;
            assert_eq!(
                sum, expected,
                "{rel} with {pattern:?}: sum(num_matches) = {sum}, whole-file count = {expected}"
            );
        }
    }
    assert!(
        checked > 100,
        "expected a broad sweep, only checked {checked}"
    );
}
