//! Shared helpers for the Agent Reader integration tests.
//!
//! Everything here drives the crate through its **public library API** (and,
//! where the behaviour is genuinely about the CLI, through the compiled `agr`
//! binary). No test reaches into private internals, so the suite keeps working
//! when the summarizers are refactored.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

use agent_reader::output::{self, Format};
use agent_reader::summarize::{self, SummaryOptions};
use agent_reader::{Source, Summary};

/// Path to a fixture file under `tests/fixtures`.
pub fn fixture(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(rel)
}

/// Every fixture, as paths relative to `tests/fixtures`, sorted.
///
/// Sorted so that a property failure names the same file on every run
/// regardless of filesystem iteration order.
pub fn all_fixtures() -> Vec<String> {
    fn walk(dir: &Path, base: &Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, base, out);
            } else if path.is_file() {
                // Strip the `tests/fixtures/` prefix so failures read as
                // `haskell/Basic.hs`, not an absolute path.
                let rel = path.strip_prefix(base).unwrap_or(&path);
                out.push(
                    rel.components()
                        .map(|c| c.as_os_str().to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                        .join("/"),
                );
            }
        }
    }
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut out = Vec::new();
    walk(&base, &base, &mut out);
    out.sort();
    out
}

/// Read a fixture's raw bytes.
pub fn fixture_bytes(rel: &str) -> Vec<u8> {
    let path = fixture(rel);
    std::fs::read(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
}

/// Load a fixture as a `Source`, which is what every summarizer takes.
pub fn source(rel: &str) -> Source {
    let path = fixture(rel);
    Source::from_path(&path).unwrap_or_else(|e| panic!("loading {}: {e}", path.display()))
}

/// Summarize a fixture, choosing the summarizer by content/extension exactly
/// as the CLI does.
pub fn summarize(rel: &str, opts: &SummaryOptions) -> (Summary, Source) {
    let src = source(rel);
    let summarizer =
        summarize::detect(&src).unwrap_or_else(|| panic!("no summarizer detected for {rel}"));
    let summary = summarizer.summarize(&src, opts);
    (summary, src)
}

/// Summarize with default options.
pub fn summarize_default(rel: &str) -> (Summary, Source) {
    summarize(rel, &SummaryOptions::default())
}

/// Summarize with a specific named summarizer, ignoring detection.
pub fn summarize_as(format: &str, rel: &str, opts: &SummaryOptions) -> (Summary, Source) {
    let src = source(rel);
    let summarizer =
        summarize::by_name(format).unwrap_or_else(|| panic!("no summarizer named {format}"));
    let summary = summarizer.summarize(&src, opts);
    (summary, src)
}

/// Render a summary in one of the non-JSON formats.
pub fn render(summary: &Summary, src: &Source, format: Format) -> String {
    output::render(summary, src, format)
}

/// Parse a summary's JSON rendering.
pub fn json(summary: &Summary, src: &Source) -> serde_json::Value {
    serde_json::from_str(&output::to_json(summary, src)).expect("summary JSON must parse")
}

/// `(kind, label, first_line, last_line)` for each item, the shape most
/// assertions compare against.
pub fn outline(summary: &Summary) -> Vec<(String, String, usize, usize)> {
    summary
        .items
        .iter()
        .map(|i| {
            (
                i.kind.as_str().to_owned(),
                i.label.clone(),
                i.first_line,
                i.last_line,
            )
        })
        .collect()
}

/// Labels of the items of a given kind, in summary order.
pub fn labels_of(summary: &Summary, kind: &str) -> Vec<String> {
    summary
        .items
        .iter()
        .filter(|i| i.kind.as_str() == kind)
        .map(|i| i.label.clone())
        .collect()
}

/// Every item kind name a user can pass to `-k`.
///
/// Read from [`agent_reader::ItemKind::ALL`], the same list the CLI's `-k`
/// parser and `--list-formats` use. A second, hand-maintained list here was the
/// mechanism by which `job` and `step` came to be emitted by the Actions
/// summarizers while being rejected by `-k`; one list makes that impossible.
pub fn listable_kinds() -> Vec<String> {
    agent_reader::ItemKind::ALL
        .iter()
        .map(|k| k.as_str().to_owned())
        .collect()
}

/// Ask `rg` how many times `pattern` matches `path`, counted over raw bytes.
///
/// `None` means `rg` could not answer — it is not installed, or it failed for a
/// reason that says nothing about the pattern. Callers **skip** on `None` and
/// never read it as a count of zero. Conflating the two is how the ripgrep
/// comparison came to fail on CI runners, which do not ship `rg`: the count was
/// 0 for every pattern, so every fixture with a match looked like a mismatch.
///
/// Exit status 0 (matched) and 1 (no match, hence a genuine 0) are the only
/// answers. `--text` stops `rg` refusing input it considers binary, and
/// `-e … --` stops a pattern beginning with `-` being read as a flag.
///
/// `--multiline` is what makes the count comparable to a byte-oriented counter:
/// `rg`'s default mode is line-oriented, so it does not count a newline as part
/// of a `\s` match and its totals differ.
///
/// This lives here, once, because `tests/search.rs` and `tests/lang_agnostic.rs`
/// each had their own copy and only one of them got the distinction right.
pub fn rg_count_matches(path: &Path, pattern: &str) -> Option<usize> {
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
    if !matches!(out.status.code(), Some(0) | Some(1)) {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let text = text.trim();
    // Exit 1 prints nothing at all; only a match produces a count to parse.
    if text.is_empty() {
        return Some(0);
    }
    text.parse::<usize>().ok()
}
