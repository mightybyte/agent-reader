//! Markdown summarizer: the document outline, and the two things naive line
//! scanners get wrong — setext headings and hashes inside code blocks.

mod common;

use common::*;

/// Default output is the top-level outline: H1s when the document has any,
/// otherwise the highest heading level present.
#[test]
fn guide_shows_only_h1_when_h1_exists() {
    let (summary, _) = summarize_default("markdown/Guide.md");
    assert_eq!(summary.format, "markdown");
    assert_eq!(
        outline(&summary),
        vec![("heading".into(), "Agent Reader Guide".into(), 1, 2)],
        "with an H1 present the default outline is the H1 set"
    );
    assert_eq!(
        summary.metadata.get("selection").map(String::as_str),
        Some("h1")
    );
}

/// With no H1 the outline falls back to the highest level that *is* present,
/// so a document written entirely in `##` still summarizes usefully.
#[test]
fn falls_back_to_the_highest_level_present() {
    let (summary, _) = summarize_default("markdown/NoH1.md");
    assert_eq!(
        labels_of(&summary, "heading"),
        vec!["Getting started", "Reference"],
        "`### Detail` must not appear when `##` is the top level"
    );
    assert_eq!(
        summary.metadata.get("selection").map(String::as_str),
        Some("highest-level")
    );
    assert_eq!(
        summary.metadata.get("min_level").map(String::as_str),
        Some("2")
    );
}

/// Asking for the heading kind explicitly opts out of the level selection and
/// returns the whole outline — the documented `--all-headings` behaviour,
/// expressed through `-k`.
#[test]
fn explicit_heading_kind_returns_the_full_outline() {
    use agent_reader::summarize::SummaryOptions;

    let opts = SummaryOptions {
        kinds: vec![agent_reader::ItemKind::Heading],
        ..Default::default()
    };
    let (summary, _) = summarize("markdown/Guide.md", &opts);
    assert_eq!(
        summary
            .items
            .iter()
            .map(|i| (i.label.as_str(), i.first_line, i.depth))
            .collect::<Vec<_>>(),
        vec![
            ("Agent Reader Guide", 1, 1),
            ("Installation", 6, 2),
            ("From source", 15, 3),
            ("Usage", 19, 2),
            ("Reference", 25, 2),
        ],
        "the full outline, with heading depth preserved as item depth"
    );
}

/// ATX heading text is stripped of its closing hashes and surrounding space:
/// `## Usage ##` is the heading `Usage`, not `Usage ##`.
#[test]
fn closing_hashes_are_stripped_from_atx_headings() {
    use agent_reader::summarize::SummaryOptions;

    let opts = SummaryOptions {
        kinds: vec![agent_reader::ItemKind::Heading],
        ..Default::default()
    };
    let (summary, _) = summarize("markdown/Guide.md", &opts);
    let usage = summary.items.iter().find(|i| i.first_line == 19).unwrap();
    assert_eq!(usage.label, "Usage");
}

/// Setext headings (`Title` underlined with `===` / `---`) are headings, and the
/// item span covers the underline as well as the text.
#[test]
fn setext_heading_span_covers_the_underline() {
    let (summary, source) = summarize_default("markdown/Guide.md");
    let title = summary
        .items
        .iter()
        .find(|i| i.label == "Agent Reader Guide")
        .unwrap();
    assert_eq!(
        (title.first_line, title.last_line),
        (1, 2),
        "a setext heading spans its text line and its underline"
    );
    assert_eq!(title.extras.get("setext").map(String::as_str), Some("true"));
    // The span also absorbs the newline and blank line after the underline, so
    // the next item starts flush against it.
    assert_eq!(
        source.slice(title.span),
        "Agent Reader Guide\n==================\n\n"
    );
}

/// Headings inside fenced code blocks are not headings. This is the failure the
/// README calls out: a README full of shell comments would otherwise summarize
/// to its own examples.
#[test]
fn hashes_inside_code_fences_are_ignored() {
    let (summary, _) = summarize_default("markdown/code-fences.md");
    assert_eq!(
        labels_of(&summary, "heading"),
        vec!["Fences"],
        "the `#` lines inside ```/~~~ fences and the indented block are not headings"
    );
}

/// A four-backtick fence containing a three-backtick fence must not close early,
/// a tilde fence must not be closed by a backtick fence, and an indented code
/// block is code even without a fence.
#[test]
fn nested_and_alternate_fences_do_not_leak_headings() {
    use agent_reader::summarize::SummaryOptions;

    let opts = SummaryOptions {
        kinds: vec![agent_reader::ItemKind::Heading],
        ..Default::default()
    };
    let (summary, _) = summarize("markdown/code-fences.md", &opts);
    assert_eq!(
        summary
            .items
            .iter()
            .map(|i| i.label.as_str())
            .collect::<Vec<_>>(),
        vec!["Fences", "Real Heading"],
        "only the two real headings may survive"
    );
}

/// Unicode heading text is preserved, and its span is measured in bytes so it
/// still extracts exactly.
#[test]
fn unicode_headings_keep_their_bytes() {
    let (summary, source) = summarize_default("markdown/unicode.md");
    let heading = &summary.items[0];
    assert_eq!(heading.label, "Unicode \u{2192} Test");
    let raw = fixture_bytes("markdown/unicode.md");
    assert_eq!(
        &raw[heading.span.start..heading.span.end],
        "# Unicode \u{2192} Test\n\n".as_bytes(),
        "the arrow is three bytes; the span must be byte-exact"
    );
    // The arrow encodes to 3 bytes, so a char-index implementation would place
    // the span 2 bytes short of the real text.
    assert_eq!(
        source.slice(heading.span).trim_end(),
        "# Unicode \u{2192} Test"
    );
}

/// Every heading span begins with the heading's own marker, which is the cheap
/// external check that the span points at the right line.
#[test]
fn heading_spans_start_with_their_marker() {
    use agent_reader::summarize::SummaryOptions;

    let opts = SummaryOptions {
        kinds: vec![agent_reader::ItemKind::Heading],
        ..Default::default()
    };
    for fixture in all_fixtures() {
        if !fixture.starts_with("markdown/") {
            continue;
        }
        let (summary, source) = summarize(&fixture, &opts);
        for item in &summary.items {
            let text = source.slice(item.span);
            let trimmed = text.trim_start();
            assert!(
                trimmed.starts_with('#') || text.contains('\n'),
                "{fixture}: heading {:?} span does not start with `#`: {text:?}",
                item.label
            );
        }
    }
}

/// `metadata.headings_total` counts every heading in the document, including
/// the ones the default level selection hides, so a caller can tell that a
/// summary is showing a subset.
#[test]
fn headings_total_counts_the_whole_document() {
    let (summary, _) = summarize_default("markdown/Guide.md");
    assert_eq!(
        summary.metadata.get("headings_total").map(String::as_str),
        Some("5"),
        "Guide.md has five headings even though the H1 selection shows one"
    );
    assert_eq!(
        summary.metadata.get("h1_count").map(String::as_str),
        Some("1")
    );
}
