//! CLI behaviour: detection, exit codes, the four output formats, stdin, and
//! multi-file handling.
//!
//! These run the real `agr` binary, because they are about the command-line
//! contract rather than about a summarizer's internals. Everything else in the
//! suite drives the library directly.

mod common;

use std::io::Write;
use std::process::{Command, Stdio};

use common::*;

/// `agr` under test: the binary Cargo built for this test run.
fn agr() -> Command {
    Command::new(env!("CARGO_BIN_EXE_agr"))
}

struct Output {
    status: i32,
    stdout: String,
    stderr: String,
}

fn run(args: &[&str]) -> Output {
    run_with_stdin(args, None)
}

fn run_with_stdin(args: &[&str], stdin: Option<&[u8]>) -> Output {
    let mut cmd = agr();
    cmd.args(args);
    cmd.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = cmd.spawn().expect("spawning agr");
    if let Some(bytes) = stdin {
        child
            .stdin
            .as_mut()
            .expect("stdin is piped")
            .write_all(bytes)
            .expect("writing stdin");
    }
    let out = child.wait_with_output().expect("waiting for agr");
    Output {
        status: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

fn path(rel: &str) -> String {
    fixture(rel).to_string_lossy().into_owned()
}

// ------------------------------------------------------------ exit codes

/// Success is 0 for a file the tool understands.
#[test]
fn exit_zero_on_a_recognized_file() {
    let out = run(&[&path("markdown/Guide.md")]);
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("Agent Reader Guide"));
}

/// Binary content is exit 1 — "I could not do the job" — distinct from "I
/// crashed", which is exit 2 so a script can tell the two apart.
///
/// Plain prose is *not* an error any more: the generic text summarizer claims
/// any text file, so the only content left unsummarizable is binary.
#[test]
fn exit_one_on_binary_content() {
    let dir = std::env::temp_dir().join(format!("agr-cli-{}-unrec", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("blob.weird");
    std::fs::write(&file, [0u8, 1, 2, 3, b'b', b'i', b'n', 0xff, 0xfe, 0x00]).unwrap();

    let out = run(&[&file.to_string_lossy()]);
    assert_eq!(
        out.status, 1,
        "stdout: {} stderr: {}",
        out.stdout, out.stderr
    );
    assert!(
        out.stderr.contains("binary"),
        "stderr should say why: {}",
        out.stderr
    );
}

/// Plain text with no markup is summarized by the generic fallback rather than
/// rejected, and the summary admits its own low confidence.
#[test]
fn plain_prose_falls_back_to_the_text_summarizer() {
    let dir = std::env::temp_dir().join(format!("agr-cli-{}-prose", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("prose.weird");
    std::fs::write(&file, "just some prose\n\nwith no structure at all\n").unwrap();

    // `-b 0` because this file is far under the default passthrough limit, and
    // this test is about *detection*, not about which of the two cheap answers
    // wins. Passing it through is the assertion of a different test.
    let out = run(&["-b", "0", &file.to_string_lossy()]);
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("(text)"),
        "prose should be claimed by the generic text summarizer: {}",
        out.stdout
    );
    assert!(
        out.stdout.contains("low_confidence=true"),
        "a guessed segmentation must say it is a guess: {}",
        out.stdout
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Errors — a missing file, a bad `--type`, a bad `--kinds` — are exit 2.
#[test]
fn exit_two_on_an_error() {
    let missing = run(&[&path("does/not/exist.hs")]);
    assert_eq!(missing.status, 2, "a missing file is an error");

    let bad_type = run(&["--type", "nope", &path("markdown/Guide.md")]);
    assert_eq!(bad_type.status, 2, "an unknown --type is an error");

    let bad_kind = run(&["-k", "nope", &path("markdown/Guide.md")]);
    assert_eq!(bad_kind.status, 2, "an unknown -k is an error");
}

/// `--list-formats` exits 0 and prints every registered format.
#[test]
fn list_formats_lists_every_format() {
    let out = run(&["--list-formats"]);
    assert_eq!(out.status, 0);
    for name in [
        "haskell",
        "gha",
        "ci-log",
        "diff",
        "markdown",
        "javascript",
        "python",
        "rust",
        "text",
    ] {
        assert!(
            out.stdout.contains(name),
            "--list-formats must mention {name}: {}",
            out.stdout
        );
    }
}

/// `--list-formats` and the `-k` parser are the same list.
///
/// They were not, and the drift was user-visible: the Actions summarizers emit
/// `job` and `step`, but `-k step run.log` exited 2 with "unknown item kind" for
/// an item the tool had just printed. Both now read `ItemKind::ALL`.
#[test]
fn every_listed_kind_is_accepted_by_k() {
    let listed = run(&["--list-formats"]);
    assert_eq!(listed.status, 0);
    let kinds: Vec<String> = listed
        .stdout
        .lines()
        .skip_while(|l| !l.starts_with("kinds:"))
        .skip(1)
        .map(|l| l.trim().to_owned())
        .filter(|l| !l.is_empty())
        .collect();
    assert!(!kinds.is_empty(), "no kinds listed:\n{}", listed.stdout);
    for kind in &kinds {
        let out = run(&["-k", kind, &path("haskell/Basic.hs")]);
        assert_eq!(
            out.status, 0,
            "-k {kind} is listed by --list-formats but rejected: {}",
            out.stderr
        );
    }
    for kind in [
        "job",
        "step",
        "interface",
        "method",
        "const",
        "export",
        "declare",
        "struct",
        "impl",
        "trait",
        "mod",
        "macro",
        "static",
        "file",
        "hunk",
        "main",
        "doc",
    ] {
        assert!(
            kinds.iter().any(|k| k == kind),
            "{kind} is missing from {kinds:?}"
        );
    }
}

/// `--list-formats` prints the names `-k` accepts, so it must not print one
/// twice. `type` and `class` each name two internal kinds (Haskell's
/// `TypeAlias`/`TypeClass` and Rust's/Go's/… `TypeDecl`/`Class`), and printing
/// both advertised a distinction the CLI cannot express.
#[test]
fn kind_names_are_listed_once() {
    let listed = run(&["--list-formats"]);
    assert_eq!(listed.status, 0);
    let kinds: Vec<&str> = listed
        .stdout
        .lines()
        .skip_while(|l| !l.starts_with("kinds:"))
        .skip(1)
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    for kind in &kinds {
        assert!(
            seen.insert(*kind),
            "{kind} is listed more than once in {kinds:?}"
        );
    }
}

/// `-k type` must select a Rust `type` alias and `-k class` a Python class.
///
/// Both used to return **zero items**, because `kind_from_str` took the first
/// kind whose name matched and `type` resolves to Haskell's `TypeAlias` before
/// Rust's `TypeDecl` (likewise `class` → `TypeClass` before `Class`). The
/// second spelling was unreachable by name, so the filter silently returned an
/// empty summary on the three highest-value languages — a wrong answer, not a
/// missing feature.
#[test]
fn kind_names_that_collide_across_languages_both_work() {
    // Rust: a `type` alias.
    let rust = run(&["-k", "type", &path("rust/basic.rs")]);
    assert_eq!(rust.status, 0, "{}", rust.stderr);
    assert!(
        !rust.stdout.contains("0 items"),
        "-k type returned an empty summary on a Rust file:\n{}",
        rust.stdout
    );
    assert!(
        rust.stdout.contains("[1 type]"),
        "-k type on a Rust file did not yield exactly its type alias:\n{}",
        rust.stdout
    );

    // Python: classes.
    let py = run(&["-k", "class", &path("python/shapes.py")]);
    assert_eq!(py.status, 0, "{}", py.stderr);
    assert!(
        !py.stdout.contains("0 items"),
        "-k class returned an empty summary on a Python file:\n{}",
        py.stdout
    );

    // The Haskell spellings must still work.
    let hs_type = run(&["-k", "type", &path("haskell/Basic.hs")]);
    assert!(
        !hs_type.stdout.contains("0 items"),
        "-k type lost the Haskell type synonym:\n{}",
        hs_type.stdout
    );
    let hs_class = run(&["-k", "class", &path("haskell/Basic.hs")]);
    assert!(
        !hs_class.stdout.contains("0 items"),
        "-k class lost the Haskell type class:\n{}",
        hs_class.stdout
    );
}

/// `-k` must reach the Actions summarizers.
///
/// Neither consulted `SummaryOptions::kinds`, so `-k error` on a run log
/// printed every job, step, failure and warning as if the flag were absent.
#[test]
fn kind_filter_applies_to_actions_logs() {
    for fixture in ["gha/run.log", "gha/job-log.log"] {
        let all = run(&[&path(fixture)]);
        let filtered = run(&["-k", "error", &path(fixture)]);
        assert_eq!(filtered.status, 0, "{}", filtered.stderr);

        // The header line prints `<linesN> lines, <itemsN> items`, after the
        // marker line.
        let item_count = |s: &str| -> usize {
            s.lines()
                .nth(1)
                .and_then(|l| l.split(',').nth(1))
                .and_then(|f| f.trim().strip_suffix(" items"))
                .and_then(|n| n.parse().ok())
                .unwrap_or_else(|| panic!("no item count in:\n{s}"))
        };
        assert!(
            item_count(&filtered.stdout) < item_count(&all.stdout),
            "-k error did not filter {fixture}: {} vs {} items\n{}",
            item_count(&filtered.stdout),
            item_count(&all.stdout),
            filtered.stdout
        );

        // And every surviving item really is an error.
        let body: Vec<&str> = filtered
            .stdout
            .lines()
            .filter(|l| l.starts_with("-- "))
            .collect();
        assert!(
            !body.is_empty() && body.iter().all(|l| l.trim() == "-- error"),
            "-k error kept non-error sections in {fixture}: {body:?}"
        );
    }
}

/// `--failures-only` keeps everything on a format that has no failures.
///
/// The help text says "for other formats everything is kept" and
/// `docs/formats.md` says it is "implemented for every format". It instead
/// retained only diagnostics, of which a source file has none, so a Rust or
/// diff file summarized to **zero items**.
#[test]
fn failures_only_keeps_source_formats() {
    for fixture in ["rust/basic.rs", "diff/review.diff", "python/shapes.py"] {
        let plain = run(&[&path(fixture)]);
        let filtered = run(&["--failures-only", &path(fixture)]);
        assert_eq!(filtered.status, 0, "{}", filtered.stderr);
        assert!(
            !filtered.stdout.contains("0 items"),
            "--failures-only emptied {fixture}:\n{}",
            filtered.stdout
        );
        assert_eq!(
            filtered.stdout, plain.stdout,
            "--failures-only changed the output of {fixture}, which has no failures"
        );
    }

    // And it must still do its job where failures exist: the section item and
    // its notes go, the diagnostics stay.
    let log = run(&["--failures-only", &path("ci/build.log")]);
    let sections: Vec<&str> = log
        .stdout
        .lines()
        .filter(|l| l.starts_with("-- "))
        .collect();
    assert!(
        !sections.is_empty() && sections.iter().all(|l| !l.contains("section")),
        "--failures-only kept log sections: {:?}",
        sections
    );
    assert!(
        sections.iter().any(|l| l.contains("error")),
        "--failures-only dropped the errors it exists to keep: {:?}",
        sections
    );
}

/// Multi-file `-o json` must be one parseable JSON document.
///
/// It was a concatenation of objects, which `json.load` and `jq` both reject
/// with "Extra data" — so the primary programmatic output path was unusable on
/// the directory walk that is the main way to use the tool.
#[test]
fn multi_file_json_is_one_document() {
    let out = run(&[
        "-b",
        "0",
        "-o",
        "json",
        &path("rust/basic.rs"),
        &path("python/shapes.py"),
    ]);
    assert_eq!(out.status, 0, "{}", out.stderr);
    let trimmed = out.stdout.trim();
    assert!(
        trimmed.starts_with('[') && trimmed.ends_with(']'),
        "multi-file JSON is not an array:\n{}",
        &trimmed[..trimmed.len().min(200)]
    );
    // Two summaries, separated by a comma on its own line.
    assert_eq!(
        out.stdout.matches("\n{").count(),
        2,
        "expected two summaries:\n{}",
        out.stdout
    );

    // A single file stays a bare object, which existing consumers rely on.
    let one = run(&["-o", "json", &path("rust/basic.rs")]);
    assert!(
        one.stdout.trim_start().starts_with('{'),
        "single-file JSON stopped being a bare object"
    );
}

/// `gha-job` is a real format: it is what detection reports, and `-t` accepts it.
#[test]
fn gha_job_is_a_registered_format() {
    let listed = run(&["--list-formats"]);
    assert!(
        listed.stdout.lines().any(|l| l.trim() == "gha-job"),
        "gha-job is missing from --list-formats"
    );
    let forced = run(&["-t", "gha-job", &path("gha/job-log.log")]);
    assert_eq!(
        forced.status, 0,
        "-t gha-job was rejected: {}",
        forced.stderr
    );
    assert!(
        forced.stdout.contains("gha-job"),
        "-t gha-job did not report the shape it was forced to:\n{}",
        forced.stdout
    );
}

/// A Rust file is summarized by the `rust` format, and its `fn`s are separate
/// items rather than one flat region per `impl`.
///
/// This is the issue's acceptance criterion driven through the real binary:
/// `agr` on an impl-heavy `.rs` reports each `fn` as its own item nested under
/// its `impl`.
#[test]
fn rust_files_are_summarized_with_fns_nested_under_impls() {
    let fixture = path("rust/basic.rs");
    let out = run(&[&fixture]);
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("(rust)"),
        "detection must claim .rs: {}",
        out.stdout
    );

    // Each method of `impl<T> Pool<T>` is its own item, indented one level in:
    // the report's nesting is what distinguishes this from the fallback.
    // A nested item's report line is `    <lines>  <label>`: four spaces of
    // depth against a top-level item's one.
    let nested: Vec<&str> = out
        .stdout
        .lines()
        .filter(|l| l.starts_with("    ") && !l.starts_with("-- "))
        .filter_map(|l| l.trim().split_once("  ").map(|(_, label)| label))
        .collect();
    for name in ["new", "open", "close", "len", "is_empty"] {
        assert!(
            nested.contains(&name),
            "{name} must be a nested item, not a flat line: {}",
            out.stdout
        );
    }
    assert!(out.stdout.contains("Pool<T>"), "{}", out.stdout);
    assert!(
        out.stdout.contains("fmt::Display for Session"),
        "an impl label carries the trait and the type: {}",
        out.stdout
    );

    // `-k function` returns exactly the function declarations, methods included.
    let funcs = run(&["-k", "function", "-o", "labels", &fixture]);
    assert_eq!(funcs.status, 0, "stderr: {}", funcs.stderr);
    let labels: Vec<&str> = funcs
        .stdout
        .lines()
        .filter_map(|l| l.split('\t').next())
        .collect();
    assert!(labels.contains(&"open"), "{labels:?}");
    assert!(labels.contains(&"free_function"), "{labels:?}");
    assert!(
        !labels.contains(&"Pool"),
        "an impl is not a function: {labels:?}"
    );
}

/// A TypeScript file is summarized by the `javascript` format, and `-k function`
/// works on it.
#[test]
fn typescript_files_are_summarized_and_filterable() {
    let out = run(&[&path("javascript/session.ts")]);
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("(javascript)"),
        "detection must claim .ts: {}",
        out.stdout
    );
    assert!(out.stdout.contains("SessionPool"), "{}", out.stdout);

    let funcs = run(&[
        "-k",
        "function",
        "-o",
        "labels",
        &path("javascript/session.ts"),
    ]);
    assert_eq!(funcs.status, 0, "stderr: {}", funcs.stderr);
    let labels: Vec<&str> = funcs
        .stdout
        .lines()
        .filter_map(|l| l.split('\t').next())
        .collect();
    assert_eq!(
        labels,
        vec!["openSession", "closeSession", "record", "attach"],
        "-k function must return exactly the function declarations"
    );
}

/// `-x` on a TypeScript declaration returns its bytes, closing the loop the same
/// way it does for Haskell.
#[test]
fn typescript_extraction_returns_the_declaration() {
    let out = run(&["-x", "openSession", &path("javascript/session.ts")]);
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);
    assert!(
        out.stdout.starts_with("export async function openSession"),
        "{:?}",
        out.stdout
    );
    assert!(out.stdout.contains("sessionCount += 1"), "{:?}", out.stdout);
}

/// A Python file is summarized by the `python` format, and `-k function` works
/// on it: exactly the module-level `def`s, with a decorator included in the span
/// where there is one.
#[test]
fn python_files_are_summarized_and_filterable() {
    let out = run(&[&path("python/service.py")]);
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("(python)"),
        "detection must claim .py: {}",
        out.stdout
    );
    assert!(out.stdout.contains("SessionConfig"), "{}", out.stdout);
    assert!(
        out.stdout.contains("main_guard=true"),
        "the summary says whether the file is a script: {}",
        out.stdout
    );

    let funcs = run(&["-k", "function", "-o", "labels", &path("python/service.py")]);
    assert_eq!(funcs.status, 0, "stderr: {}", funcs.stderr);
    let labels: Vec<&str> = funcs
        .stdout
        .lines()
        .filter_map(|l| l.split('\t').next())
        .collect();
    assert_eq!(
        labels,
        vec!["open_session", "_discover_venv", "main"],
        "-k function must return exactly the module-level defs"
    );
}

/// `-x` on a decorated class returns its bytes from the decorator down, so the
/// extracted text is a definition that could be pasted back into a file.
#[test]
fn python_extraction_includes_the_decorator() {
    let out = run(&["-x", "SessionConfig", &path("python/service.py")]);
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);
    assert!(
        out.stdout
            .starts_with("@dataclass(frozen=True)\nclass SessionConfig:"),
        "{:?}",
        &out.stdout[..60.min(out.stdout.len())]
    );
    assert!(out.stdout.contains("async def open"), "{:?}", out.stdout);
}

/// `-k main` selects the `__main__` guard, which is the one region of a script a
/// reader looks for by name.
#[test]
fn python_main_guard_is_selectable() {
    let out = run(&["-k", "main", "-x", "__main__", &path("python/service.py")]);
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);
    assert!(
        out.stdout.starts_with("if __name__ == \"__main__\":"),
        "{:?}",
        out.stdout
    );
}

/// `-k doc` selects the module docstring, which is the file describing itself —
/// the one item worth reading before anything else.
#[test]
fn python_module_docstring_is_selectable() {
    let out = run(&["-k", "doc", "-o", "labels", &path("python/service.py")]);
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);
    let labels: Vec<&str> = out
        .stdout
        .lines()
        .filter_map(|l| l.split('\t').next())
        .collect();
    assert_eq!(
        labels,
        vec![
            "Service discovery for the agent session transport.",
            "Configuration for one session.",
        ],
        "-k doc must return the module and class docstrings"
    );

    let extracted = run(&["-k", "doc", "-x", "re:^Service", &path("python/service.py")]);
    assert_eq!(extracted.status, 0, "stderr: {}", extracted.stderr);
    assert!(
        extracted.stdout.starts_with("\"\"\"Service discovery"),
        "{:?}",
        &extracted.stdout[..40.min(extracted.stdout.len())]
    );
}

// ------------------------------------------------------------- stdin

/// `-` reads stdin, so the tool composes in a pipeline.
#[test]
fn dash_reads_stdin() {
    let out = run_with_stdin(&["-"], Some(b"# One\n\n## Two\n"));
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("One"),
        "stdin input must be summarized: {}",
        out.stdout
    );
}

// ------------------------------------------------------------ outputs

/// The text report opens with the summary marker, then names the file, its
/// format, its size and its item counts.
///
/// The marker is what lets a machine tell a summary from a passed-through file
/// without knowing the argv — see `output::SUMMARY_MARKER`.
#[test]
fn text_output_has_a_header_and_kind_counts() {
    let out = run(&[&path("haskell/Basic.hs")]);
    assert_eq!(out.status, 0);
    let mut lines = out.stdout.lines();
    assert_eq!(
        lines.next().unwrap_or(""),
        agent_reader::output::SUMMARY_MARKER,
        "the marker must be the first line, so a summary is greppable"
    );
    let first = lines.next().unwrap_or("");
    assert!(
        first.contains("haskell") && first.contains("lines") && first.contains("items"),
        "header line was {first:?}"
    );
    assert!(
        out.stdout.contains("[") && out.stdout.contains("function"),
        "the kind-count summary is missing: {}",
        out.stdout
    );
}

/// JSON output parses, and its `items[].bytes` slices the original file.
#[test]
fn json_output_is_valid_and_slices_the_file() {
    let rel = "haskell/Basic.hs";
    let out = run(&["-o", "json", &path(rel)]);
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);

    let value: serde_json::Value = serde_json::from_str(&out.stdout).expect("valid JSON");
    let raw = fixture_bytes(rel);
    assert_eq!(value["total_bytes"].as_u64().unwrap() as usize, raw.len());

    let items = value["items"].as_array().expect("items array");
    assert!(!items.is_empty());
    for item in items {
        let start = item["bytes"][0].as_u64().unwrap() as usize;
        let end = item["bytes"][1].as_u64().unwrap() as usize;
        assert!(end <= raw.len(), "item span past the end of the file");
        // The slice is valid and non-empty; deeper checks live in properties.rs.
        assert!(!raw[start..end].is_empty());
    }
}

/// `-o labels` is `label<TAB>path:start-end`, one record per item, and the
/// record count matches the JSON item count.
#[test]
fn labels_output_is_one_record_per_item() {
    let rel = "gha/run.log";
    let labels = run(&["-o", "labels", &path(rel)]);
    let json = run(&["-o", "json", &path(rel)]);
    let value: serde_json::Value = serde_json::from_str(&json.stdout).unwrap();

    let lines: Vec<&str> = labels.stdout.lines().filter(|l| !l.is_empty()).collect();
    assert_eq!(
        lines.len(),
        value["items"].as_array().unwrap().len(),
        "labels output and JSON output disagree on the item count"
    );
    for line in lines {
        let (label, location) = line.split_once('\t').unwrap_or_else(|| {
            panic!("labels line has no tab: {line:?}");
        });
        assert!(!label.is_empty());
        assert!(
            location.contains(':') && location.contains('-'),
            "location was {location:?}"
        );
    }
}

/// `-o offsets` is `kind<TAB>start<TAB>end<TAB>label`, four fields, and slicing
/// at the offsets reproduces the item's bytes.
#[test]
fn offsets_output_slices_exactly() {
    let rel = "haskell/Tricky.hs";
    let out = run(&["-o", "offsets", &path(rel)]);
    assert_eq!(out.status, 0);
    let raw = fixture_bytes(rel);

    let mut seen = 0;
    for line in out.stdout.lines().filter(|l| !l.is_empty()) {
        let fields: Vec<&str> = line.split('\t').collect();
        assert_eq!(fields.len(), 4, "offsets line was {line:?}");
        let start: usize = fields[1].parse().expect("start offset");
        let end: usize = fields[2].parse().expect("end offset");
        assert!(start <= end && end <= raw.len());
        assert!(
            !raw[start..end].is_empty(),
            "offset record points at zero bytes: {line:?}"
        );
        seen += 1;
    }
    assert!(seen > 0, "no offsets were printed");
}

/// Every output format agrees on how many items there are.
///
/// `-b 0` because this is a claim about the *summary* documents: under the
/// default limit a short fixture is passed through instead, and a passed-through
/// file has no items for the four formats to agree about. `Guide.md` is the one
/// fixture here under 512 bytes, so without the flag this test would silently
/// stop testing item counts the moment a fixture shrank past the default.
#[test]
fn all_output_formats_agree_on_item_count() {
    for rel in [
        "haskell/Basic.hs",
        "markdown/Guide.md",
        "ci/build.log",
        "gha/run.log",
    ] {
        let json = run(&["-b", "0", "-o", "json", &path(rel)]);
        let value: serde_json::Value = serde_json::from_str(&json.stdout).unwrap();
        let expected = value["items"].as_array().unwrap().len();

        let labels = run(&["-b", "0", "-o", "labels", &path(rel)]);
        let n_labels = labels.stdout.lines().filter(|l| !l.is_empty()).count();
        assert_eq!(n_labels, expected, "{rel}: labels vs json");

        let offsets = run(&["-b", "0", "-o", "offsets", &path(rel)]);
        let n_offsets = offsets.stdout.lines().filter(|l| !l.is_empty()).count();
        assert_eq!(n_offsets, expected, "{rel}: offsets vs json");
    }
}

// ------------------------------------------------------------ stdin/stdout

/// `-n` caps the items and the text output says so, so a truncated report is
/// never mistaken for a complete one.
#[test]
fn text_output_reports_truncation() {
    let out = run(&["-n", "2", &path("haskell/Basic.hs")]);
    assert_eq!(out.status, 0);
    assert!(
        out.stdout.contains("truncated to 2 of"),
        "the report must say it was truncated: {}",
        out.stdout
    );
}

/// `-x` extracts exactly the item's bytes, with no summary decoration.
#[test]
fn extract_returns_only_the_item_bytes() {
    let out = run(&["-x", "Name", &path("haskell/Basic.hs")]);
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);
    assert_eq!(
        out.stdout.trim_end(),
        "type Name = String",
        "extraction must return the declaration and nothing else"
    );
}

/// An extraction selector that matches nothing is an error, not a silent empty
/// success — otherwise a pipeline would silently consume nothing.
#[test]
fn extract_with_no_match_is_an_error() {
    let out = run(&["-x", "no-such-item", &path("haskell/Basic.hs")]);
    assert_ne!(out.status, 0, "a failed extraction must not exit 0");
    assert!(
        out.stderr.contains("no item matches"),
        "stderr was {:?}",
        out.stderr
    );
}

/// `-t` forces a summarizer, which is how an extension-less or misnamed file is
/// handled.
#[test]
fn type_flag_forces_a_summarizer() {
    let dir = std::env::temp_dir().join(format!("agr-cli-{}-force", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("notes.unknown");
    std::fs::write(&file, "# One\n\n## Two\n").unwrap();

    let forced = run(&["-t", "markdown", &file.to_string_lossy()]);
    assert_eq!(forced.status, 0, "stderr: {}", forced.stderr);
    assert!(
        forced.stdout.contains("-- heading") && forced.stdout.contains("One"),
        "forced markdown summarization should produce the heading outline: {}",
        forced.stdout
    );
    // The outline is cut at the depth the cost model picks, which for a document
    // this flat is `##`: `## Two` is a real section and is shown. What `-t`
    // guarantees is that the *markdown* summarizer ran, not which level it cut
    // at — that decision belongs to the summarizer and is measured there.
    assert!(
        forced.stdout.contains("Two"),
        "the chosen cut includes the `##` section: {}",
        forced.stdout
    );

    let unknown = run(&["-t", "nope", &file.to_string_lossy()]);
    assert_eq!(unknown.status, 2);
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------- directory walking

/// A directory argument is walked recursively, so a whole tree summarizes in one
/// invocation.
#[test]
fn directory_walk_finds_nested_files() {
    let dir = std::env::temp_dir().join(format!("agr-cli-{}-walk", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("top.md"), "# Top\n").unwrap();
    std::fs::write(dir.join("sub/deep.md"), "# Deep\n").unwrap();
    std::fs::write(dir.join("sub/notes.txt"), "# not markdown\n").unwrap();

    let out = run(&[&dir.to_string_lossy()]);
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("Top"), "{}", out.stdout);
    assert!(out.stdout.contains("Deep"), "{}", out.stdout);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `--no-recursive` stops at the top level.
#[test]
fn no_recursive_stops_at_the_top_level() {
    let dir = std::env::temp_dir().join(format!("agr-cli-{}-flat", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("top.md"), "# Top\n").unwrap();
    std::fs::write(dir.join("sub/deep.md"), "# Deep\n").unwrap();

    let out = run(&["--no-recursive", &dir.to_string_lossy()]);
    assert_eq!(out.status, 0);
    assert!(out.stdout.contains("Top"), "{}", out.stdout);
    assert!(
        !out.stdout.contains("Deep"),
        "--no-recursive must not descend: {}",
        out.stdout
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Hidden files and build directories are skipped, so a walk does not summarize
/// `.env` or `dist-newstyle`.
#[test]
fn walk_skips_hidden_and_build_directories() {
    let dir = std::env::temp_dir().join(format!("agr-cli-{}-skip", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("dist-newstyle")).unwrap();
    std::fs::create_dir_all(dir.join(".git")).unwrap();
    std::fs::write(dir.join("real.md"), "# Real\n").unwrap();
    std::fs::write(dir.join("dist-newstyle/generated.md"), "# Generated\n").unwrap();
    std::fs::write(dir.join(".git/config.md"), "# Config\n").unwrap();
    std::fs::write(dir.join(".hidden.md"), "# Hidden\n").unwrap();

    let out = run(&[&dir.to_string_lossy()]);
    assert_eq!(out.status, 0);
    assert!(out.stdout.contains("Real"), "{}", out.stdout);
    for skipped in ["Generated", "Config", "Hidden"] {
        assert!(
            !out.stdout.contains(skipped),
            "{skipped} was summarized but should have been skipped: {}",
            out.stdout
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
