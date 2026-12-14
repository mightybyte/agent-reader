//! Rendering: human-readable text and machine-readable JSON.

use std::fmt::Write as _;

use serde::Serialize;

use crate::item::{Item, ItemKind, Severity};
use crate::source::Source;
use crate::Summary;

/// How to render a summary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Text,
    Json,
    /// Just the labels, one per line. Cheap for piping into anything.
    Paths,
    /// Offsets only: `line:byte` per item, for tooling.
    Offsets,
}

impl Format {
    pub fn parse(s: &str) -> Option<Format> {
        match s {
            "text" | "txt" => Some(Format::Text),
            "json" => Some(Format::Json),
            "labels" | "paths" => Some(Format::Paths),
            "offsets" => Some(Format::Offsets),
            _ => None,
        }
    }
}

// ---- the summary marker ----

/// The token that marks a text rendering as an `agr` *summary*.
///
/// A summary is not the file. It is a header plus a list of items that point
/// into the file, and a reader that mistakes it for the contents will believe it
/// has read something it has not. Two things made that mistake possible:
///
/// * Passthrough has a default now, so the *same* command can answer with the
///   file's bytes or with a summary. A caller cannot tell which it got from the
///   argv it passed.
/// * The header's first line is `<path> (<format>) …`, which is readable but not
///   greppable: a machine has to know the shape of a path, a parenthesised word
///   and a comma-separated count to be sure.
///
/// So the text rendering opens with one unambiguous line. Everything after it is
/// the human-readable report, unchanged. A passed-through file never carries it:
/// its bytes are the file's, which is the whole point of [`crate::passthrough`].
///
/// JSON has the same problem and a better solution, because it is already a
/// document with keys: it carries `"type": "summary"` (see [`to_json`]), and
/// passthrough answers with `"type": "raw_file"` rather than refusing to run.
pub const SUMMARY_MARKER: &str = "agr-summary: v1";

// ---- JSON ----

#[derive(Serialize)]
struct JsonSummary<'a> {
    /// `"summary"`, the machine-readable half of [`SUMMARY_MARKER`].
    #[serde(rename = "type")]
    doc_type: &'static str,
    path: &'a str,
    format: &'a str,
    total_lines: usize,
    total_bytes: usize,
    total_items: usize,
    truncated: bool,
    covered_bytes: usize,
    coverage_pct: f64,
    metadata: &'a std::collections::BTreeMap<String, String>,
    kinds: Vec<JsonKindCount>,
    items: Vec<JsonItem<'a>>,
}

#[derive(Serialize)]
struct JsonKindCount {
    kind: &'static str,
    count: usize,
}

#[derive(Serialize)]
struct JsonItem<'a> {
    kind: &'static str,
    label: &'a str,
    /// 1-based inclusive line range.
    lines: [usize; 2],
    /// Half-open byte range.
    bytes: [usize; 2],
    /// `start-end`, the natural git/diff notation.
    range: String,
    line_count: usize,
    byte_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    depth: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    severity: Option<&'static str>,
    #[serde(skip_serializing_if = "is_one")]
    occurrences: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    repeats: Vec<JsonSpan>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    extras: &'a std::collections::BTreeMap<String, String>,
    /// Matches of `--search`'s pattern in this item's accounting range.
    /// Absent when no `--search` was given, so existing output is unchanged.
    #[serde(skip_serializing_if = "Option::is_none")]
    num_matches: Option<usize>,
}

#[derive(Serialize)]
struct JsonSpan {
    lines: [usize; 2],
    bytes: [usize; 2],
}

/// `1 match` / `2 matches`, without a plural dependency.
fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("{n} {one}")
    } else {
        format!("{n} {many}")
    }
}

fn is_one(n: &u32) -> bool {
    *n == 1
}

pub fn to_json(summary: &Summary, source: &Source) -> String {
    let total_bytes = summary.total_bytes.max(1);
    let items = summary.items.iter().map(|i| json_item(i, source)).collect();
    let out = JsonSummary {
        doc_type: "summary",
        path: &summary.path,
        format: &summary.format,
        total_lines: summary.total_lines,
        total_bytes: summary.total_bytes,
        total_items: summary.total_items,
        truncated: summary.truncated,
        covered_bytes: summary.covered_bytes(),
        coverage_pct: (summary.covered_bytes() as f64 / total_bytes as f64 * 1000.0).round() / 10.0,
        metadata: &summary.metadata,
        kinds: summary
            .kind_counts()
            .into_iter()
            .map(|(k, c)| JsonKindCount {
                kind: k.as_str(),
                count: c,
            })
            .collect(),
        items,
    };
    serde_json::to_string_pretty(&out).expect("summary serialization cannot fail")
}

/// The `-o json` answer for a file printed verbatim instead of summarized.
///
/// A caller parsing a JSON stream cannot skip an entry: one raw file inside an
/// array of summaries is not JSON any more. That was the reason `-b` refused to
/// run with `-o json`, and the refusal made the flag unusable from the exact
/// caller it exists for — a harness that pipes every read through `agr` and asks
/// for JSON.
///
/// So a passed-through file still produces a document, a deliberately tiny one.
/// `"type": "raw_file"` says this is not a summary, and `contents` is the
/// file, whole.
/// It is small because its job is to be smaller than the summary it replaced: a
/// wrapper of a dozen keys around a 300-byte file would defeat the point of
/// passing it through.
///
/// `contents` is the file, byte for byte, and that holds unconditionally, which is
/// what makes the document trustworthy. A JSON string is Unicode by definition, so
/// a file that is not valid UTF-8 cannot round-trip through one; such a file is
/// never wrapped (see [`crate::passthrough::applies_to_json`]) and gets a summary
/// instead. There is deliberately no `truncated` field: `contents` is either the
/// whole file or this document is not produced, and a flag that is always `false`
/// invites a reader to wonder when it is `true`.
pub fn to_json_file(source: &Source) -> String {
    #[derive(Serialize)]
    struct JsonFile<'a> {
        #[serde(rename = "type")]
        doc_type: &'static str,
        path: String,
        total_lines: usize,
        total_bytes: usize,
        contents: &'a str,
    }

    let out = JsonFile {
        doc_type: "raw_file",
        path: source.display_name(),
        total_lines: source.line_count(),
        total_bytes: source.byte_len(),
        contents: source.text(),
    };
    serde_json::to_string_pretty(&out).expect("file serialization cannot fail")
}

fn json_item<'a>(item: &'a Item, source: &'a Source) -> JsonItem<'a> {
    let (sl, el) = (item.first_line, item.last_line);
    let repeats = item
        .repeats
        .iter()
        .map(|s| {
            let (a, b) = source.lines_of(*s);
            JsonSpan {
                lines: [a, b],
                bytes: [s.start, s.end],
            }
        })
        .collect();
    JsonItem {
        kind: item.kind.as_str(),
        label: &item.label,
        lines: [sl, el],
        bytes: [item.span.start, item.span.end],
        range: format!("{sl}-{el}"),
        line_count: item.line_count(),
        byte_count: item.span.len(),
        depth: if item.depth == 0 {
            None
        } else {
            Some(item.depth)
        },
        severity: item.severity.map(Severity::as_str),
        occurrences: item.occurrences,
        repeats,
        extras: &item.extras,
        num_matches: item.num_matches,
    }
}

// ---- Text ----

pub fn to_text(summary: &Summary) -> String {
    let mut out = String::new();
    // The marker leads, so a consumer can decide "summary or file?" by reading
    // the first line. See `SUMMARY_MARKER` for why that question needs an
    // answer at all.
    let _ = writeln!(out, "{SUMMARY_MARKER}");
    let _ = writeln!(
        out,
        "{} ({}) {} lines, {} items",
        summary.path,
        summary.format,
        summary.total_lines,
        summary.items.len()
    );

    if !summary.metadata.is_empty() {
        let meta: Vec<String> = summary
            .metadata
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        let _ = writeln!(out, "  {}", meta.join("  "));
    }

    let counts = summary.kind_counts();
    if !counts.is_empty() {
        let parts: Vec<String> = counts
            .iter()
            .map(|(k, c)| format!("{} {}", c, k.as_str()))
            .collect();
        let _ = writeln!(out, "  [{}]", parts.join(", "));
    }

    // Width of the widest line-number column, so columns line up.
    let width = summary
        .items
        .iter()
        .map(|i| i.last_line.to_string().len())
        .max()
        .unwrap_or(1);

    if !summary.items.is_empty() {
        let _ = writeln!(out);
    }

    let mut last_kind: Option<ItemKind> = None;
    for item in &summary.items {
        if last_kind != Some(item.kind) {
            let _ = writeln!(out, "-- {}", item.kind.as_str());
            last_kind = Some(item.kind);
        }
        let indent = "  ".repeat(item.depth as usize);
        let range = if item.first_line == item.last_line {
            format!("{:>width$}", item.first_line, width = width)
        } else {
            format!(
                "{:>width$}-{}",
                item.first_line,
                item.last_line,
                width = width
            )
        };
        let _ = write!(out, " {indent}{range}  {}", item.label);
        if item.occurrences > 1 {
            let _ = write!(out, "  (x{})", item.occurrences);
        }
        // Only shown under `--search`: an item's match count is meaningless
        // otherwise, and printing `0` on every line of every report would be
        // noise in the common case.
        if let Some(n) = item.num_matches {
            let _ = write!(out, "  [{}]", plural(n, "match", "matches"));
        }
        let mut notes: Vec<String> = Vec::new();
        for key in ["constructors", "code", "file", "log_location", "files"] {
            if let Some(v) = item.extras.get(key) {
                notes.push(format!("{key}: {v}"));
            }
        }
        if !notes.is_empty() {
            let _ = write!(out, "\n{}  {}", " ".repeat(width + 4), notes.join("  "));
        }
        let _ = writeln!(out);
    }

    if summary.truncated {
        let _ = writeln!(
            out,
            "\n(truncated to {} of {} items)",
            summary.items.len(),
            summary.total_items
        );
    }
    out
}

pub fn to_paths(summary: &Summary) -> String {
    let mut out = String::new();
    for item in &summary.items {
        let _ = writeln!(
            out,
            "{}\t{}:{}-{}",
            item.label, summary.path, item.first_line, item.last_line
        );
    }
    out
}

pub fn to_offsets(summary: &Summary) -> String {
    let mut out = String::new();
    for item in &summary.items {
        let _ = writeln!(
            out,
            "{}\t{}\t{}\t{}",
            item.kind.as_str(),
            item.span.start,
            item.span.end,
            item.label
        );
    }
    out
}

pub fn render(summary: &Summary, source: &Source, format: Format) -> String {
    match format {
        Format::Text => to_text(summary),
        Format::Json => to_json(summary, source),
        Format::Paths => to_paths(summary),
        Format::Offsets => to_offsets(summary),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::haskell::Haskell;
    use crate::summarize::{Summarize, SummaryOptions};

    #[test]
    fn json_has_offsets_and_lines() {
        let src = "module M where\nfoo :: Int\nfoo = 1\n";
        let source = Source::from_text(src);
        let s = Haskell.summarize(&source, &SummaryOptions::default());
        let json = to_json(&s, &source);
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        let item = &v["items"][1];
        assert_eq!(item["label"], "foo");
        assert_eq!(item["lines"][0], 2);
        assert_eq!(item["lines"][1], 3);
        assert_eq!(item["range"], "2-3");
        let start = item["bytes"][0].as_u64().unwrap() as usize;
        let end = item["bytes"][1].as_u64().unwrap() as usize;
        assert!(src[start..end].starts_with("foo :: Int"));
    }

    #[test]
    fn text_opens_with_the_marker() {
        let source = Source::from_text("module M where\nfoo = 1\n");
        let s = Haskell.summarize(&source, &SummaryOptions::default());
        let text = to_text(&s);
        assert!(
            text.starts_with(SUMMARY_MARKER),
            "the marker must be the very first line: {text:?}"
        );
        // And it is exactly one line, so the header that follows is unchanged.
        assert_eq!(text.lines().nth(1), Some(&*header_line(&s)));
    }

    #[test]
    fn json_says_it_is_a_summary() {
        let source = Source::from_text("module M where\n");
        let s = Haskell.summarize(&source, &SummaryOptions::default());
        let v: serde_json::Value = serde_json::from_str(&to_json(&s, &source)).unwrap();
        assert_eq!(v["type"], "summary");
    }

    #[test]
    fn json_file_wraps_the_contents() {
        let source = Source::from_text("hello\n");
        let v: serde_json::Value = serde_json::from_str(&to_json_file(&source)).unwrap();
        assert_eq!(v["type"], "raw_file");
        assert_eq!(v["contents"], "hello\n");
        assert_eq!(v["total_bytes"], 6);
        // A file document must not look like a summary document.
        assert!(v.get("items").is_none());
        assert!(v.get("kinds").is_none());
    }

    /// The header line a summary prints, for asserting it is unchanged.
    fn header_line(s: &crate::Summary) -> String {
        format!(
            "{} ({}) {} lines, {} items",
            s.path,
            s.format,
            s.total_lines,
            s.items.len()
        )
    }

    #[test]
    fn text_lists_kinds() {
        let src = "module M where\nfoo = 1\n";
        let source = Source::from_text(src);
        let s = Haskell.summarize(&source, &SummaryOptions::default());
        let text = to_text(&s);
        assert!(text.contains("-- module"));
        assert!(text.contains("-- function"));
    }
}
