//! Nix summarizer.
//!
//! Four groups, in the order the issue states its acceptance criteria:
//!
//! 1. **On a `flake.nix` the items are the top-level attributes** —
//!    `description`, `inputs.*`, `outputs`, `packages`, `devShells` — not
//!    blank-line fragments of their bodies.
//! 2. **`-k attr outputs` extracts the full `outputs` value**, nested `let`
//!    included.
//! 3. **The shapes the issue lists are reported as it says**: dotted paths
//!    flattened, `let` bindings as children of the attribute that owns them,
//!    an argument set folded into the following item, `inherit` grouped, and
//!    `import ./x.nix` as an include.
//! 4. **Masking survives `''…''`**, where `''${` is an escaped `${` and `'''`
//!    is an escaped `'` — the shape that makes a naive scanner read shell text
//!    as Nix code.
//!
//! The masking rules themselves are unit-tested in `src/scan.rs` and
//! `src/lang/nix.rs`, next to the code they describe; these tests are about what
//! the summarizer reports.

mod common;

use agent_reader::item::ItemKind;
use agent_reader::summarize::{by_name, SummaryOptions};
use common::*;

/// The `(kind, label)` pairs of a fixture, in file order.
#[allow(dead_code)]
fn shape(rel: &str) -> Vec<(String, String)> {
    let (summary, _) = summarize_default(rel);
    summary
        .items
        .iter()
        .map(|i| (i.kind.as_str().to_owned(), i.label.clone()))
        .collect()
}

/// **Acceptance 1 — the items are the top-level attributes.**
///
/// The issue is explicit about what the alternative looks like: blank-line
/// fragments of the attributes' bodies. So the assertion is not just "these
/// names appear" but "every depth-0 item is one of them", which is what rules
/// out a body line (`pname = "agr";`, `buildInputs = [`) becoming an item at the
/// top level.
#[test]
fn a_flake_reports_its_top_level_attributes() {
    let (summary, _) = summarize_default("nix/flake.nix");
    let top: Vec<&str> = summary
        .items
        .iter()
        .filter(|i| i.depth == 0 && i.kind == ItemKind::Attr)
        .map(|i| i.label.as_str())
        .collect();
    assert_eq!(
        top,
        vec!["description", "nixConfig", "inputs", "outputs"],
        "the depth-0 items must be the file's own attributes, nothing else"
    );

    // The names the issue calls out, which in a real flake are one level in
    // (inside `outputs`) or one level down (inside `inputs`).
    let labels: Vec<&str> = summary.items.iter().map(|i| i.label.as_str()).collect();
    for expected in [
        "description",
        "inputs.nixpkgs.url",
        "outputs",
        "packages.default",
        "devShells.default",
    ] {
        assert!(
            labels.contains(&expected),
            "{expected:?} is missing from {labels:?}"
        );
    }
}

/// **Every name the issue lists is an item.**
///
/// The issue names both shapes: `inputs.*` (the leaves of a nested set) and
/// `packages`, `devShells` (attributes of the result set). A nested set
/// therefore reports its container *and* its flattened members — one item per
/// name the issue asks for, at the cost of one extra item per nested set. The
/// alternative, flattening without the container, drops `inputs` itself; the
/// alternative in the other direction stops at the container and drops
/// `inputs.nixpkgs.url`. Both are cheaper in item count and both fail the
/// acceptance criterion, so the density cost is stated rather than optimised
/// away.
#[test]
fn every_name_the_issue_lists_is_an_item() {
    let (summary, _) = summarize_default("nix/flake.nix");
    let labels: Vec<&str> = summary.items.iter().map(|i| i.label.as_str()).collect();
    for expected in [
        "description",
        "inputs",
        "inputs.nixpkgs.url",
        "inputs.flake-utils.url",
        "outputs",
        "packages.default",
        "devShells.default",
    ] {
        assert!(labels.contains(&expected), "{expected:?} missing from {labels:?}");
    }
}

/// The bodies are *not* itemized, which is the failure the issue describes.
///
/// A `text` summary of the same file splits it on blank lines inside the values,
/// so `runHook preInstall` and `cargo` appear as regions. Neither is a
/// declaration of anything.
#[test]
fn the_bodies_do_not_become_items() {
    let (summary, _) = summarize_default("nix/flake.nix");
    for body_line in ["cargo", "rustc", "RUST_BACKTRACE", "src = ./.", "pname"] {
        assert!(
            !summary
                .items
                .iter()
                .any(|i| i.depth == 0 && i.label == body_line && i.kind == ItemKind::Attr),
            "{body_line:?} is a line of a value, not a declaration"
        );
    }

    // The fallback fails differently but just as completely on this file: with
    // no column-0 declaration to key on, it reports the whole expression as one
    // region labelled with its first line. That is the "sharpest structural
    // mismatch in the corpus" the issue describes, and it is the reason the
    // summarizer exists rather than a tuning fix.
    let (fallback, source) = summarize_as("text", "nix/flake.nix", &SummaryOptions::default());
    assert!(
        fallback.items.len() < summary.items.len() / 4,
        "the fallback was expected to under-segment: {:?}",
        fallback.items.iter().map(|i| &i.label).collect::<Vec<_>>()
    );
    assert!(
        !fallback.items.iter().any(|i| i.label.contains("outputs")),
        "the fallback cannot name an attribute at all"
    );
    // And its single region really is the whole file, so "under-segments" is
    // the correct description rather than "found different regions".
    assert!(
        fallback
            .items
            .iter()
            .any(|i| i.span.end >= source.text().trim_end().len()),
        "the fallback's one region should run to the end of the file"
    );
}

/// **Acceptance 2 — `-k attr -x outputs` extracts the whole value.**
///
/// Including the nested `let`: the extraction must reach past the bindings to
/// the attrset they produce, which is where `packages` and `devShells` live.
#[test]
fn extracting_outputs_returns_the_whole_value() {
    let opts = SummaryOptions {
        kinds: vec![ItemKind::Attr],
        ..Default::default()
    };
    let (summary, source) = summarize("nix/flake.nix", &opts);
    let item = summary
        .items
        .iter()
        .find(|i| i.label == "outputs")
        .expect("`outputs` is an attribute");
    let text = source.slice(item.span);

    assert!(text.starts_with("  outputs = { self,"), "{text:?}");
    for expected in [
        "flake-utils.lib.eachDefaultSystem",
        "let",
        "craneLib",
        "in",
        "packages.default = agr;",
        "devShells.default",
        "RUST_BACKTRACE",
        "checks = {",
    ] {
        assert!(text.contains(expected), "{expected:?} missing from {text:?}");
    }
    // The attribute after it must not be swallowed.
    assert!(!text.contains("packages.default = agr;\n        packages.agr = agr;\n\n        devShells.default = pkgs.mkShell {\n          buildInputs = with pkgs; [\n            cargo\n            rustc\n            rust-analyzer\n          ];\n          RUST_BACKTRACE = \"1\";\n        };\n\n        checks = {\n          unit = agr;\n        };\n      });\n  };\n  inputs"), "{text:?}");
}

/// The selector resolves through the same code path the CLI uses, and
/// `-k attr` narrows to attributes without hiding the one asked for.
#[test]
fn the_outputs_selector_resolves_to_one_item() {
    use agent_reader::select;

    let (summary, _) = summarize_default("nix/flake.nix");
    let sels = select::parse_list("outputs", |s| {
        ItemKind::ALL.iter().copied().find(|k| k.as_str() == s)
    })
    .expect("selector parses");
    let hits = select::resolve(&sels, &summary);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].1.label, "outputs");
    assert_eq!(hits[0].1.kind, ItemKind::Attr);
}

/// **The dominant real-world shape: an argument set, then an expression.**
///
/// `{ args }: stdenv.mkDerivation { … }` is what most `.nix` files in a real
/// corpus are, and the body is not a literal attrset — it is a call that
/// produces one. Measured on 43,257 real files: without this the summarizer
/// reported a signature and nothing else for **77.3%** of them, which is a
/// refusal rather than a summary. With it, 3.8%.
#[test]
fn an_expression_body_is_summarized() {
    let (summary, source) = summarize_default("nix/package.nix");
    let labels: Vec<&str> = summary.items.iter().map(|i| i.label.as_str()).collect();
    for expected in ["pname", "version", "src", "meta"] {
        assert!(labels.contains(&expected), "{expected:?} missing from {labels:?}");
    }
    assert_eq!(summary.items[0].label, "pname");

    // The signature folds into the first attribute, so its span starts at the
    // argument set and the reader gets the parameter list with the body.
    //
    // At the argument set, not at byte 0: this file opens with a comment block,
    // and a span that claimed the comments would be claiming bytes that are not
    // part of the definition.
    let first = &summary.items[0];
    let head = source.slice(first.span);
    assert!(head.starts_with('{'), "{head:?}");
    assert!(head.contains("nodejs_22,"), "{head:?}");
    assert!(head.contains("pname = \"agr-fixture\""), "{head:?}");
    assert_eq!(
        first.extras.get("signature").map(String::as_str),
        Some("true")
    );
    assert!(!labels.contains(&"lib, stdenv, fetchgit"), "{labels:?}");

    // And the shell script in the body is still one item, still escaped.
    let post = summary
        .items
        .iter()
        .find(|i| i.label == "postInstall")
        .expect("postInstall");
    let text = source.slice(post.span);
    assert!(text.contains("not a Nix comment"), "{text:?}");
    assert!(text.contains("'\''"), "{text:?}");
    assert!(text.trim_end().ends_with("'';"), "{text:?}");
}

/// A curried argument set — `{ pkgs }: { lib, ... }:` — is one function, and the
/// signature covers both lists. nixpkgs writes this often enough that
/// recognising only the first set left files with a signature and no body.
#[test]
fn a_curried_argument_set_is_recognized() {
    let dir = std::env::temp_dir().join(format!("agr-nix-curried-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("curried.nix");
    std::fs::write(
        &file,
        "{ pkgs }:\n{ lib, ... }:\nlet\n  name = \"x\";\nin\n{\n  options.name = name;\n}\n",
    )
    .unwrap();

    let source = agent_reader::Source::from_path(&file).unwrap();
    let summary = by_name("nix")
        .unwrap()
        .summarize(&source, &Default::default());
    let labels: Vec<&str> = summary.items.iter().map(|i| i.label.as_str()).collect();
    assert!(labels.contains(&"options.name"), "{labels:?}");
    assert_eq!(summary.items[0].span.start, 0, "the whole signature folds in");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `with …;` and `assert …;` put a `;` between the argument set and the body,
/// and reading it as "this file is a sequence" hid the body.
#[test]
fn a_with_or_assert_body_is_summarized() {
    for body in [
        "with lib.types;\n{\n  options.foo = 1;\n}\n",
        "assert true;\n{\n  options.foo = 1;\n}\n",
    ] {
        let dir = std::env::temp_dir().join(format!(
            "agr-nix-with-{}-{}",
            std::process::id(),
            body.len()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("with.nix");
        std::fs::write(&file, format!("{{ lib, ... }}:\n{body}")).unwrap();

        let source = agent_reader::Source::from_path(&file).unwrap();
        let summary = by_name("nix")
            .unwrap()
            .summarize(&source, &Default::default());
        assert!(
            summary.items.iter().any(|i| i.label == "options.foo"),
            "{body:?} produced {:?}",
            summary.items.iter().map(|i| &i.label).collect::<Vec<_>>()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// **The two selector forms the review asked for.**
///
/// `-k attr -x outputs` is the issue's shorthand, read as "filter to
/// attributes, then select by label" — that is the only reading under which it
/// is a coherent command, and it is what the CLI does. The second form selects
/// a single leaf of a nested set by its flattened dotted path, through the
/// `attr` extra, which a label alone cannot do unambiguously (`nixpkgs.url`
/// appears under `inputs` and could appear elsewhere).
#[test]
fn both_selector_forms_resolve() {
    use agent_reader::select;

    let kinds = |s: &str| ItemKind::ALL.iter().copied().find(|k| k.as_str() == s);

    // `-k attr` then `-x outputs`: exactly one item, and it is the attribute.
    let opts = SummaryOptions {
        kinds: vec![ItemKind::Attr],
        ..Default::default()
    };
    let (summary, source) = summarize("nix/flake.nix", &opts);
    let sels = select::parse_list("outputs", kinds).expect("selector parses");
    let hits = select::resolve(&sels, &summary);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].1.kind, ItemKind::Attr);
    let text = source.slice(hits[0].1.span);
    assert!(text.contains("craneLib"), "the nested let must be in the span");
    assert!(text.contains("devShells.default"), "{text:?}");

    // `-x attr:inputs.nixpkgs.url` on the unfiltered summary.
    let (summary, source) = summarize_default("nix/flake.nix");
    let sels = select::parse_list("attr:inputs.nixpkgs.url", kinds).expect("selector parses");
    let hits = select::resolve(&sels, &summary);
    assert_eq!(hits.len(), 1, "one leaf, selected by its dotted path");
    assert_eq!(
        source.slice(hits[0].1.span).trim(),
        "nixpkgs.url = \"github:NixOS/nixpkgs/nixos-unstable\";"
    );
}

/// The `attr` extra carries the flattened path on every *named* item, so the
/// selector above works for a `let` binding as well as an attribute.
///
/// An `inherit` run is excluded, and deliberately: it names several attributes
/// at once (`inherit a b;` brings both into scope), so there is no single path
/// for the extra to hold. Its label lists the names, and `-x inherit:true`
/// selects the run.
#[test]
fn every_named_item_carries_its_path() {
    let (summary, _) = summarize_default("nix/flake.nix");
    let mut checked = 0;
    for item in summary.items.iter().filter(|i| {
        matches!(i.kind, ItemKind::Attr | ItemKind::Variable)
            && i.extras.get("inherit").map(String::as_str) != Some("true")
    }) {
        assert_eq!(
            item.extras.get("attr").map(String::as_str),
            Some(item.label.as_str()),
            "{:?} is missing its `attr` extra",
            item.label
        );
        checked += 1;
    }
    assert!(checked > 5, "the fixture must have attributes to check");
}

/// **Acceptance 3a — dotted paths are flattened into the label.**
#[test]
fn dotted_paths_are_one_label() {
    let (summary, _) = summarize_default("nix/flake.nix");
    let labels: Vec<&str> = summary.items.iter().map(|i| i.label.as_str()).collect();
    assert!(labels.contains(&"inputs.nixpkgs.url"), "{labels:?}");
    // Not split into segments.
    assert!(!labels.contains(&"inputs.nixpkgs"), "{labels:?}");
    // Not the last segment alone as a *depth-0* item; `nixpkgs` is a legitimate
    // include label, which is a different item.
    let (summary, _) = summarize_default("nix/flake.nix");
    assert!(
        !summary
            .items
            .iter()
            .any(|i| i.depth == 0 && i.kind == ItemKind::Attr && i.label == "nixpkgs"),
        "{labels:?}"
    );
}

/// **Acceptance 3b — `let` bindings are children of the owning attribute.**
#[test]
fn let_bindings_nest_under_their_attribute() {
    let (summary, _) = summarize_default("nix/flake.nix");
    let outputs = summary
        .items
        .iter()
        .find(|i| i.label == "outputs")
        .expect("outputs");
    let bindings: Vec<&str> = summary
        .items
        .iter()
        .filter(|i| i.kind == ItemKind::Variable)
        .map(|i| i.label.as_str())
        .collect();
    assert_eq!(bindings, vec!["pkgs", "version", "craneLib", "agr"], "{bindings:?}");
    for item in summary
        .items
        .iter()
        .filter(|i| i.kind == ItemKind::Variable)
    {
        assert!(
            item.depth > outputs.depth,
            "{} must be nested under outputs, not beside it",
            item.label
        );
        assert!(
            item.span.start > outputs.span.start && item.span.end <= outputs.span.end,
            "{} is outside the attribute that owns it",
            item.label
        );
    }
}

/// **Acceptance 3c — an argument set folds into the following item.**
///
/// The same rule the Haskell summarizer applies to type signatures: the span
/// covers the signature *and* the body, so a reader sees both and the signature
/// never becomes an item of its own that pushes real structure down the list.
#[test]
fn the_file_argument_set_folds_into_the_first_item() {
    let (summary, _) = summarize_default("nix/module.nix");
    let first = &summary.items[0];
    assert_eq!(first.span.start, 0, "the folded item starts at the signature");
    assert_eq!(
        first.extras.get("signature").map(String::as_str),
        Some("true"),
        "the fold is recorded, as the Haskell summarizer does"
    );
    assert!(
        !summary
            .items
            .iter()
            .any(|i| i.kind == ItemKind::Signature),
        "a folded signature is not also an item"
    );
    assert!(
        !summary.items.iter().any(|i| i.label.contains("pkgs, lib")),
        "the argument set must not become a label"
    );
}

/// A file whose whole body is the lambda keeps the signature visible, because
/// there is nothing to fold it into.
#[test]
fn an_argument_set_with_no_item_to_fold_into_is_a_signature() {
    let (summary, _) = summarize_default("nix/args-only.nix");
    assert_eq!(summary.items.len(), 1);
    assert_eq!(summary.items[0].kind, ItemKind::Signature);
    assert_eq!(summary.items[0].label, "config, pkgs");
}

/// **Acceptance 3d — `inherit` lines are grouped**, and named.
///
/// An `inherit` is reported as an `Attr` carrying `extras.inherit = "true"`
/// rather than as a kind of its own: Nix has one declaration kind, and the
/// crate does not grow a variant for a construct it can already describe.
#[test]
fn inherits_are_grouped_and_named() {
    let (summary, _) = summarize_default("nix/module.nix");
    let inherits: Vec<&str> = summary
        .items
        .iter()
        .filter(|i| i.extras.get("inherit").map(String::as_str) == Some("true"))
        .map(|i| i.label.as_str())
        .collect();
    assert_eq!(inherits, vec!["mkIf, mkOption, types"]);
    // And they are ordinary attributes, not a kind of their own — selectable
    // with `-k attr` and distinguishable by the extra.
    assert!(
        summary
            .items
            .iter()
            .filter(|i| i.extras.get("inherit").map(String::as_str) == Some("true"))
            .all(|i| i.kind == ItemKind::Attr),
        "an inherit is an attribute, not a new kind"
    );
}

/// **Acceptance 3e — `import ./x.nix` is an include.**
#[test]
fn imports_are_includes_labelled_by_their_path() {
    let (summary, _) = summarize_default("nix/module.nix");
    let includes: Vec<&str> = summary
        .items
        .iter()
        .filter(|i| i.kind == ItemKind::Import)
        .map(|i| i.label.as_str())
        .collect();
    assert_eq!(includes, vec!["./default.nix"], "{includes:?}");

    let (flake, _) = summarize_default("nix/flake.nix");
    assert!(
        flake.items.iter().any(|i| i.kind == ItemKind::Import),
        "the flake imports nixpkgs"
    );
}

/// **Acceptance 4 — `''…''` masking.**
///
/// The fixture's `installPhase` is shell whose every `#` is string content. A
/// scanner that ends the string early reads those as Nix comments and the rest
/// as Nix code, so the item either dissolves or acquires shell-shaped children.
/// Here the attribute is one item with no children, and its span covers the
/// whole script.
#[test]
fn a_shell_script_attribute_is_one_item() {
    let (summary, source) = summarize_default("nix/module.nix");
    let phase = summary
        .items
        .iter()
        .find(|i| i.label == "installPhase")
        .expect("installPhase is an attribute");
    let text = source.slice(phase.span);
    assert!(text.contains("runHook preInstall"), "{text:?}");
    assert!(text.contains(".seal-manifest"), "{text:?}");
    assert!(text.contains("runHook postInstall"), "{text:?}");
    assert!(
        text.trim_end().ends_with("'';"),
        "the span must reach the string's terminator: {text:?}"
    );

    assert!(
        !summary.items.iter().any(|i| i.span.start > phase.span.start
            && i.span.end <= phase.span.end),
        "the script is data: nothing inside it may become an item"
    );
}

/// The escaped forms do not terminate the string either, which is the specific
/// trap: `''${` and `'''` both begin with the terminator's own two bytes.
#[test]
fn escaped_interpolation_and_quote_do_not_end_the_string() {
    let (summary, source) = summarize_default("nix/module.nix");
    let phase = summary
        .items
        .iter()
        .find(|i| i.label == "installPhase")
        .expect("installPhase is an attribute");
    let text = source.slice(phase.span);
    assert!(text.contains("''${CARGO_HOME}"), "{text:?}");
    assert!(text.contains("'''"), "{text:?}");
    // The line after each escape is still inside the string.
    assert!(text.contains("share/build-stamp"), "{text:?}");
    assert!(text.contains("share/quotes"), "{text:?}");
}

/// Nothing inside a comment becomes an item, and a comment does not swallow the
/// attribute after it.
#[test]
fn comments_contribute_no_items() {
    let dir = std::env::temp_dir().join(format!("agr-nix-comments-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("comment.nix");
    std::fs::write(
        &file,
        "{\n  # fake = 1;\n  /* also.fake = 2; */\n  real = 3;\n}\n",
    )
    .unwrap();

    let source = agent_reader::Source::from_path(&file).unwrap();
    let summary = by_name("nix")
        .unwrap()
        .summarize(&source, &Default::default());
    assert_eq!(
        summary
            .items
            .iter()
            .map(|i| i.label.as_str())
            .collect::<Vec<_>>(),
        vec!["real"]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------------ metadata

/// The summary says which language it read, and every emitted kind is listable:
/// a kind the tool prints but `-k` rejects is a user-visible contradiction.
#[test]
fn metadata_and_kinds_are_consistent() {
    let (summary, _) = summarize_default("nix/flake.nix");
    assert_eq!(summary.format, "nix");
    assert_eq!(
        summary.metadata.get("language").map(String::as_str),
        Some("nix")
    );
    // `attributes` counts attributes, not items: the issue's first measurement
    // is "6 attributes at its shallowest indent", and this is that number.
    assert_eq!(
        summary.metadata.get("attributes").map(String::as_str),
        Some("18")
    );

    let listable = listable_kinds();
    for item in &summary.items {
        assert!(
            listable.iter().any(|k| k == item.kind.as_str()),
            "emitted kind {:?} is not selectable with -k",
            item.kind.as_str()
        );
    }
}

/// `--no-noise` drops the includes and inherits, and nothing else.
#[test]
fn no_noise_drops_the_module_dependencies() {
    let quiet = SummaryOptions {
        include_noise: false,
        ..Default::default()
    };
    let (full, _) = summarize_default("nix/flake.nix");
    let (filtered, _) = summarize_as("nix", "nix/flake.nix", &quiet);
    assert!(
        full.items.iter().any(|i| i.kind == ItemKind::Import),
        "the fixture must have an include for this test to mean anything"
    );
    assert!(
        !filtered.items.iter().any(is_noise),
        "--no-noise must drop includes and inherits"
    );
    let dropped = full.items.iter().filter(|i| is_noise(i)).count();
    assert_eq!(filtered.items.len(), full.items.len() - dropped);
}

/// Every label is a name — an attribute path, a let binding, a set of inherited
/// names, or a file path — never a line of source.
#[test]
fn every_label_is_a_name() {
    for fixture in ["nix/flake.nix", "nix/module.nix"] {
        let (summary, _) = summarize_default(fixture);
        for item in &summary.items {
            let label = item.label.as_str();
            assert!(
                !label.contains('=') && !label.contains(';') && !label.contains('{'),
                "{fixture}: label {label:?} is a statement line"
            );
            assert!(!label.contains('\n'), "{fixture}: multi-line label {label:?}");
            assert!(!label.trim().is_empty(), "{fixture}: empty label");
        }
    }
}

/// **It beats the fallback on labels**, measured the way §4 of `docs/roadmap.md`
/// says to measure it: both sides a real summarizer, on the same bytes.
///
/// The direction is what is asserted, not a number — an assertion on an exact
/// score would fire on every improvement.
#[test]
fn beats_the_fallback_on_labels() {
    for fixture in ["nix/flake.nix", "nix/module.nix"] {
        let (custom, source) = summarize_default(fixture);
        let fallback = by_name("text")
            .expect("the fallback is registered")
            .summarize(&source, &SummaryOptions::default());

        let named = custom
            .items
            .iter()
            .filter(|i| i.kind != ItemKind::Signature)
            .count();
        let bare = custom
            .items
            .iter()
            .filter(|i| i.kind != ItemKind::Signature && is_name(&i.label))
            .count();
        assert_eq!(bare, named, "{fixture}: not every label is a name");

        let fallback_bare = fallback.items.iter().filter(|i| is_name(&i.label)).count();
        assert!(
            fallback_bare * 2 < fallback.items.len().max(1),
            "{fixture}: the fallback was expected to lose on labels, but \
             {fallback_bare}/{} are names: {:?}",
            fallback.items.len(),
            fallback.items.iter().map(|i| &i.label).collect::<Vec<_>>()
        );

        // The fallback has one kind, so it cannot answer `-k attr` at all.
        let kinds: std::collections::BTreeSet<_> =
            custom.items.iter().map(|i| i.kind.as_str()).collect();
        assert!(kinds.len() > 1, "{fixture}: expected several kinds, got {kinds:?}");
    }
}

/// Is this item one of the two low-signal shapes `--no-noise` drops?
///
/// An include is an `Import` and an inherit is an `Attr` with an extra, so the
/// predicate has to look at both the kind and the extras.
fn is_noise(item: &agent_reader::Item) -> bool {
    item.kind == ItemKind::Import
        || item.extras.get("inherit").map(String::as_str) == Some("true")
}

/// Is this label a name rather than a source line?
fn is_name(label: &str) -> bool {
    let t = label.trim();
    !t.is_empty()
        && !t.contains('=')
        && !t.contains(';')
        && !t.contains('{')
        && !t.contains('(')
        && !t.contains('"')
        && t.chars()
            .next()
            .map(|c| c.is_alphanumeric() || c == '_' || c == '.' || c == '<')
            .unwrap_or(false)
}
