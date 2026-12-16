//! CSS summarizer: the sheet's rules, grouped and cut at a chosen depth.
//!
//! The scanner's own edges — a brace inside a string or a `url()`, an at-import
//! with no block, nesting — are unit-tested in `src/lang/css.rs` beside the
//! code. These tests are about what a reader sees:
//!
//! 1. **Adjacent rules sharing a subject are one item**, because a developer
//!    navigates by "where `.card` is defined", not by "the 40th rule".
//! 2. **A sheet with a real choice gets an outline**, and one without is
//!    reported as the one region it actually is.
//!
//! ## On the harness metrics
//!
//! `examples/compare` reports CSS `label quality` as 0.07. That number is not a
//! defect and it is not a result: the metric asks whether a label is a *bare
//! identifier* (`fold_diacritics`), and a CSS selector is not one — `.card`
//! begins with a dot. The metric was defined in `docs/roadmap.md` §4 against
//! declaration languages, and it does not transfer to a language whose names are
//! selectors. Asserting on it here would either fail on correct output or force
//! the labels to be something worse than a selector. So this file asserts the
//! properties that *do* transfer — spans, grouping, nesting, kinds — and the
//! roadmap entry records the gap rather than papering over it.
//!
//! `R = 0.57` (fewer items than the fallback's sections) is the same kind of
//! number read the other way: grouping merges rules, which is the point.

mod common;

use agent_reader::item::ItemKind;
use agent_reader::summarize::SummaryOptions;
use common::*;

fn labels(kind: &str) -> Vec<String> {
    let (summary, _) = summarize_default("css/sheet.css");
    labels_of(&summary, kind)
}

/// The sheet's top level is its rules, named by their selectors.
#[test]
fn the_outline_is_the_sheets_rules() {
    let (summary, _) = summarize_default("css/sheet.css");
    assert_eq!(summary.format, "css");
    assert_eq!(
        summary.metadata.get("selection").map(String::as_str),
        Some("adaptive")
    );
    let rules = labels("rule");
    for expected in [".card", ".layout", "@keyframes fade"] {
        assert!(
            rules.iter().any(|r| r == expected),
            "the outline must contain {expected:?}: {rules:?}"
        );
    }
}

/// Adjacent rules whose subject is the same are one item, and the item says how
/// many rules it stands for.
#[test]
fn adjacent_rules_sharing_a_subject_are_one_item() {
    let (summary, _) = summarize_default("css/sheet.css");
    let card = summary
        .items
        .iter()
        .find(|i| i.label == ".card")
        .expect("the `.card` group");
    // `.card`, `.card:hover` and `.card::before` are adjacent and share a
    // subject, so they are one group of three.
    assert_eq!(card.extras.get("rules").map(String::as_str), Some("3"));
    assert!(
        !summary.items.iter().any(|i| i.label == ".card:hover"),
        "a state of `.card` belongs to the `.card` group, not beside it"
    );
}

/// `@import` is an import, labelled with the path it names, so `-k import` is
/// the "what does this sheet pull in" query.
#[test]
fn an_at_import_is_an_import_labelled_with_its_path() {
    let imports = labels("import");
    assert_eq!(imports, vec!["./tokens.css"]);
}

/// Rules inside an `@media` block nest one level in, so extracting the block
/// returns the whole block and `-k rule` still finds the rules.
///
/// Asserted through `-k rule` rather than the default summary, because on a
/// sheet this small the chosen cut *is* the shallow one: the breakpoint is a
/// single item spanning its two rules, which is the right answer for a reader.
/// The nesting is a property of the tree, and `-k` is how the tree is asked for.
#[test]
fn rules_inside_an_at_rule_nest_under_it() {
    let opts = SummaryOptions {
        kinds: vec![ItemKind::Rule],
        ..Default::default()
    };
    let (summary, source) = summarize("css/sheet.css", &opts);
    let media = summary
        .items
        .iter()
        .find(|i| i.label.starts_with("@media"))
        .expect("the media block");
    assert_eq!(media.depth, 0);
    let nested: Vec<_> = summary
        .items
        .iter()
        .filter(|i| i.depth == 1)
        .collect();
    assert!(
        nested.iter().any(|i| i.label == ".layout"),
        "the rules inside the breakpoint are items one level in: {:?}",
        summary.items.iter().map(|i| (&i.label, i.depth)).collect::<Vec<_>>()
    );
    // The block's span covers its rules, so extraction returns them.
    let text = source.slice(media.span);
    assert!(text.contains(".layout {"), "{text}");
    assert!(text.contains("display: block;"), "{text}");
}

/// A brace inside a string or a data URI does not end a block early. Without
/// this, `content: "}"` in `.card::before` closes `.card` on its own line and
/// every span after it is wrong.
#[test]
fn a_brace_inside_a_string_does_not_close_the_rule() {
    let (summary, source) = summarize_default("css/sheet.css");
    let card = summary
        .items
        .iter()
        .find(|i| i.label == ".card")
        .expect("the `.card` group");
    let text = source.slice(card.span);
    assert!(
        text.contains("content: \"}\""),
        "the `}}` inside the string is content, not a delimiter: {text:?}"
    );
    assert!(
        !text.contains(".card-title"),
        "the group ends at `.card-title`, not before it: {text:?}"
    );
}

/// A one-line minified sheet is still scanned into its rules, and the whole file
/// being one line does not make it one undifferentiated region.
#[test]
fn a_minified_sheet_is_scanned_into_its_rules() {
    let (summary, _) = summarize_default("css/minified.css");
    assert_eq!(summary.format, "css");
    let rules = labels_of(&summary, "rule");
    assert_eq!(
        rules,
        vec![".a", ".b", ".c", ".d", ".e", ".f"],
        "six rules on one line are six items"
    );
}

/// `-k rule` asks for the kind, so it returns every rule in the sheet — not the
/// cut the default summary chose.
#[test]
fn an_explicit_kind_filter_returns_every_rule() {
    let opts = SummaryOptions {
        kinds: vec![ItemKind::Rule],
        ..Default::default()
    };
    let (summary, _) = summarize("css/sheet.css", &opts);
    assert_eq!(
        summary.metadata.get("selection").map(String::as_str),
        Some("all")
    );
    assert!(
        summary.items.iter().any(|i| i.label == ".card-title"),
        "every rule, including the ones the cut hid"
    );
}

/// Extraction returns the bytes of the group, so a caller can read a component's
/// whole definition without re-parsing.
#[test]
fn extracting_a_group_returns_every_rule_in_it() {
    let (summary, source) = summarize_default("css/sheet.css");
    let card = summary
        .items
        .iter()
        .find(|i| i.label == ".card")
        .expect("the `.card` group");
    let text = source.slice(card.span);
    assert!(text.contains("border: 1px solid var(--ink);"), "{text}");
    assert!(text.contains("border-color: blue;"), "{text}");
}

/// Every span addresses real bytes, which is the invariant everything else
/// depends on.
#[test]
fn spans_address_their_own_content() {
    for fixture in ["css/sheet.css", "css/minified.css"] {
        let (summary, _) = summarize(&fixture, &SummaryOptions::default());
        let bytes = fixture_bytes(fixture);
        for item in &summary.items {
            assert!(
                item.span.end <= bytes.len() && item.span.start <= item.span.end,
                "{fixture}: {} has a bad span {:?} for {} bytes",
                item.label,
                item.span,
                bytes.len()
            );
            assert!(!item.label.is_empty(), "{fixture}: an empty label");
            assert!(
                !item.label.contains('\n'),
                "{fixture}: multi-line label {:?}",
                item.label
            );
        }
    }
}

/// The JSON output carries the rules, their depth and their at-keyword, so a
/// consumer can rebuild the tree.
#[test]
fn json_output_carries_the_rule_tree() {
    let (summary, source) = summarize_default("css/sheet.css");
    let doc = json(&summary, &source);
    assert_eq!(doc["format"], "css");
    let items = doc["items"].as_array().expect("items");
    let media = items
        .iter()
        .find(|i| i["label"].as_str().is_some_and(|l| l.starts_with("@media")))
        .expect("the media block in JSON");
    assert_eq!(media["extras"]["at"], "media");
    assert!(
        items.iter().any(|i| i["kind"] == "import"),
        "the at-import is an import item"
    );
}
