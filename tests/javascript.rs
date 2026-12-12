//! TypeScript / JavaScript summarizer.
//!
//! Four groups, in the order the issue states its acceptance criteria:
//!
//! 1. **Every label is a bare identifier**, not a statement line. This is the
//!    whole difference from the `text` fallback and the reason the summarizer
//!    exists.
//! 2. **`-k function` returns exactly the function declarations**, nothing else.
//! 3. **Declaration merging reports both spans**, not one merged region.
//! 4. **It beats the fallback on label quality and kind attribution**, measured
//!    the way §4 of `docs/roadmap.md` says to measure it.
//!
//! The masking rules themselves are unit-tested in `src/scan.rs`, next to the
//! code they describe; these tests are about what the summarizer reports.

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

/// **Acceptance 1 — every label is a bare identifier.**
///
/// The issue's framing: "The fallback's weakness is labels like
/// `const ws = new URL(wsUrl);`." So the assertion is that no label contains a
/// statement's punctuation — no `=`, `(`, `;`, `{` — which is what makes a
/// label a *name* rather than a quotation of the line it came from.
///
/// The one exception is a re-export, whose useful label is the module specifier
/// (`./transport-errors.js`) or the list of exported names. A path is not an
/// identifier and should not be made into one: `-x ./transport-errors.js` is
/// what a reader types, and it identifies the region exactly.
#[test]
fn every_label_is_a_bare_identifier() {
    for fixture in ["javascript/session.ts", "javascript/merging.ts", "javascript/masking.ts"] {
        let (summary, _) = summarize_default(fixture);
        for item in &summary.items {
            let label = item.label.as_str();
            assert!(
                !label.contains('=') && !label.contains('(') && !label.contains(';')
                    && !label.contains('{'),
                "{fixture}: label {label:?} is a statement line, not a name"
            );
            // No label may carry a newline: `-o labels` and `-o offsets` are
            // line-oriented, so one would split a record in two.
            assert!(!label.contains('\n'), "{fixture}: multi-line label {label:?}");
            if item.kind == ItemKind::Export {
                continue;
            }
            assert!(
                label
                    .chars()
                    .next()
                    .map(|c| c.is_alphabetic() || c == '_' || c == '$' || c == '#' || c == '<')
                    .unwrap_or(false),
                "{fixture}: label {label:?} does not begin with an identifier"
            );
        }
    }
}

/// The full outline of `session.ts`: one item per declaration, in file order,
/// with the class's methods nested one level in.
#[test]
fn session_fixture_reports_every_declaration_shape() {
    assert_eq!(
        shape("javascript/session.ts"),
        vec![
            ("import".into(), "node:http, node:path, ./side-effects.js".into()),
            ("interface".into(), "SessionConfig".into()),
            ("interface".into(), "ActiveSession".into()),
            ("type".into(), "Result".into()),
            ("enum".into(), "Phase".into()),
            ("const".into(), "DEFAULT_TIMEOUT".into()),
            ("const".into(), "sessionCount".into()),
            ("function".into(), "openSession".into()),
            ("function".into(), "closeSession".into()),
            ("class".into(), "SessionPool".into()),
            ("method".into(), "constructor".into()),
            ("method".into(), "acquire".into()),
            ("method".into(), "release".into()),
            ("method".into(), "get size".into()),
            ("method".into(), "create".into()),
            ("method".into(), "#internal".into()),
            ("namespace".into(), "Diagnostics".into()),
            ("const".into(), "enabled".into()),
            ("function".into(), "record".into()),
            ("declare".into(), "global".into()),
            ("export".into(), "./transport-errors.js".into()),
            ("export".into(), "createServer, Phase as SessionPhase".into()),
            ("function".into(), "attach".into()),
        ]
    );
}

/// **Acceptance 2 — `-k function` returns exactly the function declarations.**
///
/// Not "at least the functions": the point is that nothing else comes with them.
/// The fixture deliberately contains a method named `handle` and an arrow
/// function bound to a `const`, both of which are function-*shaped* and neither
/// of which is a function declaration.
#[test]
fn kind_filter_returns_exactly_the_functions() {
    let opts = SummaryOptions {
        kinds: vec![ItemKind::Function],
        ..Default::default()
    };
    let (summary, _) = summarize("javascript/session.ts", &opts);
    assert_eq!(
        summary
            .items
            .iter()
            .map(|i| i.label.as_str())
            .collect::<Vec<_>>(),
        vec!["openSession", "closeSession", "record", "attach"],
        "`-k function` must yield exactly the function declarations"
    );
    assert!(
        summary.items.iter().all(|i| i.kind == ItemKind::Function),
        "no other kind may survive the filter"
    );
}

/// The same filter on the component fixture, where the functions live among JSX
/// and an arrow function held in a `const`.
#[test]
fn kind_filter_separates_functions_from_arrow_consts() {
    let opts = SummaryOptions {
        kinds: vec![ItemKind::Function],
        ..Default::default()
    };
    let (summary, _) = summarize("javascript/component.tsx", &opts);
    assert_eq!(
        summary
            .items
            .iter()
            .map(|i| i.label.as_str())
            .collect::<Vec<_>>(),
        vec!["Panel", "afterTheMarkup"],
        "`Wrapper` is a `const` arrow, not a function declaration"
    );
}

/// **Acceptance 3 — declaration merging reports both spans, not one.**
///
/// `interface Options` is declared three times and `namespace Registry` twice,
/// which TypeScript merges into one of each. A summarizer that deduplicated by
/// name, or that merged the spans, would answer "there is an interface called
/// Options" and hide where its parts are — losing exactly the information
/// merging conveys.
#[test]
fn merged_declarations_report_every_span() {
    let (summary, _) = summarize_default("javascript/merging.ts");
    let options: Vec<_> = summary
        .items
        .iter()
        .filter(|i| i.kind == ItemKind::Interface && i.label == "Options")
        .collect();
    assert_eq!(options.len(), 3, "three declarations, so three items");
    // Distinct, non-overlapping spans, in file order.
    let starts: Vec<usize> = options.iter().map(|i| i.span.start).collect();
    assert!(starts.windows(2).all(|w| w[0] < w[1]), "{starts:?}");
    for pair in options.windows(2) {
        assert!(
            pair[0].span.end <= pair[1].span.start,
            "merged declarations must not share a span"
        );
    }
    assert_eq!(
        options.iter().map(|i| i.first_line).collect::<Vec<_>>(),
        vec![9, 13, 17],
        "each merged declaration keeps its own line"
    );

    let registry: Vec<_> = summary
        .items
        .iter()
        .filter(|i| i.kind == ItemKind::Namespace && i.label == "Registry")
        .collect();
    assert_eq!(registry.len(), 2, "a merged namespace is two items too");
}

/// An overload set is the third form of merging: three `parse` signatures, three
/// items, each with its own span.
#[test]
fn overloads_are_separate_items() {
    let (summary, _) = summarize_default("javascript/merging.ts");
    let parses: Vec<_> = summary
        .items
        .iter()
        .filter(|i| i.kind == ItemKind::Function && i.label == "parse")
        .collect();
    assert_eq!(parses.len(), 3, "an overload set is not one item");
}

/// **Acceptance 4 — it beats the fallback on labels and kinds.**
///
/// The comparison is on the same bytes, both sides a real summarizer, per §4:
/// "the harness must not compare fallback output to a hand-written regex".
///
/// The assertion is on *direction*, not on exact numbers — an assertion on
/// `IoU = 0.71` would fire on every improvement, which §4 also warns about.
#[test]
fn beats_the_fallback_on_labels_and_kinds() {
    for fixture in [
        "javascript/session.ts",
        "javascript/merging.ts",
        "javascript/masking.ts",
        "javascript/component.tsx",
    ] {
        let (custom, source) = summarize_default(fixture);
        let fallback = by_name("text")
            .expect("the fallback is registered")
            .summarize(&source, &SummaryOptions::default());

        // Labels: the whole point. Every custom label is an identifier; almost
        // no fallback label is, because it labels a region with its first line.
        // Re-exports are excluded from the identifier count because their label
        // is a module specifier on purpose; see `every_label_is_a_bare_identifier`.
        let named: Vec<_> = custom
            .items
            .iter()
            .filter(|i| i.kind != ItemKind::Export)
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

        // Kinds: the fallback has one kind, so it cannot answer `-k function` at
        // all. That is a capability difference rather than a quality one, and it
        // is the reason the summarizer exists.
        let custom_kinds: std::collections::BTreeSet<_> =
            custom.items.iter().map(|i| i.kind.as_str()).collect();
        let fallback_kinds: std::collections::BTreeSet<_> =
            fallback.items.iter().map(|i| i.kind.as_str()).collect();
        assert!(
            custom_kinds.len() > 1,
            "{fixture}: expected several kinds, got {custom_kinds:?}"
        );
        assert_eq!(
            fallback_kinds,
            ["section"].into_iter().collect::<std::collections::BTreeSet<_>>(),
            "{fixture}: the fallback should have exactly one kind"
        );
    }
}

/// Is this label a bare identifier rather than a statement fragment?
fn bare(label: &str) -> bool {
    let t = label.trim();
    !t.is_empty()
        && t.chars()
            .next()
            .map(|c| c.is_alphabetic() || c == '_' || c == '$' || c == '#')
            .unwrap_or(false)
        && !t.contains('(')
        && !t.contains('=')
        && !t.contains(';')
        && !t.contains('{')
}

/// The `text` fallback on a TypeScript file produces statement labels and misses
/// declarations outright — pinned here so the comparison above has a concrete,
/// readable referent.
#[test]
fn the_fallback_labels_statement_lines() {
    let (fallback, _) = summarize_as("text", "javascript/session.ts", &SummaryOptions::default());
    let labels: Vec<&str> = fallback.items.iter().map(|i| i.label.as_str()).collect();
    assert!(
        labels.iter().any(|l| l.starts_with("export interface")),
        "the fallback labels a region with its first line: {labels:?}"
    );
    assert!(
        !labels.contains(&"openSession"),
        "and it cannot name a declaration that does not begin a paragraph: {labels:?}"
    );
}

// ---------------------------------------------------------- wrapper functions

/// A CommonJS module's whole body is one closure, and a summarizer that treats
/// the statement as opaque reports nothing for the file.
///
/// This is not a corner case: it is how the majority of pre-ESM `.js` is
/// written, and on `~/code` it was the largest source of zero-item files — a
/// 622-line deck-stage module and an 87-line coverage helper both summarised to
/// nothing before this rule existed.
#[test]
fn an_immediately_invoked_wrapper_is_transparent() {
    assert_eq!(
        shape("javascript/wrapper.js"),
        vec![
            ("const".into(), "DESIGN_WIDTH".into()),
            ("function".into(), "scaleTo".into()),
            ("class".into(), "Stage".into()),
            ("method".into(), "mount".into()),
            ("method".into(), "unmount".into()),
        ],
        "an IIFE's body is the module body"
    );
}

/// A `var`-bound wrapper is both a binding and the module's body, so both are
/// reported: the binding as one item, its contents nested one level in.
#[test]
fn a_named_wrapper_reports_both_the_binding_and_its_body() {
    let (summary, _) = summarize_default("javascript/wrapper-named.js");
    let outer = summary
        .items
        .iter()
        .find(|i| i.label == "jumpTo")
        .expect("the binding is an item");
    assert_eq!(outer.kind, ItemKind::Variable);
    let inner: Vec<(&str, u16)> = summary
        .items
        .iter()
        .filter(|i| i.span.start > outer.span.start && i.span.end <= outer.span.end)
        .map(|i| (i.label.as_str(), i.depth))
        .collect();
    assert_eq!(
        inner,
        vec![("missing", 1), ("toggle", 1), ("makeCurrent", 1)],
        "the wrapper's body is scanned one level in"
    );
}

/// A wrapper is only descended into when it is *invoked*. A module binding
/// holding an arrow function is not a wrapper, so a React component stays one
/// item instead of becoming one item per line of its body.
#[test]
fn an_uninvoked_arrow_function_is_not_descended_into() {
    let dir = std::env::temp_dir().join(format!("agr-js-wrap-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("component.tsx");
    std::fs::write(
        &file,
        "const App = () => {\n  const state = 1;\n  function helper() {}\n  return null;\n};\n",
    )
    .unwrap();

    let source = agent_reader::Source::from_path(&file).unwrap();
    let summary = by_name("javascript")
        .unwrap()
        .summarize(&source, &Default::default());
    assert_eq!(
        summary.items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(),
        vec!["App"],
        "a component is one item; its body is not the module's structure"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- masking

/// Nothing inside a comment, a string, a template literal or a regex becomes an
/// item. Each of the seven `const`s in the fixture is real; the fake
/// declarations quoted in each of them are not.
#[test]
fn masked_regions_contribute_no_items() {
    assert_eq!(
        shape("javascript/masking.ts"),
        vec![
            ("const".into(), "lineComment".into()),
            ("const".into(), "blockComment".into()),
            ("const".into(), "banner".into()),
            ("const".into(), "nested".into()),
            ("const".into(), "matcher".into()),
            ("const".into(), "ratio".into()),
            ("const".into(), "quotey".into()),
            ("function".into(), "realAfterTheNoise".into()),
        ],
        "comments, strings, templates and regexes hold prose, not declarations"
    );
}

/// Every top-level item in the JSX fixture is found, and nothing inside the
/// markup is. The children contain an apostrophe, a `//`, a `&lt;`, an
/// `{items.map(...)}` and a nested `<li>`, all of which a naive masker reads as
/// code.
#[test]
fn jsx_children_contribute_no_items() {
    assert_eq!(
        shape("javascript/component.tsx"),
        vec![
            ("import".into(), "react".into()),
            ("interface".into(), "Props".into()),
            ("function".into(), "Panel".into()),
            ("const".into(), "Wrapper".into()),
            ("function".into(), "afterTheMarkup".into()),
        ],
        "the markup is data; only what surrounds it is structure"
    );
}

/// A `.ts` file is scanned without JSX rules even when it contains something
/// shaped like a tag, and a `.tsx` file is scanned with them. The extension is
/// the only signal a caller gave, so it is the one that decides.
#[test]
fn the_extension_decides_whether_jsx_rules_apply() {
    let dir = std::env::temp_dir().join(format!("agr-js-jsx-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let body = "export const el = a < b ? x : y;\nexport function after() {}\n";

    let ts = dir.join("plain.ts");
    let tsx = dir.join("plain.tsx");
    std::fs::write(&ts, body).unwrap();
    std::fs::write(&tsx, body).unwrap();

    for path in [&ts, &tsx] {
        let source = agent_reader::Source::from_path(path).unwrap();
        let summary = by_name("javascript")
            .unwrap()
            .summarize(&source, &Default::default());
        assert_eq!(
            summary
                .items
                .iter()
                .map(|i| i.label.as_str())
                .collect::<Vec<_>>(),
            vec!["el", "after"],
            "{}: a comparison is not an element",
            path.display()
        );
        assert_eq!(
            summary.metadata.get("jsx").map(String::as_str),
            Some(if path.extension().unwrap() == "tsx" { "true" } else { "false" })
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// --------------------------------------------------------------- metadata

/// The summary says which dialect it decided on, so a caller can tell a `.ts`
/// run from a `.tsx` one without re-deriving it from the path.
#[test]
fn metadata_records_the_dialect() {
    for (fixture, expected) in [
        ("javascript/session.ts", "typescript"),
        ("javascript/component.tsx", "tsx"),
    ] {
        let (summary, _) = summarize_default(fixture);
        assert_eq!(
            summary.metadata.get("language").map(String::as_str),
            Some(expected),
            "{fixture}"
        );
        assert_eq!(summary.format, "javascript");
    }
}

/// `--no-noise` drops the import block and nothing else, which is the same
/// contract the Haskell summarizer keeps.
#[test]
fn no_noise_drops_imports_only() {
    let quiet = SummaryOptions {
        include_noise: false,
        ..Default::default()
    };
    let (full, _) = summarize_default("javascript/session.ts");
    let (filtered, _) = summarize_as("javascript", "javascript/session.ts", &quiet);

    assert!(
        full.items.iter().any(|i| i.kind == ItemKind::Import),
        "the fixture must have an import for this test to mean anything"
    );
    assert!(
        !filtered.items.iter().any(|i| i.kind == ItemKind::Import),
        "--no-noise must drop the import block"
    );
    assert_eq!(
        filtered.items.len(),
        full.items.len() - 1,
        "--no-noise must drop exactly the import block"
    );
}

/// The import block is one item, not one per `import` line, so it costs a reader
/// one entry rather than a third of the item budget.
#[test]
fn adjacent_imports_form_one_item() {
    let (summary, source) = summarize_default("javascript/session.ts");
    let imports: Vec<_> = summary
        .items
        .iter()
        .filter(|i| i.kind == ItemKind::Import)
        .collect();
    assert_eq!(imports.len(), 1, "three import lines, one item");
    let text = source.slice(imports[0].span);
    assert!(text.contains("node:http"), "{text:?}");
    assert!(text.contains("node:path"), "{text:?}");
    assert!(text.contains("side-effects"), "{text:?}");
    assert_eq!(
        imports[0].extras.get("import_count").map(String::as_str),
        Some("3")
    );
}

// ------------------------------------------------------- selection round-trip

/// Extraction closes the loop: `-x` on an item name returns exactly its bytes.
#[test]
fn extraction_returns_the_declaration() {
    let (summary, source) = summarize_default("javascript/session.ts");
    let item = summary
        .items
        .iter()
        .find(|i| i.label == "openSession")
        .expect("openSession must be an item");
    let text = source.slice(item.span);
    assert!(
        text.starts_with("export async function openSession"),
        "{text:?}"
    );
    assert!(text.contains("sessionCount += 1"), "{text:?}");
    assert!(text.trim_end().ends_with('}'), "{text:?}");
}

/// Every item's span is a real region of the file, and no two items overlap
/// partially. These are the crate-wide invariants, checked here on the
/// TypeScript fixtures so a violation names the summarizer that caused it.
#[test]
fn spans_obey_the_shared_invariants() {
    for fixture in all_fixtures() {
        if !fixture.starts_with("javascript/") {
            continue;
        }
        let (summary, source) = summarize_default(&fixture);
        let bytes = fixture_bytes(&fixture);
        for item in &summary.items {
            assert!(item.span.end <= bytes.len(), "{fixture}: {} out of range", item.label);
            assert!(!item.span.is_empty(), "{fixture}: {} has an empty span", item.label);
            assert_eq!(
                source.line_of(item.span.start),
                item.first_line,
                "{fixture}: {} span starts on the wrong line",
                item.label
            );
            assert!(
                item.span.end >= source.line_end(item.last_line),
                "{fixture}: {} span stops before its last content line",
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

/// Nesting is what makes a class useful: its methods are items one level in, so
/// a reader can see the shape of the class without reading its body.
#[test]
fn methods_nest_inside_their_class() {
    let (summary, _) = summarize_default("javascript/session.ts");
    let class = summary
        .items
        .iter()
        .find(|i| i.kind == ItemKind::Class)
        .expect("the fixture has a class");
    let methods: Vec<_> = summary
        .items
        .iter()
        .filter(|i| i.kind == ItemKind::Method)
        .collect();
    assert!(!methods.is_empty());
    for method in methods {
        assert_eq!(method.depth, class.depth + 1, "{} must be one level in", method.label);
        assert!(
            class.span.start <= method.span.start && method.span.end <= class.span.end,
            "{} must lie inside its class",
            method.label
        );
    }
}

/// A `declare` block and a `namespace` body are scanned, so an interface inside
/// an ambient module is still navigable — but at a deeper `depth`, so the reader
/// can tell it is not top-level.
#[test]
fn namespace_bodies_are_scanned_at_greater_depth() {
    let (summary, _) = summarize_default("javascript/session.ts");
    let ns = summary
        .items
        .iter()
        .find(|i| i.kind == ItemKind::Namespace)
        .expect("the fixture has a namespace");
    let inner: Vec<_> = summary
        .items
        .iter()
        .filter(|i| i.span.start > ns.span.start && i.span.end <= ns.span.end)
        .collect();
    assert!(
        inner.iter().any(|i| i.label == "record" && i.kind == ItemKind::Function),
        "a namespace body is a module: {:?}",
        inner.iter().map(|i| i.label.as_str()).collect::<Vec<_>>()
    );
    for item in inner {
        assert!(item.depth > ns.depth, "{} must nest below the namespace", item.label);
    }
}
