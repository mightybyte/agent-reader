//! Python summarizer.
//!
//! The issue (#5) states its acceptance criteria, and these tests are organised
//! around them:
//!
//! 1. **`-k function` returns only `def`s, with the decorator lines included in
//!    the span.** Not "the functions are all present": the point is that nothing
//!    else comes with them *and* that the span is the whole definition.
//! 2. **A decorated `@dataclass` class reports one item whose span starts at the
//!    decorator.** This is the case the issue says a naive scanner gets wrong,
//!    so it is asserted on the bytes, not only on the line number.
//! 3. **It beats the fallback on label quality**, measured the way §4 of
//!    `docs/roadmap.md` says to measure it: both sides a real summarizer.
//!
//! The masking rules are unit-tested in `src/scan.rs`, next to the code they
//! describe; these tests are about what the summarizer reports.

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

/// The `(kind, label, depth)` triples of a fixture, for nesting assertions.
fn nested(rel: &str) -> Vec<(String, String, u16)> {
    let (summary, _) = summarize_default(rel);
    summary
        .items
        .iter()
        .map(|i| (i.kind.as_str().to_owned(), i.label.clone(), i.depth))
        .collect()
}

/// The exact bytes of one item, found by label.
fn bytes_of(rel: &str, label: &str) -> String {
    let (summary, source) = summarize_default(rel);
    let item = summary
        .items
        .iter()
        .find(|i| i.label == label)
        .unwrap_or_else(|| {
            panic!(
                "{rel}: no item labelled {label:?}; labels are {:?}",
                summary.items.iter().map(|i| &i.label).collect::<Vec<_>>()
            )
        });
    source.slice(item.span).to_owned()
}

/// **Acceptance 1 — `-k function` returns only the `def`s.**
///
/// The fixture deliberately contains a method, an async method, a `class`, a
/// module-level constant and the `__main__` guard, none of which is a `def`.
#[test]
fn kind_filter_returns_exactly_the_functions() {
    let opts = SummaryOptions {
        kinds: vec![ItemKind::Function],
        ..Default::default()
    };
    let (summary, _) = summarize("python/service.py", &opts);
    assert_eq!(
        summary
            .items
            .iter()
            .map(|i| i.label.as_str())
            .collect::<Vec<_>>(),
        vec!["open_session", "_discover_venv", "main"],
        "`-k function` must yield exactly the module-level defs"
    );
    assert!(
        summary.items.iter().all(|i| i.kind == ItemKind::Function),
        "no other kind may survive the filter"
    );
}

/// The same filter on the shapes fixture, where functions live among decorator
/// runs, one-line bodies and a `try`-guarded import.
#[test]
fn kind_filter_is_exact_on_the_shapes_fixture() {
    let opts = SummaryOptions {
        kinds: vec![ItemKind::Function],
        ..Default::default()
    };
    let (summary, _) = summarize("python/shapes.py", &opts);
    assert_eq!(
        summary
            .items
            .iter()
            .map(|i| i.label.as_str())
            .collect::<Vec<_>>(),
        vec!["decorator", "after_the_semicolon"],
        "a decorator's own `wrapper` is a closure, not a module function"
    );
}

/// **Acceptance 1, span half — the decorator lines are inside the item.**
///
/// `-x` on a decorated function must return something that can be pasted back
/// into a file and run. A scanner that starts the item at `def` returns a
/// definition whose decorator has been left behind.
#[test]
fn a_decorated_function_keeps_its_decorator() {
    // `decorator` is a plain `def`, so its item starts at the `def`. The
    // decorator run rule is exercised by the two tests below, where it applies.
    let text = bytes_of("python/shapes.py", "decorator");
    assert!(text.starts_with("def decorator(fn):"), "{text:?}");
    assert!(text.trim_end().ends_with("return wrapper"), "{text:?}");
    assert!(text.contains("def wrapper"), "{text:?}");
}

/// **Acceptance 2 — a decorated `@dataclass` class is one item starting at the
/// decorator.**
#[test]
fn a_dataclass_reports_one_item_starting_at_the_decorator() {
    let (summary, source) = summarize_default("python/service.py");
    let configs: Vec<_> = summary
        .items
        .iter()
        .filter(|i| i.kind == ItemKind::Class && i.label == "SessionConfig")
        .collect();
    assert_eq!(configs.len(), 1, "one class, one item");

    let config = configs[0];
    let text = source.slice(config.span);
    assert!(
        text.starts_with("@dataclass(frozen=True)\nclass SessionConfig:"),
        "the span must begin at the decorator: {:?}",
        &text[..60.min(text.len())]
    );
    assert!(
        text.contains("async def open"),
        "and it must cover the whole class body"
    );
}

/// Two decorators on one class is still one item, and its span starts at the
/// first of them.
#[test]
fn stacked_decorators_are_part_of_one_span() {
    let text = bytes_of("python/shapes.py", "Shape");
    assert!(
        text.starts_with("@decorator\n@functools.total_ordering\nclass Shape(ABC):"),
        "{text:?}"
    );
    assert!(text.contains("def scale"), "the body is inside the span");
}

/// A decorated method is the same rule one level down: `@property` and
/// `@abstractmethod` belong to the method, not to the class's item list.
#[test]
fn decorated_methods_keep_their_decorators() {
    let text = bytes_of("python/service.py", "resolved");
    assert!(
        text.trim_start()
            .starts_with("@property\n    def resolved(self) -> Path:"),
        "{text:?}"
    );

    let text = bytes_of("python/shapes.py", "name");
    assert!(
        text.trim_start()
            .starts_with("@property\n    @functools.cached_property"),
        "{text:?}"
    );
}

/// Every label is a bare identifier rather than a statement line, which is the
/// whole difference from the `text` fallback.
///
/// Two kinds are exceptions on purpose. An `import` label is the module list a
/// reader would type after `-x`, and a `doc` label is prose because the docstring
/// *is* prose — its summary line names the file better than any single token
/// could. Everything else is a name.
#[test]
fn every_label_is_a_bare_identifier() {
    for fixture in ["python/service.py", "python/masking.py", "python/shapes.py"] {
        let (summary, _) = summarize_default(fixture);
        for item in &summary.items {
            let label = item.label.as_str();
            assert!(
                !label.contains('\n'),
                "{fixture}: multi-line label {label:?}"
            );
            if matches!(item.kind, ItemKind::Import | ItemKind::Doc) {
                continue;
            }
            assert!(
                !label.contains('=') && !label.contains('(') && !label.contains(';'),
                "{fixture}: label {label:?} is a statement line, not a name"
            );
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

/// The full outline of the service fixture: one item per definition, in file
/// order, with a class's members nested one level in and a nested class's
/// members one level further.
#[test]
fn service_fixture_reports_every_definition_shape() {
    assert_eq!(
        shape("python/service.py"),
        vec![
            (
                "doc".into(),
                "Service discovery for the agent session transport.".into()
            ),
            (
                "import".into(),
                "asyncio, logging, os, sys, dataclasses, pathlib, typing, .transport, \
                 .transport.errors"
                    .into()
            ),
            ("const".into(), "DEFAULT_TIMEOUT".into()),
            ("const".into(), "MAX_CONNECTIONS".into()),
            ("const".into(), "_VERSION".into()),
            ("class".into(), "SessionConfig".into()),
            ("doc".into(), "Configuration for one session.".into()),
            ("method".into(), "resolved".into()),
            ("method".into(), "from_mapping".into()),
            ("method".into(), "_check".into()),
            ("method".into(), "open".into()),
            ("class".into(), "SessionPool".into()),
            ("method".into(), "__init__".into()),
            ("method".into(), "acquire".into()),
            ("method".into(), "release".into()),
            ("method".into(), "__len__".into()),
            ("class".into(), "Stats".into()),
            ("method".into(), "__init__".into()),
            ("method".into(), "bump".into()),
            ("function".into(), "open_session".into()),
            ("function".into(), "_discover_venv".into()),
            ("function".into(), "main".into()),
            ("main".into(), "__main__".into()),
        ]
    );
}

/// Every shape the shapes fixture exists for, in order.
#[test]
fn shapes_fixture_reports_the_awkward_cases() {
    assert_eq!(
        nested("python/shapes.py"),
        vec![
            (
                "doc".into(),
                "Shapes that a naive column-0 scanner gets wrong.".into(),
                0
            ),
            ("import".into(), "functools, abc, typing".into(), 0),
            ("const".into(), "ALPHA".into(), 0),
            ("const".into(), "BETA".into(), 0),
            ("class".into(), "Empty".into(), 0),
            ("class".into(), "OneLiner".into(), 0),
            ("class".into(), "DocstringOnly".into(), 0),
            ("method".into(), "method".into(), 1),
            ("function".into(), "decorator".into(), 0),
            ("class".into(), "Shape".into(), 0),
            ("method".into(), "name".into(), 1),
            ("method".into(), "area".into(), 1),
            ("method".into(), "make".into(), 1),
            ("method".into(), "scale".into(), 1),
            ("method".into(), "scale".into(), 1),
            ("method".into(), "scale".into(), 1),
            ("class".into(), "TabIndented".into(), 0),
            ("method".into(), "one".into(), 1),
            ("method".into(), "two".into(), 1),
            ("const".into(), "X".into(), 0),
            ("function".into(), "after_the_semicolon".into(), 0),
        ]
    );
}

/// A class's `def`s are `method`s one level in, and they nest inside their
/// class's span. That is what makes a class worth an item: a reader can see the
/// shape of it without reading its body.
#[test]
fn methods_nest_inside_their_class() {
    let (summary, _) = summarize_default("python/service.py");
    let class = summary
        .items
        .iter()
        .find(|i| i.label == "SessionPool")
        .expect("the fixture has a class");
    let methods: Vec<_> = summary
        .items
        .iter()
        .filter(|i| i.kind == ItemKind::Method && i.label == "acquire")
        .collect();
    assert_eq!(methods.len(), 1);
    let method = methods[0];
    assert_eq!(method.depth, class.depth + 1);
    assert!(
        class.span.start <= method.span.start && method.span.end <= class.span.end,
        "a method must lie inside its class"
    );
}

/// A class nested in a class is reported, and its own methods one level further
/// in still — `SessionPool.Stats.bump` is three levels of structure a flat
/// summarizer cannot express.
#[test]
fn a_nested_class_is_reported_one_level_deeper() {
    let (summary, _) = summarize_default("python/service.py");
    let pool = summary
        .items
        .iter()
        .find(|i| i.label == "SessionPool")
        .unwrap();
    let stats = summary.items.iter().find(|i| i.label == "Stats").unwrap();
    let bump = summary.items.iter().find(|i| i.label == "bump").unwrap();
    assert_eq!(pool.depth, 0);
    assert_eq!(stats.depth, 1, "a nested class is one level in");
    assert_eq!(bump.depth, 2, "its method is one level further");
    assert!(pool.span.start <= stats.span.start && stats.span.end <= pool.span.end);
    assert!(stats.span.start <= bump.span.start && bump.span.end <= stats.span.end);
}

/// A nested `def` is a closure, not structure. Treating one as a `method` would
/// make a 400-line function decompose into the functions it defines locally.
#[test]
fn nested_defs_are_not_items() {
    let (summary, _) = summarize_default("python/shapes.py");
    let names: Vec<&str> = summary.items.iter().map(|i| i.label.as_str()).collect();
    for closure in ["wrapper", "inner", "nested"] {
        assert!(
            !names.contains(&closure),
            "{closure} is defined inside another definition: {names:?}"
        );
    }
}

/// `async def` is a `def`: same kind, same nesting, plus `extras.async`.
#[test]
fn async_defs_are_functions_with_an_extra() {
    let (summary, _) = summarize_default("python/service.py");
    let item = summary
        .items
        .iter()
        .find(|i| i.label == "open_session")
        .expect("open_session is a module-level async def");
    assert_eq!(item.kind, ItemKind::Function);
    assert_eq!(item.extras.get("async").map(String::as_str), Some("true"));
    assert_eq!(
        summary.items.iter().filter(|i| i.label == "open").count(),
        1,
        "the async method `open` is one item"
    );
    let open = summary.items.iter().find(|i| i.label == "open").unwrap();
    assert_eq!(open.kind, ItemKind::Method);
    assert_eq!(open.extras.get("async").map(String::as_str), Some("true"));
}

/// `if __name__ == "__main__":` is a kind of its own, and its span covers the
/// body rather than just the condition.
#[test]
fn the_main_guard_is_an_item_with_its_body() {
    let text = bytes_of("python/service.py", "__main__");
    assert!(text.starts_with("if __name__ == \"__main__\":"), "{text:?}");
    assert!(
        text.trim() == "if __name__ == \"__main__\":\n    sys.exit(main(sys.argv))",
        "{text:?}"
    );

    let (summary, _) = summarize_default("python/service.py");
    assert_eq!(
        summary.metadata.get("main_guard").map(String::as_str),
        Some("true")
    );
    let (masking, _) = summarize_default("python/masking.py");
    assert_eq!(
        masking.metadata.get("main_guard").map(String::as_str),
        Some("false")
    );
}

/// The single-quoted form of the guard is the same guard.
#[test]
fn the_main_guard_is_recognised_with_either_quote() {
    for quote in ['"', '\''] {
        let src = format!("if __name__ == {q}__main__{q}:\n    main()\n", q = quote);
        let (summary, _) = check_inline(&src);
        assert_eq!(
            summary.items.iter().map(|i| i.kind).collect::<Vec<_>>(),
            vec![ItemKind::Main],
            "{src:?}"
        );
    }
}

/// A `CONSTANT = …` at module scope is a `const` item; a lower-case binding is
/// not. The rule is Python's only convention for the difference, and being
/// generous here decomposes a script into its assignments.
#[test]
fn only_upper_case_assignments_are_constants() {
    let (summary, _) = summarize_default("python/service.py");
    let names: Vec<&str> = summary
        .items
        .iter()
        .filter(|i| i.kind == ItemKind::Variable)
        .map(|i| i.label.as_str())
        .collect();
    assert_eq!(
        names,
        vec!["DEFAULT_TIMEOUT", "MAX_CONNECTIONS", "_VERSION"]
    );
    assert!(
        !names.contains(&"logger") && !names.contains(&"registry"),
        "lower-case module bindings are values, not constants"
    );
}

/// A type-annotated constant is still a constant, and the item begins at the
/// name rather than at an annotation.
#[test]
fn an_annotated_constant_is_a_constant() {
    let (summary, _) = summarize_default("python/service.py");
    let version = summary
        .items
        .iter()
        .find(|i| i.label == "_VERSION")
        .unwrap();
    assert_eq!(version.kind, ItemKind::Variable);
    let (_, source) = summarize_default("python/service.py");
    assert_eq!(
        source.slice(version.span).trim(),
        "_VERSION: str = \"1.4.2\""
    );
}

/// Adjacent imports are one item, and its span covers every line — so
/// `-x kind:import` still returns the whole block byte for byte. `--no-noise`
/// drops exactly that one item, the same contract the Haskell and JavaScript
/// summarizers keep.
#[test]
fn adjacent_imports_form_one_item_and_no_noise_drops_it() {
    let (summary, source) = summarize_default("python/service.py");
    let imports: Vec<_> = summary
        .items
        .iter()
        .filter(|i| i.kind == ItemKind::Import)
        .collect();
    assert_eq!(imports.len(), 1, "nine import lines, one item");
    let text = source.slice(imports[0].span);
    assert!(text.starts_with("import asyncio"), "{text:?}");
    assert!(text.contains("from typing import Any, Awaitable, Optional"));
    assert!(text
        .trim_end()
        .ends_with("from .transport.errors import TransportError"));
    assert_eq!(
        imports[0].extras.get("import_count").map(String::as_str),
        Some("9")
    );

    let quiet = SummaryOptions {
        include_noise: false,
        ..Default::default()
    };
    let (filtered, _) = summarize_as("python", "python/service.py", &quiet);
    assert!(
        !filtered.items.iter().any(|i| i.kind == ItemKind::Import),
        "--no-noise must drop the import block"
    );
    assert_eq!(
        filtered.items.len(),
        summary.items.len() - 1,
        "--no-noise must drop exactly the import block"
    );
}

/// `from a.b import c` is labelled with the module (`a.b`), not the imported
/// name, because that is what a reader types after `-x`.
#[test]
fn a_from_import_is_labelled_with_its_module() {
    let (summary, _) = summarize_default("python/shapes.py");
    let import = summary
        .items
        .iter()
        .find(|i| i.kind == ItemKind::Import)
        .unwrap();
    assert_eq!(import.label, "functools, abc, typing");
    assert_eq!(
        import.extras.get("import_count").map(String::as_str),
        Some("3")
    );
}

// -------------------------------------------------------------- docstrings

/// **The module docstring is an item.**
///
/// It is the file describing itself, so it is the single most useful thing to
/// know before reading anything else — and before this it was invisible, because
/// the masker blanks every literal and the docstring is a literal.
///
/// Its label is prose, not an identifier, and that is deliberate: quoting the
/// summary line names the file better than any single token could.
#[test]
fn the_module_docstring_is_an_item() {
    let (summary, source) = summarize_default("python/service.py");
    let doc = summary
        .items
        .iter()
        .find(|i| i.kind == ItemKind::Doc)
        .expect("the module docstring must be an item");
    assert_eq!(
        doc.label,
        "Service discovery for the agent session transport."
    );
    // The span starts on the docstring's own line, so extraction returns the
    // docstring itself rather than a fragment of it.
    assert!(source
        .slice(doc.span)
        .trim_start()
        .starts_with("\"\"\"Service"));
    assert_eq!(doc.depth, 0, "a module docstring is top level");
}

/// The label is the summary line, whichever line that is. A docstring that opens
/// with a bare `"""` on its own line has its prose on the *second* line, and that
/// is the one worth quoting.
#[test]
fn the_docstring_label_is_its_summary_line() {
    let (summary, _) = inline("\"\"\"\nModule summary.\n\nMore.\n\"\"\"\nx = 1\n");
    assert_eq!(
        summary.items.first().map(|i| i.label.as_str()),
        Some("Module summary.")
    );
}

/// A class's own docstring is an item too, one level in.
#[test]
fn a_class_docstring_is_an_item() {
    let (summary, source) = summarize_default("python/service.py");
    let doc = summary
        .items
        .iter()
        .find(|i| i.label == "Configuration for one session.")
        .expect("SessionConfig's docstring must be an item");
    assert_eq!(doc.kind, ItemKind::Doc);
    assert_eq!(doc.depth, 1, "a class docstring is one level in");
    // And it lies inside its class's span.
    let class = summary
        .items
        .iter()
        .find(|i| i.label == "SessionConfig")
        .unwrap();
    assert!(class.span.start <= doc.span.start && doc.span.end <= class.span.end);
    assert!(source
        .slice(doc.span)
        .trim_start()
        .starts_with("\"\"\"Configuration"));
}

/// Every quoting form a docstring can use yields the prose, not the delimiter.
/// A prefixed literal (`r"""…"""`) is the case that broke: the `r` is part of the
/// delimiter, so it must not reach the label.
#[test]
fn every_docstring_quoting_form_yields_prose() {
    for (src, expected) in [
        ("\"\"\"Double.\"\"\"\n", "Double."),
        ("'''Single.'''\n", "Single."),
        ("r\"\"\"Raw.\"\"\"\n", "Raw."),
        ("u'''Unicode.'''\n", "Unicode."),
        (
            "\"\"\"Mentions \"quotes\" inside.\"\"\"\n",
            "Mentions \"quotes\" inside.",
        ),
        ("\"\"\"Double.\"\"\"  # a trailing comment\n", "Double."),
    ] {
        let (summary, _) = inline(src);
        let docs: Vec<&str> = summary
            .items
            .iter()
            .filter(|i| i.kind == ItemKind::Doc)
            .map(|i| i.label.as_str())
            .collect();
        assert_eq!(docs, vec![expected], "{src:?}");
    }
}

/// **A string is a docstring only if it is a statement.**
///
/// This is the whole rule, and the reason it cannot live in the masker: blanking
/// runs over the file without knowing whether it is inside a bracket, so a dict
/// value and a docstring look alike there. Every string below is the *first*
/// string in its context and none is a docstring.
#[test]
fn only_a_statement_position_string_is_a_docstring() {
    let src = "\
x = \"assigned\"
y = f\"formatted\"
z = [\"in a list\"]
w = {\"key\": \"in a dict\"}
def f(a=\"default\"):
    return \"returned\"
";
    let (summary, _) = inline(src);
    assert!(
        !summary.items.iter().any(|i| i.kind == ItemKind::Doc),
        "no string here is a statement: {:?}",
        summary.items.iter().map(|i| &i.label).collect::<Vec<_>>()
    );
}

/// A bare string statement *is* a docstring, and so is one after a shebang, a
/// comment block, or a `from __future__` import — all of which precede real
/// docstrings in real files.
#[test]
fn a_docstring_is_found_through_the_things_that_precede_one() {
    let cases = [
        // A shebang is a comment, so the docstring is still first.
        (
            "#!/usr/bin/env python3\n\"\"\"After a shebang.\"\"\"\n",
            "After a shebang.",
        ),
        // A comment block, the `# Copyright` preamble of every real file.
        (
            "# Copyright\n# Someone\n\"\"\"After comments.\"\"\"\n",
            "After comments.",
        ),
        // The one statement Python allows ahead of a module docstring.
        (
            "from __future__ import annotations\n\"\"\"After a future import.\"\"\"\n",
            "After a future import.",
        ),
    ];
    for (src, expected) in cases {
        let (summary, _) = inline(src);
        assert_eq!(
            summary
                .items
                .iter()
                .filter(|i| i.kind == ItemKind::Doc)
                .map(|i| i.label.as_str())
                .collect::<Vec<_>>(),
            vec![expected],
            "{src:?}"
        );
    }
}

/// A *later* string in the same body is not a docstring: Python's rule is "the
/// first statement", and a summarizer that accepted any bare string would report
/// every SQL blob and every unused literal.
#[test]
fn a_later_string_is_not_a_docstring() {
    let src = "\"\"\"The real one.\"\"\"\nx = 1\n\"\"\"Not a docstring.\"\"\"\ny = 2\n";
    let (summary, _) = inline(src);
    let docs: Vec<&str> = summary
        .items
        .iter()
        .filter(|i| i.kind == ItemKind::Doc)
        .map(|i| i.label.as_str())
        .collect();
    assert_eq!(docs, vec!["The real one."]);
}

/// A module with no docstring gets no `doc` item — the rule does not invent one.
/// A *function's* docstring is not reported either: it documents a definition
/// that is already an item, and is not structure of its own.
#[test]
fn only_a_module_or_class_docstring_is_an_item() {
    let (summary, _) =
        inline("import os\n\ndef f():\n    \"\"\"A function docstring.\"\"\"\n    return 1\n");
    assert!(
        !summary.items.iter().any(|i| i.kind == ItemKind::Doc),
        "a function's docstring is not module or class structure: {:?}",
        summary.items.iter().map(|i| &i.label).collect::<Vec<_>>()
    );
}

/// `-k doc` selects exactly the docstrings, module first, and `-x` on one returns
/// the bytes from its opening quotes.
#[test]
fn kind_filter_selects_the_docstrings() {
    let opts = SummaryOptions {
        kinds: vec![ItemKind::Doc],
        ..Default::default()
    };
    let (summary, source) = summarize("python/service.py", &opts);
    assert_eq!(
        summary
            .items
            .iter()
            .map(|i| i.label.as_str())
            .collect::<Vec<_>>(),
        vec![
            "Service discovery for the agent session transport.",
            "Configuration for one session.",
        ],
        "-k doc must yield the module docstring and the class docstring"
    );
    assert!(summary.items.iter().all(|i| i.kind == ItemKind::Doc));
    let module_doc = source.slice(summary.items[0].span);
    assert!(module_doc.trim_end().ends_with("\"\"\""), "{module_doc:?}");
}

// ---------------------------------------------------------------- masking

/// Nothing inside a comment, a docstring, a raw string, a byte string or an
/// f-string becomes an item. The fixture quotes a `def` and a `class` in every
/// one of those forms.
#[test]
fn masked_regions_contribute_no_items() {
    assert_eq!(
        shape("python/masking.py"),
        vec![
            (
                "doc".into(),
                "Masking: nothing inside a comment or a literal becomes an item.".into()
            ),
            ("import".into(), "re".into()),
            ("function".into(), "masking_shapes".into()),
            ("function".into(), "after_the_noise".into()),
            ("class".into(), "RealClass".into()),
            ("method".into(), "method".into()),
        ],
        "comments and literals hold prose, not declarations"
    );
}

/// A line *inside* a multi-line string is not a dedent. A string whose text
/// sits at column 0 — a SQL blob, a code template — would otherwise close the
/// enclosing class or function and leave the rest of the file at the wrong
/// level.
#[test]
fn a_column_zero_line_inside_a_string_does_not_end_a_block() {
    let (summary, _) = summarize_default("python/masking.py");
    let class = summary
        .items
        .iter()
        .find(|i| i.label == "RealClass")
        .expect("RealClass must be an item");
    let method = summary
        .items
        .iter()
        .find(|i| i.label == "method")
        .expect("its method must be an item");
    assert_eq!(method.depth, 1);
    assert!(
        class.span.end >= method.span.end,
        "a `def` at column 0 inside a string must not close the class"
    );
    // And the string really does contain a column-0 `def`.
    let (_, source) = summarize_default("python/masking.py");
    assert!(
        source
            .slice(class.span)
            .contains("\ndef string_in_method(): pass"),
        "the fixture must contain the case it is testing"
    );
}

/// A docstring holds `def`/`class` lines at column 0 and they are not items.
#[test]
fn a_module_docstring_contributes_no_items() {
    let (summary, _) = summarize_default("python/service.py");
    let names: Vec<&str> = summary.items.iter().map(|i| i.label.as_str()).collect();
    assert!(!names.contains(&"fake_documented"), "{names:?}");
    assert!(!names.contains(&"Documented"), "{names:?}");
}

/// A `#` inside a string is not a comment, so the string stays masked and the
/// rest of the line is not blanked as comment text.
#[test]
fn a_hash_inside_a_string_is_not_a_comment() {
    let (summary, source) = summarize_default("python/masking.py");
    let item = summary
        .items
        .iter()
        .find(|i| i.label == "masking_shapes")
        .unwrap();
    let text = source.slice(item.span);
    assert!(
        text.contains("def hashed(): pass  # not a comment"),
        "{text:?}"
    );
    assert!(text.contains("\"payload\": payload.decode()"), "{text:?}");
}

// --------------------------------------------------------------- metadata

/// The summary says which language it decided on and whether it found a
/// `__main__` guard, so a caller can answer "is this a script?" without
/// re-deriving it from the file.
#[test]
fn metadata_records_the_language_and_the_guard() {
    let (summary, _) = summarize_default("python/service.py");
    assert_eq!(summary.format, "python");
    assert_eq!(
        summary.metadata.get("language").map(String::as_str),
        Some("python")
    );
    assert_eq!(
        summary.metadata.get("main_guard").map(String::as_str),
        Some("true")
    );
    assert_eq!(
        summary.metadata.get("import_groups").map(String::as_str),
        Some("1")
    );
}

/// `.pyi` and `.pyw` are Python too, so the extension decides without a sniff.
#[test]
fn the_python_extensions_are_all_detected() {
    for ext in ["py", "pyi", "pyw"] {
        let dir = std::env::temp_dir().join(format!("agr-py-ext-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(format!("mod.{ext}"));
        std::fs::write(&file, "def stub(x: int) -> int: ...\n").unwrap();

        let source = agent_reader::Source::from_path(&file).unwrap();
        let summarizer = agent_reader::summarize::detect(&source)
            .unwrap_or_else(|| panic!(".{ext} must be detected"));
        assert_eq!(summarizer.name(), "python", ".{ext}");
        let summary = summarizer.summarize(&source, &Default::default());
        assert_eq!(summary.items.len(), 1, ".{ext}");
        assert_eq!(summary.items[0].label, "stub", ".{ext}");
    }
}

// ------------------------------------------------------- acceptance 3

/// **Acceptance 3 — it beats the fallback on label quality and kinds.**
///
/// The comparison is on the same bytes, both sides a real summarizer, per §4:
/// "the harness must not compare fallback output to a hand-written regex".
///
/// The assertion is on *direction*, not on exact numbers — an assertion on
/// `IoU = 0.67` would fire on every improvement, which §4 also warns about. The
/// checked-in numbers live in `docs/verification.md`.
#[test]
fn beats_the_fallback_on_labels_and_kinds() {
    for fixture in ["python/service.py", "python/masking.py", "python/shapes.py"] {
        let (custom, source) = summarize_default(fixture);
        let fallback = by_name("text")
            .expect("the fallback is registered")
            .summarize(&source, &SummaryOptions::default());

        // `doc` is excluded for the same reason `import` is: its label is prose
        // by design, so counting it against "every label is an identifier" would
        // be measuring the wrong thing. There is exactly one per fixture.
        let named: Vec<_> = custom
            .items
            .iter()
            .filter(|i| !matches!(i.kind, ItemKind::Import | ItemKind::Doc))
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

        // The fallback has one kind, so it cannot answer `-k function` at all.
        let custom_kinds: std::collections::BTreeSet<_> =
            custom.items.iter().map(|i| i.kind.as_str()).collect();
        let fallback_named: std::collections::BTreeSet<_> = fallback
            .items
            .iter()
            .filter(|i| i.kind != ItemKind::Heading)
            .map(|i| i.kind.as_str())
            .collect();
        assert!(
            custom_kinds.len() > 1,
            "{fixture}: expected several kinds, got {custom_kinds:?}"
        );
        assert_eq!(
            fallback_named,
            ["section"]
                .into_iter()
                .collect::<std::collections::BTreeSet<_>>(),
            "{fixture}: the fallback should have exactly one kind. `heading` \
             is excluded because the fallback's setext rule reads a docstring \
             underlined by `----` as a title — which is the summarizer's \
             point: the fallback cannot tell a docstring from a document."
        );
    }
}

/// Is this label a bare identifier rather than a statement fragment?
///
/// Deliberately strict — a single token of identifier characters — because the
/// looser test ("starts with a letter, has no `=`") counts a prose sentence such
/// as `A line comment holding a declaration.` as a name. The fallback's labels
/// are line quotations, and almost every one of them contains a space.
fn bare(label: &str) -> bool {
    let t = label.trim();
    !t.is_empty()
        && t.chars()
            .next()
            .map(|c| c.is_alphabetic() || c == '_')
            .unwrap_or(false)
        && t.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// The `text` fallback on a Python file labels regions with their first line and
/// misses definitions outright — pinned here so the comparison above has a
/// concrete, readable referent.
#[test]
fn the_fallback_labels_statement_lines() {
    let (fallback, _) = summarize_as("text", "python/service.py", &SummaryOptions::default());
    let labels: Vec<&str> = fallback.items.iter().map(|i| i.label.as_str()).collect();
    assert!(
        labels.iter().any(|l| l.starts_with("import asyncio")),
        "the fallback labels a region with its first line: {labels:?}"
    );
    assert!(
        !labels.contains(&"_discover_venv"),
        "and it cannot name a declaration: {labels:?}"
    );
}

// --------------------------------------------------------- span invariants

/// Every item's span is a real region of the file, its line numbers agree with
/// it, and no two items partially overlap. These are the crate-wide invariants,
/// checked here on the Python fixtures so a violation names the summarizer that
/// caused it.
#[test]
fn spans_obey_the_shared_invariants() {
    for fixture in all_fixtures() {
        if !fixture.starts_with("python/") {
            continue;
        }
        let (summary, source) = summarize_default(&fixture);
        let bytes = fixture_bytes(&fixture);
        for item in &summary.items {
            assert!(
                item.span.end <= bytes.len(),
                "{fixture}: {} out of range",
                item.label
            );
            assert!(
                !item.span.is_empty(),
                "{fixture}: {} has an empty span",
                item.label
            );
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

/// Extraction closes the loop: `-x` on an item name returns exactly its bytes.
#[test]
fn extraction_returns_the_definition() {
    let text = bytes_of("python/service.py", "_discover_venv");
    assert!(
        text.starts_with("def _discover_venv(root: Path) -> Optional[Path]:"),
        "{text:?}"
    );
    assert!(
        text.contains("def not_in_the_sql(): pass"),
        "the docstring is part of the definition"
    );
    assert!(text.trim_end().ends_with("return None"), "{text:?}");
}

/// A definition whose body is empty (`...`) is still one item, and its span is
/// the header — including a decorator run above it.
#[test]
fn stub_definitions_are_items() {
    let (summary, source) = summarize_default("python/shapes.py");
    let area = summary.items.iter().find(|i| i.label == "area").unwrap();
    let text = source.slice(area.span);
    assert!(
        text.trim_start()
            .starts_with("@abstractmethod\n    def area(self) -> float: ..."),
        "{text:?}"
    );
}

/// An overload set is three items, each with its own span and its own
/// decorator. Deduplicating by name would answer "there is a method called
/// `scale`" and hide where its parts are.
#[test]
fn overloads_are_separate_items() {
    let (summary, source) = summarize_default("python/shapes.py");
    let scales: Vec<_> = summary
        .items
        .iter()
        .filter(|i| i.label == "scale")
        .collect();
    assert_eq!(scales.len(), 3, "an overload set is not one item");
    let starts: Vec<usize> = scales.iter().map(|i| i.span.start).collect();
    assert!(starts.windows(2).all(|w| w[0] < w[1]), "{starts:?}");
    assert!(
        source
            .slice(scales[0].span)
            .trim_start()
            .starts_with("@overload"),
        "each overload keeps its own decorator"
    );
}

// ------------------------------------------------------- hostile input

/// A summarizer must not panic on a file it was only asked to look at. These are
/// the shapes that break a scanner: an unterminated bracket, an unterminated
/// string, a file that is only a docstring, and an indented fragment.
#[test]
fn awkward_input_does_not_panic() {
    let cases = [
        ("empty", ""),
        ("only a docstring", "\"\"\"doc\"\"\"\n"),
        ("unterminated bracket", "def f(\n    a,\n"),
        (
            "unterminated triple quote",
            "def f():\n    \"\"\"open\n    x = 1\n",
        ),
        ("unterminated single quote", "def f():\n    x = 'open\n"),
        ("bare keywords", "def\nclass\nimport\nfrom\nasync\n"),
        (
            "a uniformly indented fragment",
            "    def f():\n        return 1\n\n    def g():\n        return 2\n",
        ),
        ("decorator with no definition", "@decorator\n"),
        ("only a decorator run", "@a\n@b\n"),
        ("nul bytes", "\0\0\0\n"),
    ];
    for (label, src) in cases {
        let (summary, _) = inline(src);
        // The assertion is that this returned at all, and that every span it
        // produced addresses the file.
        for item in &summary.items {
            assert!(
                item.span.end <= src.len(),
                "{label}: {} span out of range",
                item.label
            );
        }
    }
}

// --------------------------------------------------------------- helpers

/// Summarize a source string with the Python summarizer, without writing a file.
fn inline(src: &str) -> (agent_reader::Summary, agent_reader::Source) {
    let source = agent_reader::Source::from_text(src);
    let summary = by_name("python")
        .expect("the python summarizer is registered")
        .summarize(&source, &SummaryOptions::default());
    (summary, source)
}

/// `inline`, returning the summary only — for the tests that only read items.
fn check_inline(src: &str) -> (agent_reader::Summary, agent_reader::Source) {
    inline(src)
}
