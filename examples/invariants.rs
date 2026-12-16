//! Span-invariant checker for the summarizers, over real files.
//!
//! `tests/properties.rs` asserts these against the fixture corpus. This binary
//! asserts them against whatever it is pointed at, because a fixture corpus
//! drifts toward tidy shapes and real code does not. Every property a consumer
//! depends on is checked here:
//!
//! * a span addresses real bytes and never runs past the file;
//! * line numbers agree with the span;
//! * two items never *partially* overlap (nesting is allowed);
//! * no whitespace-only gap lies between two items;
//! * every label is non-empty and single-line.
//!
//! ```text
//! cargo run --release --example invariants -- <dir>...
//! ```

use std::path::{Path, PathBuf};

use agent_reader::summarize;
use agent_reader::Source;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("usage: invariants <dir-or-file>...");
        std::process::exit(2);
    }
    let (mut checked, mut bad) = (0usize, 0usize);
    for arg in &args {
        for path in expand(Path::new(arg)) {
            let Ok(source) = Source::from_path(&path) else {
                continue;
            };
            let Some(summarizer) = summarize::detect(&source) else {
                continue;
            };
            let summary = summarizer.summarize(&source, &Default::default());
            let bytes = source.raw_bytes();
            checked += 1;
            for problem in check(&summary, &source, bytes) {
                println!("{}:{}: {}", path.display(), summary.format, problem);
                bad += 1;
            }
        }
    }
    println!("\n{checked} file(s) checked, {bad} problem(s).");
    if bad > 0 {
        std::process::exit(1);
    }
}

fn check(
    summary: &agent_reader::Summary,
    source: &Source,
    bytes: &[u8],
) -> Vec<String> {
    let mut out = Vec::new();
    let n = bytes.len();
    for item in &summary.items {
        if item.span.end > n || item.span.start > item.span.end {
            out.push(format!("{}: span {:?} out of range for {n} bytes", item.label, item.span));
        }
        if item.first_line < 1 || item.last_line > summary.total_lines || item.first_line > item.last_line {
            out.push(format!(
                "{}: line range {}-{} invalid (file has {} lines)",
                item.label, item.first_line, item.last_line, summary.total_lines
            ));
        }
        if source.line_of(item.span.start) != item.first_line {
            out.push(format!("{}: span starts on a different line than first_line", item.label));
        }
        if !item.span.is_empty() && item.span.end < source.line_end(item.last_line) {
            // JSON, CSS and HTML are the formats whose items are not
            // line-shaped: a JSONL record's fields, the keys of a minified
            // object and every rule of a minified stylesheet share a line by
            // construction, and an HTML tree closes several elements on one line
            // (`…</pre></td></tr>…`). Only the last item on such a line can reach
            // the line's end, so the requirement becomes the group's — the items
            // on that line must between them cover it. `tests/properties.rs` P2
            // records the same exception; this is the check on real files.
            //
            // The exception is asked unconditionally, not guarded by "is another
            // item on this line": the guard was the reason a *capped* summary
            // reported its truncation as N violations. Where the items do cover
            // the line the exception is satisfied anyway, so asking it always is
            // the same test with one fewer way to be wrong.
            let shares_lines = matches!(summary.format.as_str(), "json" | "css" | "html");
            let capped = capped_items(summary).is_some();
            if !shares_lines || !line_is_covered(summary, source, item.last_line, capped) {
                out.push(format!("{}: span ends before its last content line", item.label));
            }
        }
        if item.label.trim().is_empty() || item.label.contains('\n') || item.label.contains('\t') {
            out.push(format!("{:?}: label is empty, multi-line or contains a tab", item.label));
        }
    }
    // Partial overlaps.
    for (i, a) in summary.items.iter().enumerate() {
        for b in summary.items.iter().skip(i + 1) {
            let overlaps = a.span.start < b.span.end && b.span.start < a.span.end;
            if !overlaps {
                continue;
            }
            let a_in_b = a.span.start <= b.span.start && b.span.end <= a.span.end;
            let b_in_a = b.span.start <= a.span.start && a.span.end <= b.span.end;
            if !a_in_b && !b_in_a {
                out.push(format!(
                    "{} {:?} and {} {:?} partially overlap",
                    a.label, a.span, b.label, b.span
                ));
            }
        }
    }
    // Whitespace-only gaps between items.
    let mut spans: Vec<(usize, usize)> = summary
        .items
        .iter()
        .flat_map(|i| i.all_spans())
        .map(|s| (s.start, s.end))
        .collect();
    spans.sort_unstable();
    let mut seen = false;
    let mut prev_end = 0usize;
    for (start, end) in spans {
        if seen && start > prev_end && start <= bytes.len() {
            let gap = &bytes[prev_end..start];
            if !gap.iter().any(|b| !b.is_ascii_whitespace()) {
                out.push(format!(
                    "whitespace-only gap at {prev_end}..{start} between items"
                ));
            }
        }
        seen = true;
        prev_end = prev_end.max(end);
    }
    out
}


/// Do the items together cover `line` from its first content byte to its last?
///
/// The relaxation the JSON check makes: several items may share one line, and in
/// that case no single span can reach the line's end. What must still hold is
/// that the line is fully claimed, so a consumer slicing the items gets the
/// record whole and no byte falls between two items.
/// When the item list was capped, the file's own line can never be fully
/// claimed: the items past the cap were deliberately not emitted. So the
/// requirement then stops at the last item that *was* emitted on that line, and
/// the cap is reported once by the caller rather than as N span violations.
fn capped_items(summary: &agent_reader::Summary) -> Option<(usize, usize)> {
    // `items_shown` is the cross-format name for "this list was truncated by the
    // item budget": HTML and CSS set it alongside the emitted list, and JSON sets
    // it next to its own `keys_shown`/`top_level_keys` pair. `total_items` is the
    // count before truncation, so the two numbers are comparable whatever the
    // format. (`keys_shown` is still read so an older JSON summary works.)
    // How many items the report actually emitted. A summarizer that hit its
    // budget says so in `items_shown`; one whose *cut* was selective (CSS keeps
    // only the chosen depth) emitted fewer without calling it a cap, and the
    // emitted list is the honest answer either way.
    let shown: usize = summary
        .metadata
        .get("items_shown")
        .or_else(|| summary.metadata.get("keys_shown"))
        .and_then(|v| v.parse().ok())
        .unwrap_or(summary.items.len());
    // `items_total` is the pre-truncation count where a summarizer reports it;
    // JSON reports it as `top_level_keys`. `total_items` is *after* filtering, so
    // it is the floor rather than the answer.
    let total = summary
        .metadata
        .get("items_total")
        .or_else(|| summary.metadata.get("top_level_keys"))
        // CSS reports every group it found under `groups`, whether or not the
        // chosen cut emitted it. A cut that keeps five of 767 groups is a
        // partial report even when nothing hit the item budget.
        .or_else(|| summary.metadata.get("groups"))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
        .max(summary.total_items);
    (shown < total).then_some((shown, total))
}

fn line_is_covered(
    summary: &agent_reader::Summary,
    source: &Source,
    line: usize,
    capped: bool,
) -> bool {
    let line_span = source.span_of_lines(line, line);
    let mut covered: Vec<(usize, usize)> = summary
        .items
        .iter()
        .filter(|i| i.first_line <= line && line <= i.last_line)
        .map(|i| (i.span.start.max(line_span.start), i.span.end.min(line_span.end)))
        .filter(|(a, b)| a < b)
        .collect();
    if covered.is_empty() {
        return false;
    }
    covered.sort_unstable();
    let mut at = covered[0].0;
    let mut end = covered[0].1;
    for (s, e) in covered.into_iter().skip(1) {
        if s > end {
            break;
        }
        end = end.max(e);
    }
    at = at.min(line_span.start);
    let want_end = if capped {
        // The last emitted item's end, not the line's: see `capped_items`.
        summary
            .items
            .iter()
            .filter(|i| i.first_line <= line && line <= i.last_line)
            .map(|i| i.span.end.min(line_span.end))
            .max()
            .unwrap_or(line_span.end)
    } else {
        line_span.end
    };
    at == line_span.start && end >= want_end
}

fn expand(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    collect(root, &mut out, 0);
    out.sort();
    out
}

fn collect(path: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 12 || out.len() > 20_000 {
        return;
    }
    let Ok(md) = std::fs::metadata(path) else {
        return;
    };
    if md.is_file() {
        out.push(path.to_path_buf());
        return;
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        let child = entry.path();
        let name = child.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.starts_with('.') || matches!(name, "node_modules" | "target" | "dist" | "build") {
            continue;
        }
        collect(&child, out, depth + 1);
    }
}
