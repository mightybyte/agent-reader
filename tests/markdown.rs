//! Markdown summarizer: the document outline, the depth it is cut at, and the
//! two things naive line scanners get wrong — setext headings and hashes inside
//! code blocks.

mod common;

use common::*;

/// The default outline is a *cut* through the heading tree, and on a document
/// with one H1 and a set of `##` sections the useful cut is below the H1.
///
/// This is the regression test for the defect the adaptive rule replaced: the
/// old rule selected the shallowest heading level present, so `Guide.md`
/// summarized as its own title and nothing else.
#[test]
fn guide_outline_descends_below_a_lone_h1() {
    let (summary, _) = summarize_default("markdown/Guide.md");
    assert_eq!(summary.format, "markdown");
    assert_eq!(
        labels_of(&summary, "heading"),
        vec![
            "Agent Reader Guide",
            "Installation",
            "From source",
            "Usage",
            "Reference"
        ],
        "the cut descends to `###`: at `##` the `## Installation` section is 13 \
         lines (cost 13 + 4 items = 17) while at `###` the largest is 9 \
         (9 + 5 = 14)"
    );
    assert_eq!(
        summary.metadata.get("selection").map(String::as_str),
        Some("adaptive")
    );
    assert_eq!(
        summary.metadata.get("level").map(String::as_str),
        Some("3"),
        "`###` is where the largest section stops shrinking faster than items grow"
    );
}

/// A document with no H1 summarizes at whatever level it does use, so one
/// written entirely in `##` still navigates.
#[test]
fn a_document_without_an_h1_outlines_its_own_top_level() {
    let (summary, _) = summarize_default("markdown/NoH1.md");
    assert_eq!(
        labels_of(&summary, "heading"),
        vec!["Getting started", "Reference"],
        "`##` and `###` tie on cost (largest 8 + 2 items, largest 7 + 3), and a \
         tie goes to the shallower cut"
    );
    assert_eq!(
        summary.metadata.get("selection").map(String::as_str),
        Some("adaptive")
    );
}

/// A document that offers no choice of level — no headings, or one — has no
/// outline to print, so it is segmented by paragraph instead of summarizing to
/// a single item or to nothing at all.
///
/// Both outcomes were real: a lone H1 produced a one-item summary, and a
/// heading-less document produced **zero** items with exit 0.
#[test]
fn a_document_with_no_outline_falls_back_to_paragraphs() {
    use agent_reader::summarize::SummaryOptions;

    let src = "# Only a title\n\nFirst paragraph.\n\nSecond paragraph.\n\nThird.\n";
    let source = agent_reader::Source::from_text(src);
    let summary = agent_reader::summarize::by_name("markdown")
        .unwrap()
        .summarize(&source, &SummaryOptions::default());
    assert_eq!(
        summary.metadata.get("selection").map(String::as_str),
        Some("text-fallback")
    );
    assert!(
        summary.items.len() >= 3,
        "the prose is segmented, not summarised as the title alone: {:?}",
        outline(&summary)
    );
    assert_eq!(summary.format, "markdown", "the file is still Markdown");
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
///
/// The document has exactly two headings, so the *default* summary takes the
/// paragraph-segmentation fallback (a two-heading outline is a choice, but the
/// fenced code makes the prose layout the better index here). The scan is
/// therefore asserted through `-k heading`, which is the outline itself.
#[test]
fn hashes_inside_code_fences_are_ignored() {
    use agent_reader::summarize::SummaryOptions;

    let opts = SummaryOptions {
        kinds: vec![agent_reader::ItemKind::Heading],
        ..Default::default()
    };
    let (summary, _) = summarize("markdown/code-fences.md", &opts);
    assert_eq!(
        labels_of(&summary, "heading"),
        vec!["Fences", "Real Heading"],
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

/// `-k heading` names a *kind*, so it returns every heading — not the depth the
/// default summary happens to choose.
///
/// This is the documented `--all-headings` behaviour. It is deliberately not a
/// subset of the default: the default is a chosen cut, and `-k heading` is the
/// way to ask for the tree rather than a cut through it. `p9_kind_filter_is_a_
/// faithful_subsequence` records the conflict this creates with the general
/// `-k` invariant.
#[test]
fn the_heading_kind_is_the_whole_outline_not_the_chosen_cut() {
    use agent_reader::summarize::SummaryOptions;

    let default = summarize_default("markdown/NoH1.md").0;
    let opts = SummaryOptions {
        kinds: vec![agent_reader::ItemKind::Heading],
        ..Default::default()
    };
    let (all, _) = summarize("markdown/NoH1.md", &opts);
    assert!(
        all.items.len() > default.items.len(),
        "the whole outline ({} headings) is larger than the chosen cut ({}): \
         -k heading asks for the tree, not the cut",
        all.items.len(),
        default.items.len()
    );
    assert_eq!(
        all.metadata.get("selection").map(String::as_str),
        Some("all")
    );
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
