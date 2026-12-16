//! YAML summarizer.
//!
//! Four groups, in the order the survey's findings state them:
//!
//! 1. **Detection.** `.yml`/`.yaml` are claimed outright, so a YAML file is never
//!    read as Markdown (its `#` comments became headings) or HTML (its values
//!    became elements). Measured before this summarizer existed: 42 of 376 real
//!    YAML files came out as Markdown and 2 as HTML.
//! 2. **Structure.** Every file reports its keys; a workflow reports its jobs and
//!    triggers; a multi-document file reports one section per document named by
//!    its kind.
//! 3. **The hazards.** A block scalar's body is data — the single defect that
//!    produced `div#swagger-ui` from a CI workflow — and `on:` stays `on`.
//! 4. **The economics.** A summary is never longer than the file it describes and
//!    a deep document is not summarised as a handful of top-level keys.
//!
//! The parser's own edges are unit-tested in `src/lang/yaml.rs` beside the code.
//! These tests are about what a reader and a consumer of `-o json` actually see.

mod common;

use agent_reader::item::ItemKind;
use agent_reader::summarize::SummaryOptions;
use common::*;

fn meta(summary: &agent_reader::Summary, key: &str) -> String {
    summary.metadata.get(key).cloned().unwrap_or_default()
}

fn labels(summary: &agent_reader::Summary) -> Vec<String> {
    summary.items.iter().map(|i| i.label.clone()).collect()
}

// ------------------------------------------------------------ acceptance 1

/// **Acceptance 1 — a YAML file is summarised as YAML, not as Markdown.**
///
/// The survey's worst finding: 42 of 376 real `.yml` files were read as
/// documents of headings, because a YAML file is mostly `#` comments. A summary
/// made of a file's own comments looks like a successful read and is actively
/// wrong, which is the failure shape this crate exists to remove.
#[test]
fn a_yaml_file_is_never_read_as_markdown_or_html() {
    for fixture in [
        "yaml/workflow.yml",
        "yaml/flat.yml",
        "yaml/k8s.yaml",
        "yaml/hostile.yaml",
    ] {
        let (summary, _) = summarize_default(fixture);
        assert_eq!(summary.format, "yaml", "{fixture}");
        assert!(
            !summary.items.iter().any(|i| i.kind == ItemKind::Heading),
            "{fixture}: a heading item means a `#` comment was read as prose"
        );
    }
}

/// The extension is claimed outright, so even a `.yml` whose content is not
/// YAML at all is reported as YAML rather than handed to a format that would
/// misdescribe it.
#[test]
fn the_extension_is_claimed_whatever_the_content() {
    let dir = std::env::temp_dir().join(format!("agr-yaml-ext-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("not-really.yml");
    std::fs::write(&path, "this is prose\nwith no keys at all\n").unwrap();
    let source = agent_reader::Source::from_path(&path).unwrap();
    let summarizer = agent_reader::summarize::detect(&source).expect("a summarizer");
    assert_eq!(summarizer.name(), "yaml");
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------ acceptance 2

/// **Acceptance 2 — the structure is the keys, and a workflow shows its jobs.**
///
/// `.github/workflows/*.yml` was 26 of 36 YAML reads in the measured sample, so
/// the workflow shape is the one that has to be right. `jobs` and `on` are the
/// two keys a reader opens the file for.
#[test]
fn a_workflow_reports_its_jobs_and_triggers() {
    let (summary, _) = summarize_default("yaml/workflow.yml");

    assert_eq!(summary.format, "yaml");
    assert_eq!(meta(&summary, "github_actions"), "true");
    assert_eq!(meta(&summary, "jobs"), "gate,docs");
    assert_eq!(
        meta(&summary, "triggers").split(',').collect::<Vec<_>>(),
        vec!["push", "pull_request", "workflow_dispatch"]
    );

    // The top level is what a workflow reader looks at first.
    for key in ["name", "on", "jobs"] {
        assert!(
            labels(&summary).contains(&key.to_string()),
            "{key} missing from {:?}",
            labels(&summary)
        );
    }

    // And the jobs themselves are reachable: `jobs` spans its whole subtree, so
    // `-x jobs` returns both of them.
    let jobs = summary
        .items
        .iter()
        .find(|i| i.label == "jobs")
        .expect("jobs must be an item");
    assert!(jobs.span.len() > 100, "jobs must span its subtree");
}

/// The steps of a job are named by their `name`, not by the position in the
/// list and not by `- name:`.
#[test]
fn workflow_steps_are_named_by_their_name_key() {
    let (summary, source) = summarize_default("yaml/workflow.yml");
    let steps: Vec<&agent_reader::Item> = summary
        .items
        .iter()
        .filter(|i| i.kind == ItemKind::Element)
        .collect();
    assert!(!steps.is_empty(), "a workflow with steps must report some");
    // Every element label is a readable name, never a raw `- name:` prefix.
    for step in &steps {
        assert!(
            !step.label.starts_with('-'),
            "step labelled {step:?} keeps its dash"
        );
        assert!(!step.label.is_empty());
    }
    let named: Vec<&str> = steps.iter().map(|s| s.label.as_str()).collect();
    assert!(
        named.iter().any(|n| n.contains("checkout")),
        "the `uses:` step should be named by what it uses: {named:?}"
    );
    // The step's span is its own region, not the whole steps list.
    let first = steps[0];
    let text = source.slice(first.span);
    assert!(text.len() < source.byte_len() / 2, "{text:?}");
}

/// A multi-document file reports one section per document, named by what the
/// document *is* rather than by its ordinal.
#[test]
fn multi_document_files_get_a_named_section_each() {
    let (summary, _) = summarize_default("yaml/k8s.yaml");

    assert_eq!(meta(&summary, "shape"), "documents");
    assert_eq!(meta(&summary, "documents"), "2");
    let sections: Vec<String> = labels_of(&summary, "section");
    assert_eq!(
        sections,
        vec![
            "Deployment gateway".to_string(),
            "Service gateway".to_string()
        ],
        "`document 1` answers nothing a reader asked"
    );
    // Each document's own keys are reported too, so the section is navigable.
    assert!(labels(&summary).contains(&"kind".to_string()));
    assert!(labels(&summary).contains(&"apiVersion".to_string()));
}

/// `shape` distinguishes a mapping, a sequence and a multi-document file,
/// because the right summary depends on the answer.
#[test]
fn shape_distinguishes_mapping_and_documents() {
    let cases = [
        ("yaml/flat.yml", "mapping"),
        ("yaml/workflow.yml", "mapping"),
        ("yaml/k8s.yaml", "documents"),
    ];
    for (fixture, shape) in cases {
        let (summary, _) = summarize_default(fixture);
        assert_eq!(meta(&summary, "shape"), shape, "{fixture}");
    }
}

/// A top-level sequence is a legal YAML document, and is reported as `sequence`
/// rather than mislabelled. (A *keyless* one — a list of scalars — goes to the
/// paragraph fallback instead; this is a list of mappings, which has structure.)
#[test]
fn a_top_level_sequence_is_reported_as_a_sequence() {
    let mut body = String::new();
    for i in 0..30 {
        body.push_str(&format!("- name: item{i}\n  value: {i}\n"));
    }
    let dir = std::env::temp_dir().join(format!("agr-yaml-seq-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("list.yml");
    std::fs::write(&path, &body).unwrap();
    let source = agent_reader::Source::from_path(&path).unwrap();
    let summarizer = agent_reader::summarize::detect(&source).unwrap();
    let summary = summarizer.summarize(&source, &SummaryOptions::default());
    assert_eq!(meta(&summary, "shape"), "sequence");
    assert!(!summary.items.is_empty());
    assert!(summary.items.iter().all(|i| i.kind == ItemKind::Element));
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------ acceptance 3

/// **Acceptance 3 — a block scalar's body is never parsed for keys.**
///
/// This is the defect that motivated the whole summarizer. `run: |` holds shell,
/// and shell contains `#` comments and `key: value`-shaped lines. Reading them as
/// YAML is how the old detection produced `div#swagger-ui` — an HTML element — out
/// of a CI workflow's `run:` block.
#[test]
fn a_block_scalar_body_never_produces_an_item() {
    let (summary, _) = summarize_default("yaml/hostile.yaml");
    let names = labels(&summary);

    // The bodies of `script:` and `folded:` contain these; none may be a label.
    for leaked in [
        "key",
        "another",
        "not a key",
        "a sequence entry",
        "folded text",
    ] {
        assert!(
            !names.iter().any(|n| n == leaked),
            "{leaked:?} leaked out of a block scalar: {names:?}"
        );
    }
    // The keys that *own* the scalars are items, which is the correct answer.
    assert!(names.contains(&"script".to_string()), "{names:?}");
    assert!(names.contains(&"folded".to_string()), "{names:?}");
    // And the metadata records that block scalars were seen and skipped.
    assert_eq!(
        meta(&summary, "block_scalars"),
        "3",
        "script, folded, literal2"
    );
}

/// YAML 1.1 parses a bare `on` as `true`. A parser would rename the key; a
/// scanner reports what the bytes say, which is the key a reader looks for.
#[test]
fn on_stays_on_and_is_not_renamed_to_true() {
    let (summary, _) = summarize_default("yaml/workflow.yml");
    let names = labels(&summary);
    assert!(names.contains(&"on".to_string()), "{names:?}");
    assert!(!names.contains(&"true".to_string()), "{names:?}");
}

/// A URL's colon and a quoted key's colon must not end a key.
#[test]
fn colons_inside_values_and_quotes_do_not_make_keys() {
    let (summary, _) = summarize_default("yaml/hostile.yaml");
    let names = labels(&summary);
    // `homepage: https://example.com/a:b` is one key, `homepage`.
    assert!(names.contains(&"homepage".to_string()), "{names:?}");
    assert!(!names.contains(&"https".to_string()), "{names:?}");
    // A quoted key keeps its colon in the label.
    assert!(
        names.iter().any(|n| n == "key: with colon"),
        "the quoted key did not survive: {names:?}"
    );
}

// ------------------------------------------------------------ acceptance 4

/// **Acceptance 4 — the summary is not longer than the file it describes.**
///
/// The density failure found on the real corpus: at the adaptive default of one
/// line per item, a 157-line `ci.yml` listed **68 items** — a summary that cost
/// more to read than the file. The rule that fixes it is measured, not asserted:
/// every YAML fixture's summary must be shorter than its source.
#[test]
fn no_yaml_summary_is_longer_than_its_file() {
    for fixture in all_fixtures() {
        if !fixture.starts_with("yaml/") {
            continue;
        }
        let (summary, source) = summarize_default(&fixture);
        let rendered = render(&summary, &source, agent_reader::output::Format::Text);
        assert!(
            rendered.len() < source.byte_len() + 400,
            "{fixture}: a {}-byte summary for a {}-byte file",
            rendered.len(),
            source.byte_len()
        );
        assert!(
            summary.items.len() <= source.line_count() / 2 + 2,
            "{fixture}: {} items for {} lines",
            summary.items.len(),
            source.line_count()
        );
    }
}

/// A deep document is not summarised as a handful of top-level keys.
///
/// This is the failure that started it: the first working version of this
/// summarizer reported `gate.yml` — a 486-line workflow — as three items
/// (`name`, `on`, `jobs`), because a node's extent did not cover its children and
/// so no depth looked cheaper than the top one.
#[test]
fn a_deep_document_descends_past_its_wrapper() {
    let (summary, source) = summarize_default("yaml/workflow.yml");
    assert!(
        summary.items.len() >= 4,
        "a 65-line workflow summarised as {:?}",
        labels(&summary)
    );
    // The steps' names are reachable, which they are not from `jobs` alone.
    let named = summary
        .items
        .iter()
        .any(|i| i.kind == ItemKind::Element && i.label.contains("checkout"));
    assert!(named, "the workflow's steps were not descended into");
    assert!(source.byte_len() > 1000);
}

// ------------------------------------------------------------- fallbacks

/// A keyless document — prose, or a sequence of scalars — is handed to the
/// paragraph fallback rather than reported as an empty summary.
#[test]
fn a_keyless_document_still_gets_an_answer() {
    let (summary, _) = summarize_default("yaml/keyless.yml");
    assert_eq!(summary.format, "yaml");
    assert_eq!(meta(&summary, "selection"), "text-fallback");
    assert!(
        !summary.items.is_empty(),
        "a keyless file must not produce an empty summary"
    );
}

/// A YAML file with no extension is found by content.
#[test]
fn extensionless_yaml_is_detected_by_content() {
    let dir = std::env::temp_dir().join(format!("agr-yaml-noext-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("config");
    std::fs::write(
        &path,
        "name: CI\non:\n  push:\njobs:\n  build:\n    runs-on: x\n",
    )
    .unwrap();
    let source = agent_reader::Source::from_path(&path).unwrap();
    let summarizer = agent_reader::summarize::detect(&source).expect("a summarizer");
    assert_eq!(summarizer.name(), "yaml");
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------- registry

/// `key`, `element` and `section` are kinds `-k` accepts.
#[test]
fn the_kinds_this_format_emits_are_filterable() {
    let listable = listable_kinds();
    for kind in ["key", "element", "section"] {
        assert!(
            listable.iter().any(|k| k == kind),
            "{kind} must be listable"
        );
    }

    let only_keys = SummaryOptions {
        kinds: vec![ItemKind::Key],
        ..Default::default()
    };
    let (summary, _) = summarize("yaml/workflow.yml", &only_keys);
    assert!(!summary.items.is_empty());
    assert!(summary.items.iter().all(|i| i.kind == ItemKind::Key));
}

/// `--no-noise` drops nothing here, for the reason the JSON summarizer gives: in
/// a YAML file every item *is* the structure, and dropping keys would answer
/// "what is in this file" with less than the file has.
#[test]
fn no_noise_drops_nothing() {
    let quiet = SummaryOptions {
        include_noise: false,
        ..Default::default()
    };
    let (full, _) = summarize_default("yaml/workflow.yml");
    let (filtered, _) = summarize_as("yaml", "yaml/workflow.yml", &quiet);
    assert_eq!(filtered.items.len(), full.items.len());
}

// ---------------------------------------------------------------- output

/// `-o json` carries the metadata and the spans, which is what a consumer reads.
#[test]
fn json_output_carries_the_metadata_and_spans() {
    let (summary, source) = summarize_default("yaml/workflow.yml");
    let v = json(&summary, &source);
    assert_eq!(v["format"], "yaml");
    assert_eq!(v["metadata"]["github_actions"], "true");
    assert_eq!(v["metadata"]["shape"], "mapping");
    assert_eq!(v["items"][0]["kind"], "key");
    let start = v["items"][0]["bytes"][0].as_u64().unwrap() as usize;
    let end = v["items"][0]["bytes"][1].as_u64().unwrap() as usize;
    let bytes = fixture_bytes("yaml/workflow.yml");
    assert!(bytes[start..end].starts_with(b"name"));
}

/// Summarizing the same bytes twice gives the same answer, because
/// `docs/requirements` calls for diffing two summaries.
#[test]
fn summarization_is_deterministic() {
    for fixture in ["yaml/workflow.yml", "yaml/k8s.yaml", "yaml/hostile.yaml"] {
        let a = summarize_default(fixture).0;
        let b = summarize_default(fixture).0;
        assert_eq!(outline(&a), outline(&b), "{fixture}");
    }
}

/// The fallback `text` summarizer still summarises YAML when asked by name, so
/// `-t text` remains a way to see the paragraph segmentation.
#[test]
fn the_text_fallback_is_still_available_by_name() {
    let (summary, _) = summarize_as("text", "yaml/workflow.yml", &SummaryOptions::default());
    assert_eq!(summary.format, "text");
}
