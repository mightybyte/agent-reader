//! The generic text summarizer.
//!
//! Added in `05f88b8` ("any text file gets a navigable summary"), so it is the
//! newest format and the one with the fewest existing tests. It never rejects
//! input — it segments by blank runs, separator underlines and indentation — so
//! the properties that matter are that it stays honest about its confidence and
//! that its spans are as exact as every other format's.

mod common;

use common::*;

/// Plain prose is claimed, segmented into blocks, and reported as `text`.
#[test]
fn plain_prose_is_segmented_into_blocks() {
    let dir = temp_dir("prose");
    let file = dir.join("prose.weird");
    std::fs::write(
        &file,
        "First paragraph of the document.\n\nSecond paragraph here.\n\nThird.\n",
    )
    .unwrap();

    let summary = summarize_forced("text", &file);
    assert_eq!(summary.format, "text");
    assert_eq!(summary.items.len(), 3, "one item per blank-separated block");
    for item in &summary.items {
        assert_eq!(item.kind.as_str(), "section");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A separator underline makes a heading, the same rule the Markdown summarizer
/// uses for setext headings. This is what lets a `.txt` book chapter outline.
#[test]
fn separator_underlines_become_headings() {
    let dir = temp_dir("headings");
    let file = dir.join("book.txt");
    std::fs::write(
        &file,
        "Chapter One\n===========\n\nSome prose here.\n\nChapter Two\n-----------\n\nMore prose.\n",
    )
    .unwrap();

    let summary = summarize_forced("text", &file);
    let headings: Vec<&str> = summary
        .items
        .iter()
        .filter(|i| i.kind.as_str() == "heading")
        .map(|i| i.label.as_str())
        .collect();
    assert_eq!(
        headings,
        vec!["Chapter One", "Chapter Two"],
        "an `===` underline is a level-1 heading and `---` a level-2"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The summary says out loud that its segmentation is a guess. That honesty is
/// the whole reason a generic fallback is acceptable: a caller can tell the
/// difference between "this is a Markdown document with five headings" and "I
/// think these blank lines might be sections".
#[test]
fn confidence_is_reported_as_a_guess() {
    let dir = temp_dir("confidence");
    let file = dir.join("blob.weird");
    std::fs::write(&file, "one paragraph\n\nanother paragraph\n").unwrap();

    let summary = summarize_forced("text", &file);
    assert_eq!(
        summary.metadata.get("confidence").map(String::as_str),
        Some("low"),
        "an unsignalled segmentation must not claim high confidence"
    );
    assert_eq!(
        summary.metadata.get("low_confidence").map(String::as_str),
        Some("true")
    );
    assert!(
        summary.metadata.contains_key("segmentation"),
        "the summary should say how it segmented: {:?}",
        summary.metadata
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// An empty file summarizes to no items without claiming a segmentation.
#[test]
fn empty_file_produces_no_items() {
    let dir = temp_dir("empty");
    let file = dir.join("empty.weird");
    std::fs::write(&file, "").unwrap();

    let summary = summarize_forced("text", &file);
    assert!(
        summary.items.is_empty(),
        "an empty file has nothing to segment, got {:?}",
        outline(&summary)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The text summarizer's spans obey the same invariants as every other format's:
/// a span addresses real bytes, line numbers stay inside the file, and no
/// whitespace-only gap separates two items.
#[test]
fn spans_obey_the_shared_invariants() {
    let dir = temp_dir("invariants");
    let file = dir.join("doc.weird");
    let body = "Alpha\n=====\n\nFirst block.\n\nSecond block.\n\nGamma\n-----\n\nThird.\n";
    std::fs::write(&file, body).unwrap();

    let summary = summarize_forced("text", &file);
    let source = agent_reader::Source::from_path(&file).unwrap();
    let bytes = std::fs::read(&file).unwrap();

    for item in &summary.items {
        assert!(item.span.end <= bytes.len());
        assert!(!item.span.is_empty());
        assert!(item.first_line >= 1 && item.last_line <= summary.total_lines);
        assert!(!item.label.trim().is_empty());
    }

    // No whitespace-only gap between consecutive items.
    let mut spans: Vec<(usize, usize)> = summary
        .items
        .iter()
        .map(|i| (i.span.start, i.span.end))
        .collect();
    spans.sort_unstable();
    let mut covered = false;
    let mut prev_end = 0usize;
    for (start, end) in spans {
        if covered && start > prev_end {
            let gap = &bytes[prev_end..start];
            assert!(
                gap.iter().any(|b| !b.is_ascii_whitespace()),
                "whitespace-only gap at {prev_end}..{start}: {:?}",
                String::from_utf8_lossy(gap)
            );
        }
        covered = true;
        prev_end = prev_end.max(end);
    }
    let _ = &source;
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- helpers

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("agr-text-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn summarize_forced(format: &str, path: &std::path::Path) -> agent_reader::Summary {
    let source = agent_reader::Source::from_path(path)
        .unwrap_or_else(|e| panic!("loading {}: {e}", path.display()));
    agent_reader::summarize::by_name(format)
        .unwrap_or_else(|| panic!("no summarizer named {format}"))
        .summarize(&source, &Default::default())
}
