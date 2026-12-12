//! JSON / JSONL summarizer.
//!
//! Four groups, in the order the issue states them (`#8`):
//!
//! 1. **A 2,000-line pretty-printed JSON object reports one item per top-level
//!    key**, not one item for the file.
//! 2. **A `.jsonl` reports the record count and the observed key union**, not
//!    line 1 only.
//! 3. **`metadata.shape`, sampling and `metadata.valid_json`** exist and mean
//!    what the issue says they mean.
//! 4. **It beats the fallback**, measured on the same bytes rather than asserted.
//!
//! The parser's own edges — escapes, surrogate pairs, depth, strict numbers —
//! are unit-tested in `src/lang/json.rs` beside the code. These tests are about
//! what a reader and a consumer of `-o json` actually see.

mod common;

use agent_reader::item::ItemKind;
use agent_reader::summarize::{by_name, SummaryOptions};
use common::*;

fn meta(summary: &agent_reader::Summary, key: &str) -> String {
    summary.metadata.get(key).cloned().unwrap_or_default()
}

fn keys(summary: &agent_reader::Summary) -> Vec<String> {
    summary
        .items
        .iter()
        .filter(|i| i.kind == ItemKind::Key)
        .map(|i| i.label.clone())
        .collect()
}

/// Write `bytes` to a temp file and summarize it through detection, so the tests
/// exercise the same path the CLI does.
fn summarize_bytes(name: &str, bytes: &[u8]) -> (agent_reader::Summary, agent_reader::Source) {
    let dir = std::env::temp_dir().join(format!("agr-json-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    let source = agent_reader::Source::from_path(&path).unwrap();
    let summarizer = agent_reader::summarize::detect(&source)
        .unwrap_or_else(|| panic!("{name}: no summarizer detected"));
    let summary = summarizer.summarize(&source, &SummaryOptions::default());
    let _ = std::fs::remove_dir_all(&dir);
    (summary, source)
}

// ------------------------------------------------------- acceptance 1

/// **Acceptance 1 — a 2,000-line pretty-printed object is one item per top-level
/// key.**
///
/// The issue's sentence is "not one item for the file", and the fallback gets
/// exactly one: it has no blank-line structure to find and no trustworthy indent
/// floor, so a 2,018-line object summarises to a single `section` covering the
/// whole thing. The assertion below is on the thing that changed.
#[test]
fn a_two_thousand_line_object_reports_one_item_per_key() {
    let (summary, source) = summarize_default("json/config-large.json");

    // The precondition: this really is the file the issue describes.
    assert!(
        summary.total_lines > 2000,
        "the fixture must be the 2,000-line shape: {} lines",
        summary.total_lines
    );
    assert_eq!(summary.format, "json");

    // 96 top-level keys, 96 items, in file order, and no extras.
    assert_eq!(meta(&summary, "top_level_keys"), "96");
    assert_eq!(summary.items.len(), 96);
    let expected: Vec<String> = (0..96).map(|i| format!("service_{i:02}")).collect();
    assert_eq!(keys(&summary), expected);

    // Every item is one key's own region, not the file: strictly increasing
    // starts, each span inside the file, and no two overlapping.
    let mut prev_end = 0;
    for item in &summary.items {
        assert!(
            item.span.start >= prev_end,
            "{} overlaps the item before it",
            item.label
        );
        assert!(item.span.end <= source.byte_len());
        assert!(item.span.start < item.span.end);
        prev_end = item.span.end;
        // The span begins with the key's own quoted name.
        let text = source.slice(item.span);
        assert!(
            text.trim_start().starts_with(&format!("\"{}\"", item.label)),
            "{} span does not start at its key: {:?}",
            item.label,
            &text[..text.len().min(40)]
        );
    }

    // The whole point of the comparison: the fallback reports one item.
    let fallback = by_name("text")
        .unwrap()
        .summarize(&source, &SummaryOptions::default());
    assert_eq!(
        fallback.items.len(),
        1,
        "the fallback is supposed to fail here; if it stopped, this test's \
         premise changed"
    );
    assert!(summary.items.len() > fallback.items.len() * 90);
}

/// Each key's span extracts exactly that key and its value, so `-x service_07`
/// closes the loop the same way the other summarizers do.
#[test]
fn extraction_returns_one_key_and_its_value() {
    let (summary, source) = summarize_default("json/config-large.json");
    let item = summary
        .items
        .iter()
        .find(|i| i.label == "service_07")
        .expect("service_07 must be an item");
    let text = source.slice(item.span);
    assert!(text.trim_start().starts_with("\"service_07\""), "{text:?}");
    assert!(text.contains("\"port\": 8007"), "{text:?}");
    assert!(text.contains("\"region\": \"us-east-1\""), "{text:?}");
    // And it stops before the next service.
    assert!(!text.contains("service_08"), "{text:?}");
}

// ------------------------------------------------------- acceptance 2

/// **Acceptance 2 — a `.jsonl` reports the record count and the observed key
/// union rather than line 1 only.**
///
/// The fixture is built so the two answers differ: line 1 carries four keys
/// while the 100 sampled records carry seven. A summarizer that looked at line 1
/// (which is exactly what the indent-floor fallback does) would report four.
#[test]
fn a_jsonl_reports_the_record_count_and_the_key_union() {
    let (summary, _source) = summarize_default("json/events.jsonl");

    assert_eq!(summary.format, "json");
    assert_eq!(meta(&summary, "shape"), "jsonl");
    assert_eq!(meta(&summary, "records"), "400");
    assert_eq!(meta(&summary, "records_exact"), "true");
    assert_eq!(meta(&summary, "record_keys"), "ts,level,msg,session_id,duration_ms,error,http");
    assert_eq!(meta(&summary, "record_key_count"), "7");
    assert_eq!(meta(&summary, "valid_json"), "true");
    assert_eq!(keys(&summary), vec!["ts", "level", "msg", "session_id", "duration_ms", "error", "http"]);

    // The criterion's teeth: the union is a strict superset of line 1's keys.
    let first_line = agent_reader::Source::from_path(&fixture("json/events.jsonl"))
        .unwrap()
        .line_text(1)
        .to_owned();
    let first_record: Vec<&str> = ["ts", "level", "msg", "session_id", "duration_ms", "error", "http"]
        .into_iter()
        .filter(|k| first_line.contains(&format!("\"{k}\"")))
        .collect();
    assert_eq!(first_record.len(), 4, "the fixture's line 1 must be the narrow one");
    assert!(keys(&summary).len() > first_record.len());

    // And the fallback answers with line 1's shape or less, which is the point.
    let source = source("json/events.jsonl");
    let fallback = by_name("text")
        .unwrap()
        .summarize(&source, &SummaryOptions::default());
    assert!(
        fallback.items.len() <= 1,
        "the fallback was expected to see one paragraph, saw {}",
        fallback.items.len()
    );
}

/// Which records a field appears in is reported, so "which fields are optional"
/// is answerable without reading the file.
#[test]
fn jsonl_reports_how_many_sampled_records_carry_each_field() {
    let (summary, _) = summarize_default("json/events.jsonl");
    let field = |name: &str| {
        summary
            .items
            .iter()
            .find(|i| i.label == name)
            .unwrap_or_else(|| panic!("{name} must be a field"))
            .extras
            .get("in_records")
            .cloned()
            .unwrap_or_default()
    };
    // `ts`, `level`, `msg` and `session_id` are on every record; the other three
    // are conditional, which is why the union is the interesting answer.
    assert_eq!(field("ts"), "100/100");
    assert_eq!(field("session_id"), "100/100");
    let conditional = |s: &str| -> usize {
        s.split('/').next().unwrap().parse().unwrap()
    };
    assert!(conditional(&field("duration_ms")) > 0);
    assert!(conditional(&field("duration_ms")) < 100);
    assert!(conditional(&field("error")) < conditional(&field("duration_ms")));
    assert!(conditional(&field("http")) < conditional(&field("error")));
}

// ------------------------------------------------------------ shapes

/// `metadata.shape` distinguishes what the file is, because the right summary
/// depends on the answer.
#[test]
fn shape_distinguishes_object_array_and_jsonl() {
    for (name, body, shape) in [
        ("obj.json", &br#"{"a": 1, "b": 2}"#[..], "object"),
        ("arr.json", &br#"[1, 2, 3]"#[..], "array"),
        ("rec.jsonl", &b"{\"a\": 1}\n{\"a\": 2}\n"[..], "jsonl"),
        ("rec.ndjson", &b"{\"a\": 1}\n{\"a\": 2}\n"[..], "jsonl"),
    ] {
        let (summary, _) = summarize_bytes(name, body);
        assert_eq!(meta(&summary, "shape"), shape, "{name}");
        assert_eq!(meta(&summary, "valid_json"), "true", "{name}");
    }
}

/// A large array is sampled — first, last and a count — and never enumerated.
///
/// The issue's words: "never 10,000 items and never one useless blob".
#[test]
fn a_ten_thousand_element_array_is_sampled() {
    let body: Vec<String> = (0..10_000).map(|i| format!("{{\"i\": {i}}}")).collect();
    let text = format!("[{}]", body.join(","));
    let (summary, source) = summarize_bytes("big.json", text.as_bytes());

    assert_eq!(meta(&summary, "shape"), "array");
    assert_eq!(meta(&summary, "array_len"), "10000");
    assert_eq!(meta(&summary, "sampled"), "true");
    // Six items: five from the front and the last one.
    assert_eq!(summary.items.len(), 6, "{:?}", keys(&summary));
    assert_eq!(
        summary
            .items
            .iter()
            .map(|i| i.label.as_str())
            .collect::<Vec<_>>(),
        vec!["[0]", "[1]", "[2]", "[3]", "[4]", "[9999]"]
    );
    assert_eq!(summary.items[0].kind, ItemKind::Element);
    // Each element's span is that element, not the array.
    // The first element also owns the array's opening `[`, for the same reason
    // a record's first field owns its `{`: an item covers its own line.
    assert_eq!(source.slice(summary.items[0].span).trim(), "[{\"i\": 0},");
    assert!(source.slice(summary.items[5].span).contains("\"i\": 9999"));
    // The whole array is not one blob.
    assert!(source.slice(summary.items[0].span).len() < 20);
}

// --------------------------------------------------- invalid JSON

/// **`metadata.valid_json` — a `.json` that does not parse is a file with a
/// syntax error, and never an error.**
///
/// The item list is still reported. This is the criterion that decides whether
/// the tool is useful on a 2,000-line config with a trailing comma: the 79 keys
/// that parsed and the one defect, rather than nothing at all.
#[test]
fn invalid_json_is_reported_as_a_defect_with_its_items_intact() {
    let text = "{\n  \"alpha\": 1,\n  \"beta\": 2,\n  \"gamma\": 3,\n  \"delta\": ,\n  \"epsilon\": 5\n}\n";
    let (summary, _) = summarize_bytes("broken.json", text.as_bytes());

    assert_eq!(meta(&summary, "valid_json"), "false");
    assert_eq!(meta(&summary, "json_error_line"), "5");
    assert!(!meta(&summary, "json_error").is_empty());
    assert!(!meta(&summary, "json_error_byte").is_empty());
    // What parsed is still reported. An error would have lost all of this.
    assert_eq!(keys(&summary), vec!["alpha", "beta", "gamma"]);
    assert!(!summary.items.is_empty());
}

/// A truncated document — the shape a half-written file has — is the same
/// contract.
#[test]
fn a_truncated_document_still_reports_what_it_has() {
    let (summary, _) = summarize_bytes("truncated.json", br#"{"a": 1, "b": 2, "c": {"deep""#);
    assert_eq!(meta(&summary, "valid_json"), "false");
    assert_eq!(keys(&summary), vec!["a", "b"]);
}

/// Valid verdicts are adjudicated by `serde_json`, not by us alone.
///
/// The hand-written parser exists only because it hands back byte spans; its
/// *acceptance* decision must therefore agree with the reference implementation.
/// Checked on the fixtures and on every `.json` under the crate, so a divergence
/// names a real file.
#[test]
fn valid_json_agrees_with_serde_json() {
    let mut checked = 0usize;
    for fixture in all_fixtures() {
        if !fixture.ends_with(".json") {
            continue;
        }
        let (summary, source) = summarize_default(&fixture);
        let reference = serde_json::from_slice::<serde_json::Value>(source.raw_bytes());
        assert_eq!(
            meta(&summary, "valid_json"),
            if reference.is_ok() { "true" } else { "false" },
            "{fixture}: our verdict disagrees with serde_json"
        );
        checked += 1;
    }
    assert!(checked > 0, "no JSON fixtures were checked");
}

// ------------------------------------------------------ kinds and CLI

/// `key` and `element` are kinds `-k` accepts, and filtering by them works.
///
/// The registry rule from `ItemKind::ALL`: a kind a summarizer can emit must be
/// a kind `-k` accepts, or `agr -k key file.json` exits 2 for an item the tool
/// just printed.
#[test]
fn key_and_element_are_filterable_kinds() {
    let listable = listable_kinds();
    for kind in ["key", "element"] {
        assert!(listable.iter().any(|k| k == kind), "{kind} must be listable");
    }

    let only_keys = SummaryOptions {
        kinds: vec![ItemKind::Key],
        ..Default::default()
    };
    let (summary, _) = summarize("json/config-large.json", &only_keys);
    assert_eq!(summary.items.len(), 96);
    assert!(summary.items.iter().all(|i| i.kind == ItemKind::Key));

    // An object has no elements, so asking for them yields nothing rather than
    // silently returning the keys.
    let only_elements = SummaryOptions {
        kinds: vec![ItemKind::Element],
        ..Default::default()
    };
    let (summary, _) = summarize("json/config-large.json", &only_elements);
    assert!(summary.items.is_empty());
}

/// `-o json` carries the metadata and the spans, which is what a consumer reads.
#[test]
fn json_output_carries_the_metadata_and_spans() {
    let (summary, source) = summarize_default("json/events.jsonl");
    let v = json(&summary, &source);
    assert_eq!(v["format"], "json");
    assert_eq!(v["metadata"]["shape"], "jsonl");
    assert_eq!(v["metadata"]["records"], "400");
    assert_eq!(v["metadata"]["record_key_count"], "7");
    assert_eq!(v["items"][0]["kind"], "key");
    assert_eq!(v["items"][0]["label"], "ts");
    let start = v["items"][0]["bytes"][0].as_u64().unwrap() as usize;
    let end = v["items"][0]["bytes"][1].as_u64().unwrap() as usize;
    let bytes = fixture_bytes("json/events.jsonl");
    assert!(bytes[start..end].starts_with(b"{\"ts\""));
}

/// `--no-noise` has nothing to drop here, and dropping keys would answer the
/// question wrongly. The flag is honoured by every other format, so the contract
/// has to be stated for this one rather than left to be discovered.
#[test]
fn no_noise_drops_nothing() {
    let quiet = SummaryOptions {
        include_noise: false,
        ..Default::default()
    };
    let (full, _) = summarize_default("json/config-large.json");
    let (filtered, _) = summarize_as("json", "json/config-large.json", &quiet);
    assert_eq!(filtered.items.len(), full.items.len());
}

// ------------------------------------------------------- the fallbacks

/// An extension-less file that is a JSON document is claimed by content, and one
/// that only *looks* like JSON is not.
#[test]
fn extensionless_json_is_detected_by_content() {
    let (summary, _) = summarize_bytes("payload", br#"{"a": 1, "b": [1, 2]}"#);
    assert_eq!(summary.format, "json");
    assert_eq!(keys(&summary), vec!["a", "b"]);
}

/// A `.json` file with several top-level values is JSONL with the wrong name,
/// and is summarized as records rather than reported as a syntax error.
#[test]
fn a_misnamed_jsonl_file_reports_records() {
    let (summary, _) = summarize_bytes("multi.json", b"{\"a\": 1}\n{\"a\": 2}\n{\"a\": 3}\n");
    assert_eq!(meta(&summary, "shape"), "jsonl");
    assert_eq!(meta(&summary, "records"), "3");
    assert_eq!(meta(&summary, "valid_json"), "true");
}

/// A `.json` whose content is not JSON at all still gets an answer: it is a file
/// with a syntax error, not a file the tool declined to read.
#[test]
fn a_json_file_of_prose_is_an_invalid_json_report() {
    let (summary, _) = summarize_bytes("notjson.json", b"this is not JSON at all\n");
    assert_eq!(summary.format, "json");
    assert_eq!(meta(&summary, "valid_json"), "false");
    assert!(summary.metadata.contains_key("json_error"));
}

// ---------------------------------------------------------------- spans

/// Every item's span is a real region, no two partially overlap, and the
/// crate-wide invariants hold on the JSON fixtures specifically.
#[test]
fn spans_obey_the_shared_invariants() {
    for fixture in ["json/config-large.json", "json/events.jsonl"] {
        let (summary, source) = summarize_default(fixture);
        let bytes = fixture_bytes(fixture);
        for item in &summary.items {
            assert!(item.span.end <= bytes.len(), "{fixture}: {} out of range", item.label);
            assert!(!item.span.is_empty(), "{fixture}: {} is empty", item.label);
            assert_eq!(
                source.line_of(item.span.start),
                item.first_line,
                "{fixture}: {} starts on the wrong line",
                item.label
            );
        }
        for (i, a) in summary.items.iter().enumerate() {
            for b in summary.items.iter().skip(i + 1) {
                let overlaps = a.span.start < b.span.end && b.span.start < a.span.end;
                assert!(
                    !overlaps,
                    "{fixture}: {} and {} overlap; JSON items are siblings",
                    a.label, b.label
                );
            }
        }
    }
}

/// The fields of one JSONL record partition the record: together they cover it
/// from the opening brace to the line's end, and no bytes fall between them.
///
/// This is the property the line-shaped formats get for free and JSONL has to
/// earn, because a record's fields share a line by construction.
#[test]
fn the_fields_of_a_record_partition_its_line() {
    let (summary, source) = summarize_default("json/events.jsonl");
    let line_end = source.line_end(1);
    let mut spans: Vec<(usize, usize)> = summary
        .items
        .iter()
        .filter(|i| i.first_line == 1)
        .map(|i| (i.span.start, i.span.end.min(line_end)))
        .collect();
    spans.sort_unstable();
    assert_eq!(spans.len(), 4, "record 1 has four fields: {spans:?}");
    assert_eq!(spans[0].0, source.line_start(1), "the record's `{{` is unowned");
    for pair in spans.windows(2) {
        assert_eq!(pair[0].1, pair[1].0, "a gap between two fields: {pair:?}");
    }
    assert_eq!(spans[3].1, line_end, "the record's end is unowned");
}

// ------------------------------------------------------------- summary

/// Summarizing the same bytes twice gives the same answer, because `docs/
/// requirements` calls for diffing two summaries.
#[test]
fn summarization_is_deterministic() {
    for fixture in ["json/config-large.json", "json/events.jsonl"] {
        let a = summarize_default(fixture).0;
        let b = summarize_default(fixture).0;
        assert_eq!(outline(&a), outline(&b), "{fixture}");
    }
}
