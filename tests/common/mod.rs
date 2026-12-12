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
pub fn listable_kinds() -> Vec<String> {
    const KINDS: &[agent_reader::ItemKind] = &[
        agent_reader::ItemKind::Module,
        agent_reader::ItemKind::Pragma,
        agent_reader::ItemKind::Import,
        agent_reader::ItemKind::Data,
        agent_reader::ItemKind::Newtype,
        agent_reader::ItemKind::TypeAlias,
        agent_reader::ItemKind::TypeFamily,
        agent_reader::ItemKind::TypeInstance,
        agent_reader::ItemKind::TypeClass,
        agent_reader::ItemKind::Instance,
        agent_reader::ItemKind::Function,
        agent_reader::ItemKind::Signature,
        agent_reader::ItemKind::PatternSynonym,
        agent_reader::ItemKind::ForeignImport,
        agent_reader::ItemKind::Fixity,
        agent_reader::ItemKind::Default,
        agent_reader::ItemKind::Deriving,
        agent_reader::ItemKind::OtherDecl,
        agent_reader::ItemKind::Heading,
        agent_reader::ItemKind::Section,
        agent_reader::ItemKind::Error,
        agent_reader::ItemKind::Warning,
        agent_reader::ItemKind::Failure,
        agent_reader::ItemKind::Note,
        agent_reader::ItemKind::Unknown,
    ];
    KINDS.iter().map(|k| k.as_str().to_owned()).collect()
}
