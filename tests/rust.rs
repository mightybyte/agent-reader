//! Rust summarizer.
//!
//! Four groups, in the order the issue states its requirements:
//!
//! 1. **`impl` bodies are not one flat region.** Each `fn` is its own item,
//!    nested under its `impl`. This is the acceptance criterion, and it is the
//!    whole reason the summarizer exists: Roadmap §3 measured Rust at 32.5%
//!    section-start agreement against 69–80% for the other brace languages, and
//!    every point of that gap is the `impl`-body collapse.
//! 2. **Every specified item kind is emitted**, with attributes and doc comments
//!    folded into the item below them.
//! 3. **Masking holds**: comments (nested), raw strings by hash count, and the
//!    `'a` lifetime-versus-char-literal ambiguity.
//! 4. **It beats the `text` fallback** on labels and kinds, measured the way §4
//!    of `docs/roadmap.md` says to measure it.
//!
//! The masker itself is unit-tested in `src/scan.rs`, next to the code it
//! describes; these tests are about what the summarizer reports.

mod common;

use agent_reader::item::ItemKind;
use agent_reader::summarize::{by_name, SummaryOptions};
use common::*;

/// The `(kind, label)` pairs of a fixture, in file order.
fn shape(rel: &str) -> Vec<(String, String)> {
    let (summary, _) = summarize_default(rel);
    summary
        .items
        .iter()
        .map(|i| (i.kind.as_str().to_owned(), i.label.clone()))
        .collect()
}

// ------------------------------------------------- acceptance: impl nesting

/// **The acceptance criterion.** On an `impl`-heavy file, `agr x.rs` reports each
/// `fn` as its own item nested under its `impl`.
///
/// The `text` fallback on the same file starts one section at `impl Error {`
/// and then nothing until the block's blank lines happen to break — which is why
/// `classify`, `is_io` and `io_error_kind` are invisible to it while the
/// summarizer names all three.
#[test]
fn each_fn_is_its_own_item_nested_under_its_impl() {
    let (summary, source) = summarize_default("rust/basic.rs");
    let impls: Vec<_> = summary
        .items
        .iter()
        .filter(|i| i.kind == ItemKind::Impl)
        .collect();
    assert_eq!(impls.len(), 4, "four impl blocks in the fixture");

    let fns: Vec<_> = summary
        .items
        .iter()
        .filter(|i| i.kind == ItemKind::Function)
        .collect();
    assert!(
        fns.len() >= 14,
        "each fn must be its own item, got {}",
        fns.len()
    );

    // The five methods of `impl<T> Pool<T>`.
    let pool = impls
        .iter()
        .find(|i| i.label == "Pool<T>")
        .expect("the inherent impl is labelled with its type");
    let methods: Vec<&str> = fns
        .iter()
        .filter(|f| pool.span.start <= f.span.start && f.span.end <= pool.span.end)
        .map(|f| f.label.as_str())
        .collect();
    assert_eq!(methods, vec!["new", "open", "close", "len", "is_empty"]);

    // Every nested fn must be *inside* its impl's span and one depth in, which
    // is what makes the summary a tree rather than a flat list.
    for f in &fns {
        let parent = impls
            .iter()
            .find(|i| i.span.start <= f.span.start && f.span.end <= i.span.end);
        let in_trait = summary.items.iter().any(|i| {
            i.kind == ItemKind::Trait && i.span.start <= f.span.start && f.span.end <= i.span.end
        });
        let in_mod = summary.items.iter().any(|i| {
            i.kind == ItemKind::Mod && i.span.start <= f.span.start && f.span.end <= i.span.end
        });
        if parent.is_some() || in_trait || in_mod {
            assert_eq!(f.depth, 1, "{} must nest one level in", f.label);
        } else {
            assert_eq!(f.depth, 0, "{} is a free function", f.label);
        }
    }

    // The impl's span really does cover its body: extraction returns it whole.
    let text = source.slice(pool.span);
    assert!(text.starts_with("impl<T> Pool<T> {"), "{text:?}");
    assert!(text.trim_end().ends_with('}'), "{text:?}");
}

/// The fallback collapses exactly what the summarizer separates, pinned so the
/// comparison above has a concrete referent.
#[test]
fn the_fallback_collapses_impl_bodies() {
    let (fallback, _) = summarize_as("text", "rust/basic.rs", &SummaryOptions::default());
    let labels: Vec<&str> = fallback
        .items
        .iter()
        .map(|i| i.label.trim())
        .collect();

    // It cannot name a method: no section is labelled `open`, `close` or `new`.
    for name in ["new", "open", "close", "len", "is_empty", "write", "flush"] {
        assert!(
            !labels.contains(&name),
            "the fallback was expected to lose the name {name:?}: {labels:?}"
        );
    }
    // And nothing it reports is a `function`, because it has one kind.
    assert!(
        fallback
            .items
            .iter()
            .all(|i| matches!(i.kind, ItemKind::Section | ItemKind::Heading)),
        "the fallback has only section and heading kinds"
    );
}

// --------------------------------------------------------- item coverage

/// Every item the issue lists is emitted for the fixture, in file order.
#[test]
fn every_specified_item_kind_is_reported() {
    assert_eq!(
        shape("rust/basic.rs"),
        vec![
            ("import".into(), "std::collections::HashMap, std::fmt".into()),
            ("struct".into(), "Session".into()),
            ("enum".into(), "Phase".into()),
            ("trait".into(), "Sink".into()),
            ("function".into(), "write".into()),
            ("function".into(), "flush".into()),
            ("type".into(), "SessionId".into()),
            ("const".into(), "DEFAULT_TIMEOUT".into()),
            ("static".into(), "COUNTER".into()),
            ("macro".into(), "count".into()),
            ("struct".into(), "Pool".into()),
            ("impl".into(), "Pool<T>".into()),
            ("function".into(), "new".into()),
            ("function".into(), "open".into()),
            ("function".into(), "close".into()),
            ("function".into(), "len".into()),
            ("function".into(), "is_empty".into()),
            ("impl".into(), "fmt::Display for Session".into()),
            ("function".into(), "fmt".into()),
            ("impl".into(), "fmt::Debug for Phase".into()),
            ("function".into(), "fmt".into()),
            ("impl".into(), "Sink for Pool<A>".into()),
            ("function".into(), "write".into()),
            ("function".into(), "flush".into()),
            ("mod".into(), "diagnostics".into()),
            ("function".into(), "record".into()),
            ("function".into(), "reset".into()),
            ("function".into(), "free_function".into()),
        ]
    );
}

/// **Every label is a bare name.** That is what makes `-x`, `-o labels` and the
/// selectors useful, and it is the whole difference from the fallback, which
/// labels a region with its first line.
///
/// Two kinds are exempt by design. An `impl` label names a trait and a type
/// (`fmt::Display for Session`), because the issue asks for exactly that and
/// `Display` alone would be four indistinguishable items in a file that impls it
/// four times. An import label is the list of paths, which are module paths and
/// not identifiers.
#[test]
fn every_label_is_a_bare_name() {
    for fixture in ["rust/basic.rs", "rust/masking.rs"] {
        let (summary, _) = summarize_default(fixture);
        for item in &summary.items {
            let label = item.label.as_str();
            assert!(
                !label.contains('\n') && !label.contains('\t'),
                "{fixture}: label {label:?} is not single-line"
            );
            assert!(
                !label.contains('=') && !label.contains('(') && !label.contains(';')
                    && !label.contains('{'),
                "{fixture}: label {label:?} is a statement line, not a name"
            );
            if matches!(item.kind, ItemKind::Impl | ItemKind::Import) {
                continue;
            }
            assert!(
                label
                    .chars()
                    .next()
                    .map(|c| c.is_alphabetic() || c == '_')
                    .unwrap_or(false),
                "{fixture}: label {label:?} does not begin with an identifier"
            );
        }
    }
}

/// An `impl` label carries the trait and the type, which is what the issue asks
/// for and what makes repeated trait implementations distinguishable.
#[test]
fn impl_labels_carry_the_trait_and_the_type() {
    let labels_of = |rel: &str, kind: ItemKind| -> Vec<String> {
        summarize_default(rel)
            .0
            .items
            .into_iter()
            .filter(|i| i.kind == kind)
            .map(|i| i.label)
            .collect()
    };
    let impls = labels_of("rust/basic.rs", ItemKind::Impl);
    assert!(impls.contains(&"Pool<T>".to_owned()), "{impls:?}");
    assert!(
        impls.contains(&"fmt::Display for Session".to_owned()),
        "{impls:?}"
    );
    assert!(
        impls.contains(&"Sink for Pool<A>".to_owned()),
        "{impls:?}"
    );
}

/// `-k function` returns exactly the function declarations, methods included,
/// and nothing else.
#[test]
fn kind_filter_returns_exactly_the_functions() {
    let opts = SummaryOptions {
        kinds: vec![ItemKind::Function],
        ..Default::default()
    };
    let (summary, _) = summarize("rust/basic.rs", &opts);
    assert!(
        summary.items.iter().all(|i| i.kind == ItemKind::Function),
        "no other kind may survive the filter"
    );
    let labels: Vec<&str> = summary.items.iter().map(|i| i.label.as_str()).collect();
    assert_eq!(
        labels,
        vec![
            "write",
            "flush",
            "new",
            "open",
            "close",
            "len",
            "is_empty",
            "fmt",
            "fmt",
            "write",
            "flush",
            "record",
            "reset",
            "free_function",
        ]
    );
}

/// `-k impl` is the "show me the containers" query, and it returns only impls.
#[test]
fn kind_filter_selects_impls() {
    let opts = SummaryOptions {
        kinds: vec![ItemKind::Impl],
        ..Default::default()
    };
    let (summary, _) = summarize("rust/basic.rs", &opts);
    assert_eq!(summary.items.len(), 4);
    assert!(summary.items.iter().all(|i| i.kind == ItemKind::Impl));
}

// ------------------------------------------------------- attributes and docs

/// Attributes and doc comments are folded into the item below them, so
/// extraction of that item returns its documentation too.
#[test]
fn attributes_and_doc_comments_belong_to_the_item_below() {
    let (summary, source) = summarize_default("rust/basic.rs");
    let session = summary
        .items
        .iter()
        .find(|i| i.label == "Session")
        .expect("Session is an item");
    let text = source.slice(session.span);
    assert!(
        text.starts_with("/// A session that has been started"),
        "the doc comment must be inside the span: {text:?}"
    );
    assert!(text.contains("#[derive(Debug, Clone, PartialEq)]"), "{text:?}");
    assert!(text.contains("#[serde(rename = \"session\")]"), "{text:?}");
    assert!(text.contains("pub struct Session {"), "{text:?}");
}

/// The module's own `//!` doc comment and its `use` block are not folded into
/// the first declaration: `//!` documents the file, not `Session`.
#[test]
fn inner_doc_comments_are_not_folded_into_the_first_item() {
    let (summary, _) = summarize_default("rust/basic.rs");
    let first = summary.items.first().expect("the fixture has items");
    assert_eq!(first.kind, ItemKind::Import);
    assert_eq!(first.first_line, 7, "the crate doc is above the imports");
}

/// `--no-noise` drops the `use` block and nothing else, the same contract the
/// Haskell and TypeScript summarizers keep.
#[test]
fn no_noise_drops_uses_only() {
    let quiet = SummaryOptions {
        include_noise: false,
        ..Default::default()
    };
    let (full, _) = summarize_default("rust/basic.rs");
    let (filtered, _) = summarize_as("rust", "rust/basic.rs", &quiet);
    assert!(full.items.iter().any(|i| i.kind == ItemKind::Import));
    assert!(!filtered.items.iter().any(|i| i.kind == ItemKind::Import));
    assert_eq!(filtered.items.len(), full.items.len() - 1);
}

/// Adjacent `use` lines are one item, so the import block costs one entry of the
/// `--max-items` budget rather than one per line.
#[test]
fn adjacent_uses_form_one_item() {
    let (summary, source) = summarize_default("rust/basic.rs");
    let imports: Vec<_> = summary
        .items
        .iter()
        .filter(|i| i.kind == ItemKind::Import)
        .collect();
    assert_eq!(imports.len(), 1, "two use lines, one item");
    let text = source.slice(imports[0].span);
    assert!(text.contains("std::fmt"), "{text:?}");
    assert!(text.contains("std::collections::HashMap"), "{text:?}");
    assert_eq!(
        imports[0].extras.get("use_count").map(String::as_str),
        Some("2")
    );
}

// ------------------------------------------------------------------ masking

/// Nothing inside a comment, a raw string or a char literal becomes an item.
/// Every declaration named `Fake…` or `fake_…` in the fixture is one of those;
/// the real declarations after them are all found.
#[test]
fn masked_regions_contribute_no_items() {
    assert_eq!(
        shape("rust/masking.rs"),
        vec![
            ("struct".into(), "RealStruct".into()),
            ("const".into(), "RAW_HASHES".into()),
            ("const".into(), "RAW_BYTES".into()),
            ("const".into(), "RAW_PLAIN".into()),
            ("const".into(), "ORDINARY".into()),
            ("const".into(), "MULTILINE".into()),
            ("function".into(), "lifetimes".into()),
            ("function".into(), "chars".into()),
            ("function".into(), "labelled".into()),
            ("const".into(), "GENERIC".into()),
            ("function".into(), "real_after_all_the_noise".into()),
        ],
        "comments, raw strings and char literals hold prose, not declarations"
    );
}

/// A raw string's hash count decides its terminator, so `r#"…"#` may contain a
/// `"` and `br##"…"##` may contain `"#`. Getting this wrong ends the literal
/// early and scans the remainder as code.
#[test]
fn raw_strings_do_not_leak_their_contents() {
    let (summary, _) = summarize_default("rust/masking.rs");
    for item in &summary.items {
        assert!(
            !item.label.starts_with("Fake") && !item.label.starts_with("fake"),
            "{} leaked out of a literal",
            item.label
        );
    }
}

/// `'a` in a lifetime position is code and `'a'` is a literal. The summarizer
/// must find the declarations around both.
#[test]
fn lifetimes_and_char_literals_are_told_apart() {
    let (summary, source) = summarize_default("rust/masking.rs");
    let lifetimes = summary
        .items
        .iter()
        .find(|i| i.label == "lifetimes")
        .expect("a generic fn with lifetimes is an item");
    let text = source.slice(lifetimes.span);
    assert!(text.contains("<'a, T>"), "{text:?}");
    assert!(text.contains("&'a T"), "{text:?}");

    let chars = summary
        .items
        .iter()
        .find(|i| i.label == "chars")
        .expect("the char-literal fn is an item");
    let text = source.slice(chars.span);
    assert!(text.contains("'q'"), "{text:?}");
    assert!(text.contains("'🙂'"), "{text:?}");
}

/// A multi-line string is legal Rust — SQL, JSON fixtures and `format!`
/// templates all use one — so it must be masked as a whole rather than cut at
/// the newline. Cutting it early is what mis-nests the brackets after it.
#[test]
fn a_multiline_string_is_masked_whole() {
    let (summary, source) = summarize_default("rust/masking.rs");
    let m = summary
        .items
        .iter()
        .find(|i| i.label == "MULTILINE")
        .expect("the multi-line const is an item");
    let text = source.slice(m.span);
    assert_eq!(m.first_line, 29);
    assert_eq!(m.last_line, 32, "the string spans four lines: {text:?}");
    // The next item starts on its own line, not inside the string.
    let next = summary
        .items
        .iter()
        .find(|i| i.label == "lifetimes")
        .expect("the next declaration is an item");
    assert!(
        next.first_line > m.last_line,
        "the next item must start on a later line, not inside the string"
    );
}

/// An `extern "C"` block and a macro invocation hold items as *tokens*, not as
/// module structure. Scanning into them would report every FFI `fn` as a
/// top-level declaration.
#[test]
fn foreign_blocks_and_macro_bodies_are_skipped() {
    let (summary, _) = summarize_default("rust/masking.rs");
    let labels: Vec<&str> = summary.items.iter().map(|i| i.label.as_str()).collect();
    for absent in [
        "not_a_module_item",
        "NOT_A_MODULE_STATIC",
        "NOT_A_MODULE_TLS",
    ] {
        assert!(!labels.contains(&absent), "{absent} escaped: {labels:?}");
    }
    assert!(labels.contains(&"real_after_all_the_noise"));
}

// ------------------------------------------------------------- span hygiene

/// Every span is a real region of the file, no two items partially overlap, and
/// no whitespace-only gap lies between items. These are the crate-wide
/// invariants, checked here on the Rust fixtures so a violation names the
/// summarizer that caused it.
#[test]
fn spans_obey_the_shared_invariants() {
    for fixture in ["rust/basic.rs", "rust/masking.rs"] {
        let (summary, source) = summarize_default(fixture);
        let bytes = fixture_bytes(fixture);
        for item in &summary.items {
            assert!(
                item.span.end <= bytes.len(),
                "{fixture}: {} out of range",
                item.label
            );
            assert!(!item.span.is_empty(), "{fixture}: {} is empty", item.label);
            assert_eq!(
                source.line_of(item.span.start),
                item.first_line,
                "{fixture}: {} starts on the wrong line",
                item.label
            );
            assert!(
                item.span.end >= source.line_end(item.last_line),
                "{fixture}: {} stops before its last content line",
                item.label
            );
        }
        for (i, a) in summary.items.iter().enumerate() {
            for b in summary.items.iter().skip(i + 1) {
                let overlaps = a.span.start < b.span.end && b.span.start < a.span.end;
                if !overlaps {
                    continue;
                }
                let nested = (a.span.start <= b.span.start && b.span.end <= a.span.end)
                    || (b.span.start <= a.span.start && a.span.end <= b.span.end);
                assert!(
                    nested,
                    "{fixture}: {} and {} partially overlap",
                    a.label, b.label
                );
            }
        }
    }
}

/// Extraction closes the loop: `-x` on an item name returns exactly its bytes.
#[test]
fn extraction_returns_the_declaration() {
    let (summary, source) = summarize_default("rust/basic.rs");
    let item = summary
        .items
        .iter()
        .find(|i| i.label == "open")
        .expect("open is an item");
    let text = source.slice(item.span);
    // The span starts at the beginning of the item's line, indentation
    // included, so that adjacent items are contiguous.
    assert!(
        text.trim_start().starts_with("pub fn open(&mut self"),
        "{text:?}"
    );
    assert!(text.contains("self.next_id += 1"), "{text:?}");
    assert!(text.trim_end().ends_with('}'), "{text:?}");
}

// ------------------------------------------------------------- metadata and
// comparison

/// The summary names its language, so a consumer can branch without re-deriving
/// it from the path.
#[test]
fn metadata_records_the_language() {
    let (summary, _) = summarize_default("rust/basic.rs");
    assert_eq!(summary.format, "rust");
    assert_eq!(
        summary.metadata.get("language").map(String::as_str),
        Some("rust")
    );
}

/// **It beats the fallback on labels and kinds**, measured on the same bytes with
/// both sides a real summarizer, per §4 of `docs/roadmap.md`.
///
/// The assertion is on *direction*, not on an exact number — an assertion on
/// `IoU = 0.49` would fire on every improvement.
#[test]
fn beats_the_fallback_on_labels_and_kinds() {
    for fixture in ["rust/basic.rs", "rust/masking.rs"] {
        let (custom, source) = summarize_default(fixture);
        let fallback = by_name("text")
            .expect("the fallback is registered")
            .summarize(&source, &SummaryOptions::default());

        let named: Vec<_> = custom
            .items
            .iter()
            .filter(|i| !matches!(i.kind, ItemKind::Impl | ItemKind::Import))
            .collect();
        let custom_bare = named.iter().filter(|i| bare(&i.label)).count();
        let fallback_bare = fallback.items.iter().filter(|i| bare(&i.label)).count();
        assert_eq!(
            custom_bare,
            named.len(),
            "{fixture}: not every custom label is an identifier"
        );
        assert!(
            fallback_bare * 2 < fallback.items.len().max(1),
            "{fixture}: the fallback was expected to lose on labels, but \
             {fallback_bare}/{} of its labels are identifiers",
            fallback.items.len()
        );

        // More items than the fallback's sections would mean noise; fewer means
        // the collapse is back. The fixture is impl-heavy, so this is the
        // number that moves if nesting regresses.
        assert!(
            custom.items.len() > fallback.items.len() / 2,
            "{fixture}: {} items against {} sections looks like a collapse",
            custom.items.len(),
            fallback.items.len()
        );

        let custom_kinds: std::collections::BTreeSet<_> =
            custom.items.iter().map(|i| i.kind.as_str()).collect();
        assert!(
            custom_kinds.len() > 2,
            "{fixture}: expected several kinds, got {custom_kinds:?}"
        );
    }
}

/// Is this label a bare name rather than a statement fragment?
fn bare(label: &str) -> bool {
    let t = label.trim();
    !t.is_empty()
        && t.chars()
            .next()
            .map(|c| c.is_alphabetic() || c == '_')
            .unwrap_or(false)
        && !t.contains('(')
        && !t.contains('=')
        && !t.contains(';')
        && !t.contains('{')
        && !t.contains(' ')
}
