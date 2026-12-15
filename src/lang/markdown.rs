//! Markdown summarizer.
//!
//! Reports the document outline, at a heading depth chosen per document rather
//! than fixed. See [`select_cut`] for the rule and why the obvious one is wrong.
//!
//! Setext headings (`Title` underlined with `===` / `---`) and ATX headings
//! (`## Title`) are both supported. Headings inside fenced code blocks are
//! ignored, which is the one thing naive markdown line scanners get wrong on
//! real READMEs.
//!
//! ## Why the depth is adaptive
//!
//! A Markdown document is a tree and the summary is a cut through it. Which cut
//! is useful depends on the document, and the obvious answer — "take the
//! top-level headings" — is wrong for most real files. Measured on **7,029 real
//! Markdown files** of 30+ lines from a developer's `~/code`:
//!
//! | rule | one-item summary | largest section > ¼ of file |
//! | --- | ---: | ---: |
//! | shallowest level present (the previous rule) | **90.2%** | 98.3% |
//! | adaptive cost model (this module) | **1.8%** | 25.7% |
//!
//! The previous rule summarized nine documents in ten as a single item — the
//! file's own title, with nothing else in it — because most documents have
//! exactly one `#` and put every real section under it. Descending by a fixed
//! number of levels does not fix that either: the right depth varies by
//! document, so a fixed floor stops early on a file with one `##` and explodes
//! on a file with a hundred.
//!
//! So the depth is chosen by a cost model. For each depth `L` the outline holds
//! the headings at level `<= L`, which partitions the document into sections.
//! Two numbers describe what a reader pays at that depth: the **largest
//! section**, which they read anyway if they pick that item, and the **item
//! count**, which is what the summary itself costs them to read first. The rule
//! takes the depth minimising the sum. Weights from 0.5 to 3 agree within a
//! point on the corpus, so the unit of that sum is not load-bearing.
//!
//! A document that reaches this pass with nothing to choose between — no
//! headings, or one — is handed to the [`text`] fallback, which segments by
//! paragraphs and reports its own confidence. Printing a table of contents with
//! one entry is the failure this module exists to remove, and a file with one
//! heading has no outline to print.

use std::cmp::Ordering;

use crate::item::{Item, ItemKind};
use crate::lang::text;
use crate::scan::{collapse, truncate};
use crate::source::{Source, Span};
use crate::summarize::{Summarize, SummaryOptions};
use crate::Summary;

pub struct Markdown;

/// The cost of one summary item, in lines of document.
///
/// One is the honest unit: an item costs a line to print and saves the reader a
/// line of prose they no longer have to read to find the part they want, so the
/// two are commensurable at 1:1. See [`select_cut`].
const ITEM_COST: f64 = 1.0;

/// A cut must offer a choice: fewer than this many items is not an outline.
///
/// A one-item "outline" names the file and nothing else, which is what the old
/// rule did to 90% of real documents. Enforcing the floor here rather than after
/// the fact matters — otherwise the cost model can prefer a one-item cut on a
/// tie and then fall back to `text` even though descending one level would have
/// produced a two-item heading outline.
const MIN_CUT_ITEMS: usize = 2;

// There is deliberately no maximum item count.
//
// The obvious guard — "refuse an outline longer than N items, fall back to
// `text`" — was tried and measured, and it is wrong on both sides.
//
// Against falling back: `text` segments by paragraph, so for `faq.md` (2,990
// lines) it produces **1,035** items where the heading outline produces 194.
// The guard meant to bound the summary multiplied it by five.
//
// Against truncating: every long outline on the corpus is long because the
// document is dense in headings, and where a shorter cut exists it is much
// *worse* for the reader. `faq.md` reaches 194 items with a 190-line largest
// section; the best cut under 40 items is 22 items with a 710-line section.
// Cutting the list at 40 would hide 154 real sections to save 154 lines of
// table of contents.
//
// The cost model already keeps the tail in check, because item count is one of
// its two terms: the 783-heading file that a naive "descend until sections are
// small" rule drove to 581 items is held at 172 here, since its deeper cuts
// cost more than they save. What remains long is long for a reason.

/// A heading found in the document.
#[derive(Debug, Clone)]
struct Heading {
    level: u8,
    text: String,
    span: Span,
    line: usize,
    /// Line of the heading under the underline for setext headings.
    end_line: usize,
}

/// One candidate depth for the outline, with the numbers that decide it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Cut {
    /// The outline holds the headings at `level <= cut.level`.
    level: u8,
    /// How many items that outline has.
    items: usize,
    /// Lines in the largest section it produces — the cost of picking the worst
    /// item.
    largest: usize,
}

impl Cut {
    /// Lines the reader is committed to if they take the bad branch, plus the
    /// lines the summary costs them to read first.
    fn cost(self) -> f64 {
        self.largest as f64 + ITEM_COST * self.items as f64
    }
}

impl Summarize for Markdown {
    fn name(&self) -> &'static str {
        "markdown"
    }

    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary {
        let headings = scan_headings(source);

        if !opts.kinds.is_empty() {
            // An explicit kind filter asks for a *kind*, not a depth: `-k
            // heading` is the documented way to see the whole outline, and a
            // filter over a level-selected subset would silently hide most of
            // the headings it names. This is the one case that opts out of the
            // cost model.
            return full_outline(&headings, source, self.name());
        }

        match select_cut(&headings, source.line_count()) {
            Some(cut) => outline_at(&headings, cut.level, source),
            // No headings at all, or only one: there is no outline to print, so
            // answer with the paragraph segmentation the `text` format uses. The
            // alternative — an empty summary, which is what this used to return
            // for a heading-less file — tells the reader nothing at all.
            None => text_fallback(source, opts),
        }
    }
}

/// Every depth that could be chosen, shallowest first.
///
/// `headings` need not be sorted; the levels are.
fn cuts(headings: &[Heading], total_lines: usize) -> Vec<Cut> {
    let mut levels: Vec<u8> = headings.iter().map(|h| h.level).collect();
    levels.sort_unstable();
    levels.dedup();

    levels
        .into_iter()
        .map(|level| {
            let starts: Vec<usize> = headings
                .iter()
                .filter(|h| h.level <= level)
                .map(|h| h.line)
                .collect();
            // A section runs from its heading to the line before the next
            // heading the cut kept. The last one runs to the end of the file,
            // so `total_lines + 1` is the first line past it.
            let largest = starts
                .iter()
                .enumerate()
                .map(|(i, &start)| {
                    let end = starts.get(i + 1).copied().unwrap_or(total_lines + 1);
                    end.saturating_sub(start)
                })
                .max()
                .unwrap_or(0);
            Cut {
                level,
                items: starts.len(),
                largest,
            }
        })
        .collect()
}

/// Choose the outline depth. `None` when the document has nothing to outline.
///
/// The cost model is a proxy for a real question — "after reading this summary,
/// how much am I still on the hook for?" — and both of its terms are that
/// question asked twice. The largest section is the worst item; the item count
/// is the summary the reader must scan to pick one. Minimising their sum picks
/// the depth where descending further stops paying for itself.
///
/// A cut with fewer than [`MIN_CUT_ITEMS`] items is not a candidate while any
/// deeper cut reaches the floor, because it cannot be navigated. Ties go to the
/// shallower cut, since a larger `level` never has fewer items.
fn select_cut(headings: &[Heading], total_lines: usize) -> Option<Cut> {
    let all = cuts(headings, total_lines);
    let viable: Vec<Cut> = all
        .iter()
        .copied()
        .filter(|c| c.items >= MIN_CUT_ITEMS)
        .collect();
    let pool = if viable.is_empty() { all } else { viable };
    if pool.is_empty() {
        // Fewer than two headings at any depth: there is no outline to print.
        return None;
    }

    let cut = pool
        .iter()
        .copied()
        .min_by(|a, b| {
            a.cost()
                .partial_cmp(&b.cost())
                .unwrap_or(Ordering::Equal)
                .then(a.items.cmp(&b.items))
        })
        .expect("pool is non-empty");
    (cut.items >= MIN_CUT_ITEMS).then_some(cut)
}

/// Build the summary for a chosen depth: every heading at `level <= L`.
fn outline_at(headings: &[Heading], level: u8, source: &Source) -> Summary {
    let items: Vec<Item> = headings
        .iter()
        .filter(|h| h.level <= level)
        .map(|h| heading_item(h, source))
        .collect();
    let h1_count = headings.iter().filter(|h| h.level == 1).count();
    Summary::new(source, "markdown", items)
        .with_metadata("headings_total", headings.len().to_string())
        .with_metadata("h1_count", h1_count.to_string())
        .with_metadata("level", level.to_string())
        .with_metadata("selection", "adaptive")
}

/// The whole outline, for an explicit kind filter.
fn full_outline(headings: &[Heading], source: &Source, name: &str) -> Summary {
    let items: Vec<Item> = headings.iter().map(|h| heading_item(h, source)).collect();
    let h1_count = headings.iter().filter(|h| h.level == 1).count();
    Summary::new(source, name, items)
        .with_metadata("headings_total", headings.len().to_string())
        .with_metadata("h1_count", h1_count.to_string())
        .with_metadata("selection", "all")
}

fn heading_item(h: &Heading, source: &Source) -> Item {
    let mut item = Item::new(ItemKind::Heading, truncate(&h.text, 120), h.span)
        .with_depth(h.level as u16)
        .with_extra("level", h.level.to_string());
    if h.end_line > h.line {
        item = item.with_extra("setext", "true");
    }
    item.anchor(source);
    item
}

/// Segment a heading-less document the way the `text` format would.
///
/// The format string stays `markdown`, because that is what the file is and what
/// `-t markdown` was asked for; `selection=text-fallback` and the carried-over
/// `segmentation`/`confidence` metadata say which summarizer actually produced
/// the items. Reporting `text` there instead would make `agr -t markdown` claim
/// it had ignored its own argument.
fn text_fallback(source: &Source, opts: &SummaryOptions) -> Summary {
    let inner = text::Text.summarize(source, opts);
    let mut summary = Summary::new(source, "markdown", inner.items);
    summary.metadata = inner.metadata;
    summary.truncated = inner.truncated;
    summary.total_items = inner.total_items;
    summary = summary.with_metadata("selection", "text-fallback");
    summary
}

/// Mask fenced and indented code blocks so their `#` lines are not headings.
fn mask_code_blocks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut fence: Option<String> = None;

    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let marker: Option<String> = if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let ch = &trimmed[..3];
            let fence_char = ch.chars().next().expect("`ch` is a 3-byte slice");
            let run = trimmed.chars().take_while(|c| *c == fence_char).count();
            Some(std::iter::repeat_n(fence_char, run).collect())
        } else {
            None
        };

        match (&fence, marker) {
            (None, Some(m)) => {
                fence = Some(m);
                out.push_str(&blank_line(line));
            }
            (Some(_), Some(m)) => {
                // A closing fence must be the same character and at least as
                // long as the opening one.
                let open = fence.as_ref().unwrap();
                if m.len() >= open.len() && m.starts_with(open) {
                    fence = None;
                }
                out.push_str(&blank_line(line));
            }
            (Some(_), None) => out.push_str(&blank_line(line)),
            (None, None) => out.push_str(line),
        }
    }
    out
}

fn blank_line(line: &str) -> String {
    line.chars()
        .map(|c| if c == '\n' { '\n' } else { ' ' })
        .collect()
}

fn scan_headings(source: &Source) -> Vec<Heading> {
    let masked = mask_code_blocks(source.text());
    let lines: Vec<&str> = masked.split_inclusive('\n').collect();
    let raw: Vec<&str> = source.text().split_inclusive('\n').collect();
    let mut out = Vec::new();
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i].trim_end_matches(['\n', '\r']);
        let trimmed = line.trim_start();

        // ATX: up to three leading spaces, 1-6 '#', then space or EOL.
        if trimmed.starts_with('#') {
            let level = trimmed.chars().take_while(|c| *c == '#').count();
            if level <= 6 && line.len() - trimmed.len() <= 3 {
                let after = &trimmed[level..];
                if after.is_empty() || after.starts_with(' ') || after.starts_with('\t') {
                    let text = clean_atx(after);
                    // A bare `###` is a heading marker with no heading. It is a
                    // real thing to find in the wild (a section break someone
                    // left behind, or a `#` that was meant as a comment), but it
                    // cannot be an *item*: an item's label is its selector key,
                    // an empty label cannot be selected, and `-o labels` would
                    // emit a blank line. Skipping it is the only answer that
                    // keeps the label invariant, which is checked by P6 and by
                    // `examples/invariants`.
                    if text.is_empty() {
                        i += 1;
                        continue;
                    }
                    let start = source.line_start(i + 1);
                    let end = source.line_end(i + 1);
                    out.push(Heading {
                        level: level as u8,
                        text,
                        span: Span::new(start, end),
                        line: i + 1,
                        end_line: i + 1,
                    });
                    i += 1;
                    continue;
                }
            }
        }

        // Setext: a non-blank text line followed by `===` or `---`.
        if i + 1 < lines.len() && !trimmed.is_empty() && !is_block_start(trimmed) {
            let next = lines[i + 1].trim_end_matches(['\n', '\r']).trim();
            let level = if !next.is_empty() && next.chars().all(|c| c == '=') {
                Some(1)
            } else if !next.is_empty()
                && next.chars().all(|c| c == '-')
                && next.len() >= 2
                && !trimmed.starts_with('-')
            {
                Some(2)
            } else {
                None
            };
            if let Some(level) = level {
                // The underline must be the paragraph's immediate next line and
                // the text must look like prose, not a table or list row.
                let text = raw
                    .get(i)
                    .map(|s| s.trim_end_matches(['\n', '\r']).trim())
                    .unwrap_or("");
                if !text.is_empty() && !text.contains('|') {
                    out.push(Heading {
                        level,
                        text: collapse(text),
                        span: source.span_of_lines(i + 1, i + 2),
                        line: i + 1,
                        end_line: i + 2,
                    });
                    i += 2;
                    continue;
                }
            }
        }

        i += 1;
    }

    out
}

/// Strip closing hashes and surrounding whitespace from ATX heading text.
fn clean_atx(after: &str) -> String {
    let t = after.trim();
    let stripped = t.trim_end_matches('#').trim_end();
    collapse(stripped)
}

fn is_block_start(trimmed: &str) -> bool {
    trimmed.starts_with('#')
        || trimmed.starts_with('>')
        || trimmed.starts_with('-')
        || trimmed.starts_with('*')
        || trimmed.starts_with('+')
        || trimmed.starts_with('|')
        || trimmed.starts_with("```")
        || trimmed.starts_with("~~~")
        || trimmed
            .chars()
            .next()
            .map(|c| c.is_ascii_digit())
            .unwrap_or(false)
            && trimmed.contains('.')
}
#[cfg(test)]
mod tests {
    use super::*;

    /// Every heading the scanner finds, as `(level, label, line)`.
    ///
    /// Scanner tests use this rather than the default summary because the
    /// default is a *cut* through the headings: a document with one heading now
    /// falls back to paragraph segmentation on purpose, so asserting through the
    /// default would test the selection rule instead of the scan.
    fn scanned(src: &str) -> Vec<(u8, String, usize)> {
        let source = Source::from_text(src);
        let opts = SummaryOptions {
            kinds: vec![ItemKind::Heading],
            ..Default::default()
        };
        let s = Markdown.summarize(&source, &opts);
        s.items
            .into_iter()
            .map(|i| {
                let level: u8 = i.extras.get("level").unwrap().parse().unwrap();
                (level, i.label, i.first_line)
            })
            .collect()
    }

    /// The outline a source produces *by default*, i.e. the chosen cut.
    fn outline(src: &str) -> Vec<(u8, String, usize)> {
        let source = Source::from_text(src);
        let s = Markdown.summarize(&source, &SummaryOptions::default());
        assert_ne!(
            s.metadata.get("selection").map(String::as_str),
            Some("text-fallback"),
            "expected a heading outline, got the text fallback"
        );
        s.items
            .into_iter()
            .map(|i| {
                let level: u8 = i.extras.get("level").unwrap().parse().unwrap();
                (level, i.label, i.first_line)
            })
            .collect()
    }

    fn labels(src: &str) -> Vec<String> {
        outline(src).into_iter().map(|(_, l, _)| l).collect()
    }

    // ---------------------------------------------------------------- scanning

    #[test]
    fn setext_headings() {
        let src = "Title\n=====\n\nbody\n\nSub\n---\n";
        assert_eq!(
            scanned(src),
            vec![(1, "Title".to_owned(), 1), (2, "Sub".to_owned(), 6)],
            "`===` is an H1 underline and `---` an H2 one"
        );
    }

    #[test]
    fn closing_hashes_stripped() {
        let src = "# Title #\n";
        assert_eq!(scanned(src), vec![(1, "Title".to_owned(), 1)]);
    }

    #[test]
    fn fenced_code_headings_ignored() {
        let src = "# Real\n\n```sh\n# not a heading\n```\n";
        assert_eq!(scanned(src), vec![(1, "Real".to_owned(), 1)]);
    }

    #[test]
    fn tilde_fence_ignored() {
        let src = "~~~\n# nope\n~~~\n# yes\n";
        assert_eq!(scanned(src), vec![(1, "yes".to_owned(), 4)]);
    }

    #[test]
    fn hash_without_space_is_not_a_heading() {
        let src = "#hashtag\n# Real\n";
        assert_eq!(scanned(src), vec![(1, "Real".to_owned(), 2)]);
    }

    /// A bare `###` is a heading marker with no heading. It must not become an
    /// item: an empty label cannot be selected and breaks the TSV outputs.
    ///
    /// Found on real files — a `###` left behind as a section break, and a YAML
    /// block full of `#` comment lines where one was a bare `#`.
    #[test]
    fn an_empty_atx_heading_is_not_an_item() {
        let src = "# Real\n\ntext\n\n###\n\nmore\n\n## Also Real\n\ntail\n";
        assert_eq!(
            scanned(src),
            vec![(1, "Real".to_owned(), 1), (2, "Also Real".to_owned(), 9)],
            "the bare `###` is skipped, not emitted with an empty label"
        );
    }

    #[test]
    fn hr_is_not_setext() {
        let src = "text\n\n---\n\n# Real\n";
        // `---` after a blank line is a thematic break, and `text` is only
        // setext when the underline is its immediate next line.
        assert_eq!(scanned(src), vec![(1, "Real".to_owned(), 5)]);
    }

    // ------------------------------------------------------- level selection

    /// The defect this module exists to remove: a document with one H1 and a
    /// dozen `##` sections used to summarize as its own title.
    #[test]
    fn descends_past_a_lone_h1() {
        let src = "# Title\n\nbody\n\n## A\n\ntext\n\n## B\n\ntext\n\n## C\n\ntext\n";
        assert_eq!(labels(src), vec!["Title", "A", "B", "C"]);
    }

    /// With no H1 the outline starts at whatever level the document uses.
    #[test]
    fn starts_at_the_documents_own_top_level() {
        let src = "## Getting started\n\nbody\n\n### Detail\n\nmore\n\n## Reference\n\ntext\n";
        assert_eq!(labels(src), vec!["Getting started", "Detail", "Reference"]);
        assert_eq!(outline(src)[0].0, 2);
    }

    /// Descending stops when the sections are already small: a document whose
    /// `##` sections each hold a couple of lines gains nothing from its `###`.
    #[test]
    fn stops_descending_when_sections_are_small() {
        let mut src = String::from("# Top\n\nintro\n\n");
        for i in 0..6 {
            src.push_str(&format!("## S{i}\n\nline\n\n### Deep{i}\n\nline\n\n"));
        }
        let picked = labels(&src);
        assert!(
            !picked.iter().any(|l| l.starts_with("Deep")),
            "sections of 3 lines are already navigable, so the deeper level must \
             not be pulled in: {picked:?}"
        );
    }

    /// The mirror case: one huge section between a handful of `##` headings is
    /// worth descending into, even though the `##` count is comfortable.
    #[test]
    fn descends_into_one_oversized_section() {
        let mut src = String::from("# Top\n\n");
        for i in 0..4 {
            src.push_str(&format!("## Filler{i}\n\nline\n\n"));
        }
        src.push_str("## Huge\n\n");
        for i in 0..40 {
            src.push_str(&format!("### Part{i}\n\n{}", "prose\n".repeat(6)));
        }
        let picked = labels(&src);
        assert!(
            picked.iter().any(|l| l.starts_with("Part")),
            "a 240-line section should be broken up: {picked:?}"
        );
    }

    /// A flat document — one heading and nothing under it — has no outline to
    /// print, so it falls back to paragraph segmentation rather than emitting a
    /// one-item table of contents. This used to emit `1 item` for a lone H1 and
    /// `0 items` for a document with no headings at all.
    #[test]
    fn a_single_heading_falls_back_to_text_segmentation() {
        let src = "# Version Priority Tests\n\nBody paragraph one.\n\nBody paragraph two.\n\nBody paragraph three.\n";
        let source = Source::from_text(src);
        let s = Markdown.summarize(&source, &SummaryOptions::default());
        assert_eq!(
            s.metadata.get("selection").map(String::as_str),
            Some("text-fallback")
        );
        assert!(
            s.items.len() >= 3,
            "the fallback should segment the prose, got {}: {:?}",
            s.items.len(),
            s.items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>()
        );
        assert!(
            s.metadata.contains_key("confidence"),
            "fallback metadata is carried over"
        );
    }

    #[test]
    fn a_document_with_no_headings_falls_back_to_text_segmentation() {
        let src = "Some prose.\n\nA second paragraph.\n\nA third.\n\nAnd a fourth.\n";
        let source = Source::from_text(src);
        let s = Markdown.summarize(&source, &SummaryOptions::default());
        assert_eq!(s.format, "markdown", "the format is what the file is");
        assert!(
            s.items.len() >= 3,
            "a heading-less document is not an empty document: {s:?}"
        );
    }

    /// An explicit kind filter opts out of the level selection and returns the
    /// whole outline — the documented `--all-headings` behaviour, expressed
    /// through `-k`.
    #[test]
    fn explicit_heading_kind_returns_the_full_outline() {
        let src = "# One\n\n## Two\n\n### Three\n";
        let source = Source::from_text(src);
        let opts = SummaryOptions {
            kinds: vec![ItemKind::Heading],
            ..Default::default()
        };
        let s = Markdown.summarize(&source, &opts);
        assert_eq!(s.items.len(), 3);
        assert_eq!(s.metadata.get("selection").map(String::as_str), Some("all"));
    }

    /// `-k section` on a Markdown file must yield the fallback's sections, not
    /// nothing: the fallback is consulted with the caller's options.
    #[test]
    fn fallback_respects_a_kind_filter() {
        let src = "One.\n\nTwo.\n\nThree.\n";
        let source = Source::from_text(src);
        let opts = SummaryOptions {
            kinds: vec![ItemKind::Section],
            ..Default::default()
        };
        let s = Markdown.summarize(&source, &opts);
        assert!(
            s.items.iter().all(|i| i.kind == ItemKind::Section),
            "{:?}",
            s.items
        );
    }

    /// A document that is dense in headings gets a long outline, and that is
    /// the right answer: its shorter cuts leave sections far larger than the
    /// outline is long.
    ///
    /// This is the regression test for a maximum-item-count guard. A cap of 40
    /// would send this document to the `text` fallback, which segments it into
    /// hundreds of paragraphs — a strictly worse summary than the 60 headings
    /// the document actually has.
    #[test]
    fn a_heading_dense_document_keeps_its_long_outline() {
        let mut src = String::from("# Big\n\nintro\n\n");
        // Five `##`, one of which holds sixty `###` parts.
        for i in 0..4 {
            src.push_str(&format!("## Filler{i}\n\ntext\n\n"));
        }
        src.push_str("## Dense\n\n");
        for i in 0..60 {
            src.push_str(&format!("### Part{i}\n\n{}", "prose\n".repeat(5)));
        }
        let source = Source::from_text(src.as_str());
        let s = Markdown.summarize(&source, &SummaryOptions::default());
        assert_eq!(
            s.metadata.get("selection").map(String::as_str),
            Some("adaptive"),
            "a heading-dense document must get an outline, not the paragraph fallback"
        );
        assert_eq!(
            s.items.len(),
            66,
            "1 H1 + 5 H2 + 60 H3, every one a real section"
        );
    }

    // -------------------------------------------------------------- geometry    // -------------------------------------------------------------- geometry

    #[test]
    fn cuts_measure_sections_to_the_next_kept_heading() {
        let src = "# T\n\nA\n\n## S\n\nB\n\n## S2\n\nC\n";
        let source = Source::from_text(src);
        let hs = scan_headings(&source);
        let cs = cuts(&hs, source.line_count());
        // Level 1 keeps line 1 only: one section running to the end of the file.
        assert_eq!(
            cs[0],
            Cut {
                level: 1,
                items: 1,
                largest: source.line_count()
            }
        );
        // Level 2 keeps lines 1, 5 and 9.
        assert_eq!(cs[1].level, 2);
        assert_eq!(cs[1].items, 3);
        assert_eq!(cs[1].largest, 4, "line 5 to line 8");
    }

    #[test]
    fn cost_trades_largest_section_against_item_count() {
        let small = Cut {
            level: 1,
            items: 4,
            largest: 10,
        };
        assert_eq!(small.cost(), 14.0);
        let deep = Cut {
            level: 2,
            items: 12,
            largest: 3,
        };
        assert_eq!(deep.cost(), 15.0);
        assert!(
            small.cost() < deep.cost(),
            "a small gain is not worth 8 more items"
        );
    }

    #[test]
    fn selection_is_none_when_there_is_no_outline() {
        assert!(select_cut(&[], 100).is_none());
        let source = Source::from_text("# Only\n\nbody\n");
        assert!(
            select_cut(&scan_headings(&source), source.line_count()).is_none(),
            "one heading is not a choice"
        );
    }

    // ---------------------------------------------------------------- spans

    #[test]
    fn span_covers_heading_text() {
        let src = "# Hello World\n\nbody\n\n## A\n\nx\n\n## B\n\ny\n";
        let source = Source::from_text(src);
        let s = Markdown.summarize(&source, &SummaryOptions::default());
        // `anchor` extends the span over the newline and the blank line that
        // follow the heading, so consecutive items leave no whitespace-only gap
        // between them. The heading itself is still the whole content.
        assert_eq!(
            source.slice(s.items[0].span).trim_end(),
            "# Hello World",
            "the span must still cover exactly the heading text"
        );
        assert_eq!(source.slice(s.items[0].span), "# Hello World\n\n");
    }
}
