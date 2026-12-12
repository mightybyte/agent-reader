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
            out.push(format!("{}: span ends before its last content line", item.label));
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
        if seen && start > prev_end {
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
