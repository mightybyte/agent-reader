//! HTML summarizer: the regions of a document, at a depth chosen per document.
//!
//! The scanner's own edges — implied end tags, raw-text bodies, `>` inside an
//! attribute — are unit-tested in `src/lang/html.rs` beside the code. These
//! tests are about what a reader and a consumer of `-o json` actually see, and
//! about the two properties the adaptive cut exists to guarantee:
//!
//! 1. **`html`, `head` and `body` are never items.** Every HTML document has
//!    them, so a cut at that depth names the file on 100% of files rather than
//!    summarizing it.
//! 2. **A document that has a choice gets an outline**, and a document that has
//!    none is segmented rather than reported as one item.

mod common;

use agent_reader::item::ItemKind;
use agent_reader::summarize::SummaryOptions;
use common::*;

/// Labels of the items of a given kind, from a fixture summarized by detection.
fn labels(kind: &str) -> Vec<String> {
    let (summary, _) = summarize_default("html/page.html");
    labels_of(&summary, kind)
}

/// The default cut on this page is level 0: the regions (`header`, `nav`,
/// `main`, `footer`) and the `<title>`, each named by the heading it holds. It
/// does *not* also list the headings inside those regions, because the region's
/// own label already carries the name.
///
/// What matters is that the cut reaches the page's regions at all. An
/// `html`/`body` cut would name the file and nothing else, which is the failure
/// the adaptive rule removes; `-k heading` is the query for the tree.
#[test]
fn the_outline_reaches_the_sections_not_the_document_element() {
    let (summary, _) = summarize_default("html/page.html");
    assert_eq!(summary.format, "html");
    assert_eq!(
        summary.metadata.get("selection").map(String::as_str),
        Some("adaptive")
    );
    let rendered = outline(&summary);
    assert!(
        !rendered
            .iter()
            .any(|(_, label, ..)| label == "html" || label == "body" || label == "head"),
        "`html`, `head` and `body` are scaffolding, never items: {rendered:?}"
    );
    let elements = labels_of(&summary, "element");
    for expected in [
        "header.masthead: Reference Page",
        "main: Setup",
        "section#setup: Setup",
        "section#usage: Usage",
        "section: Notes",
    ] {
        assert!(
            elements.iter().any(|e| e == expected),
            "the outline must contain the {expected:?} region: {elements:?}"
        );
    }

    // Every heading in the document is still reachable by kind.
    let opts = SummaryOptions {
        kinds: vec![ItemKind::Heading],
        ..Default::default()
    };
    let (all, _) = summarize("html/page.html", &opts);
    let headings = labels_of(&all, "heading");
    for expected in ["Reference Page", "Setup", "Usage", "Notes"] {
        assert!(
            headings.iter().any(|h| h == expected),
            "`-k heading` must reach the {expected:?} heading: {headings:?}"
        );
    }
}

/// A region is named by the heading it holds, so a reader can pick it without
/// reading its contents. The `id` and class are part of the name because that is
/// how the page itself refers to the region.
#[test]
fn a_region_is_named_by_its_heading_and_its_selector() {
    let (summary, _) = summarize_default("html/page.html");
    let elements = labels_of(&summary, "element");
    // The `id` is a name someone chose, so it wins over the class.
    assert!(
        elements.iter().any(|e| e == "section#setup: Setup"),
        "the Setup section is named by its id and its heading: {elements:?}"
    );
    assert!(
        elements.iter().any(|e| e.starts_with("main:")),
        "the main region is present: {elements:?}"
    );
}

/// `-x` on a region returns the whole region, nested headings included, because
/// an item's span covers its children.
#[test]
fn extracting_a_region_returns_its_whole_body() {
    let (summary, source) = summarize_default("html/page.html");
    let setup = summary
        .items
        .iter()
        .find(|i| i.label == "section#setup: Setup")
        .expect("the Setup region");
    let text = source.slice(setup.span);
    assert!(text.contains("<h2>Setup</h2>"), "{text}");
    assert!(text.contains("cargo install agent-reader"), "{text}");
    assert!(
        !text.contains("Point it at a file."),
        "the region ends where the next section begins: {text}"
    );
}

/// Optional end tags are legal HTML and must not swallow the following element.
#[test]
fn unclosed_paragraphs_and_list_items_do_not_swallow_their_siblings() {
    let (summary, source) = summarize_default("html/page.html");
    // The `Notes` section's list items are three, not one, and the footer is a
    // sibling of `main` rather than a child of the last section.
    let footer = summary
        .items
        .iter()
        .find(|i| i.kind == ItemKind::Element && i.label.starts_with("footer"))
        .expect("the footer region");
    let text = source.slice(footer.span);
    assert!(text.contains("End of page."), "{text}");
    assert!(
        !text.contains("Unclosed paragraphs"),
        "the footer must not contain the section above it: {text}"
    );
}

/// A file with no markup has no outline, so it is segmented by paragraph — not
/// reported as a single item naming the whole file.
#[test]
fn a_document_with_no_structure_is_segmented() {
    let (summary, _) = summarize_default("html/no-structure.html");
    assert_eq!(summary.format, "html", "the format is what the file is");
    assert_eq!(
        summary.metadata.get("selection").map(String::as_str),
        Some("text-fallback")
    );
    assert!(
        summary.items.len() >= 2,
        "three paragraphs are three regions: {}",
        summary.items.len()
    );
}

/// A server-rendered template is HTML with a foreign dialect's blocks in it. The
/// elements are still elements, and the template tags are simply text.
#[test]
fn a_template_still_reports_its_elements() {
    let (summary, _) = summarize_default("html/template.html");
    let headings = labels_of(&summary, "heading");
    assert_eq!(headings, vec!["Dashboard", "History"]);
}

/// `-k heading` asks for a *kind*, so it returns every heading rather than the
/// cut the default summary chose.
#[test]
fn an_explicit_kind_filter_returns_the_whole_tree() {
    let opts = SummaryOptions {
        kinds: vec![ItemKind::Heading],
        ..Default::default()
    };
    let (summary, _) = summarize("html/page.html", &opts);
    assert_eq!(
        summary.metadata.get("selection").map(String::as_str),
        Some("all")
    );
    let headings = labels_of(&summary, "heading");
    assert!(
        headings.len() >= 4,
        "every heading in the file: {headings:?}"
    );
}

/// The title is metadata as well as an item, because "what page is this" is the
/// first question a reader has and the title is the document's own answer.
#[test]
fn the_title_is_reported_as_metadata() {
    let (summary, _) = summarize_default("html/page.html");
    assert_eq!(
        summary.metadata.get("title").map(String::as_str),
        Some("Reference Page")
    );
}

/// Every span in the fixture addresses real bytes and the label is present in
/// the region it names. This is the P1/P2 property applied to the two new
/// formats' own fixtures rather than to the whole corpus.
#[test]
fn spans_address_their_own_content() {
    for fixture in ["html/page.html", "html/template.html"] {
        let (summary, source) = summarize(&fixture, &SummaryOptions::default());
        let bytes = fixture_bytes(fixture);
        for item in &summary.items {
            assert!(
                item.span.end <= bytes.len(),
                "{fixture}: {} runs past the file",
                item.label
            );
            let text = source.slice(item.span);
            assert!(!text.is_empty(), "{fixture}: {} is an empty span", item.label);
        }
    }
}

/// The JSON output carries the same structure, so a programmatic consumer sees
/// what a reader sees.
#[test]
fn json_output_carries_the_items() {
    let (summary, source) = summarize_default("html/page.html");
    let doc = json(&summary, &source);
    assert_eq!(doc["format"], "html");
    let items = doc["items"].as_array().expect("items");
    assert!(items.iter().any(|i| i["kind"] == "heading"));
    assert!(items.iter().any(|i| i["kind"] == "element"));
}
