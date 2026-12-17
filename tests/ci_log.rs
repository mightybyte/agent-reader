//! CI / build log summarizer: errors, warnings, test failures, structural
//! sections, and the two things that make log scanners unreliable — ANSI
//! escapes and severity that appears inside quoted prose.

mod common;

use common::*;

/// rustc diagnostics are recognised in their canonical shape: a `file:line:col:`
/// location, a severity, an optional `[CODE]`, and the message. The span then
/// covers the code frame under the diagnostic, because that is where the detail
/// lives.
#[test]
fn rustc_errors_and_warnings_are_found() {
    let (summary, source) = summarize_default("ci/cargo-test.log");
    assert_eq!(summary.format, "ci-log");

    let error = summary
        .items
        .iter()
        .find(|i| i.label == "mismatched types")
        .expect("the E0308 error");
    assert_eq!(error.kind.as_str(), "error");
    assert_eq!(error.severity.map(|s| s.as_str()), Some("error"));
    assert_eq!(
        error.extras.get("code").map(String::as_str),
        Some("E0308"),
        "the diagnostic code is captured"
    );
    // rustc puts the location on the *next* line (` --> src/main.rs:12:18`),
    // not in the diagnostic head, so `extras.file` is absent here; that gap is
    // pinned by `rustc_arrow_location_is_captured`.

    let text = source.slice(error.span);
    assert!(
        text.starts_with("error[E0308]: mismatched types"),
        "span must start at the diagnostic line: {text:?}"
    );
    assert!(
        text.contains("12 |     let x: u32 = \"hi\";"),
        "span must extend over the rustc code frame: {text:?}"
    );

    let warning = summary
        .items
        .iter()
        .find(|i| i.label.starts_with("unused variable"))
        .expect("the unused-variable warning");
    assert_eq!(warning.kind.as_str(), "warning");
    assert_eq!(warning.severity.map(|s| s.as_str()), Some("warning"));
}

/// **Known defect — rustc's location line is not captured.**
///
/// rustc writes `error[E0308]: message` and then ` --> src/main.rs:12:18` on the
/// following line. The span correctly extends over that line, but
/// `extras.file` / `extras.log_location` are only populated from a location in
/// the diagnostic head, so the one field a caller would use to jump to the
/// source is missing for every rustc (and gcc/clang `-->`) diagnostic.
#[ignore = "defect: rustc --> location line is not captured in extras"]
#[test]
fn rustc_arrow_location_is_captured() {
    let (summary, _) = summarize_default("ci/cargo-test.log");
    let error = summary
        .items
        .iter()
        .find(|i| i.label == "mismatched types")
        .expect("the E0308 error");
    assert_eq!(
        error.extras.get("file").map(String::as_str),
        Some("src/main.rs"),
        "the ` --> src/main.rs:12:18` line names the failing file"
    );
}

/// A test failure is reported as a `failure`, not folded into a generic error,
/// so a caller can count broken builds and broken tests separately.
#[test]
fn test_failures_are_a_distinct_kind() {
    let (summary, _) = summarize_default("ci/build.log");
    let failure = summary
        .items
        .iter()
        .find(|i| i.label.starts_with("FAILED tests/test_api.py"))
        .expect("the pytest failure");
    assert_eq!(failure.kind.as_str(), "failure");
    assert_eq!(
        failure.label, "FAILED tests/test_api.py::test_status - AssertionError: 500 != 200",
        "a pytest failure keeps its test name and message"
    );
}

/// GHC diagnostics keep their `file:line:col:` location in extras.
///
/// # Known defect
///
/// **Fails: the location is dropped, and a diagnostic whose message is on the
/// next line is missed entirely.** `parse_diagnostic`'s regex requires a
/// non-empty message on the severity line, so GHC's canonical 9.4+ output —
///
/// ```text
/// src/Foo.hs:12:3: error: [GHC-88464]
///     Variable not in scope: x
/// ```
///
/// — matches nothing and produces zero items, even though the very same
/// diagnostic written on one line is found. The continuation-line machinery
/// exists (`continuation_end`, `looks_like_trace`) but is never reached because
/// the head line itself fails to parse. A warning with `[-Wunused-imports]` and
/// its text on the next line is dropped the same way, which is why
/// `build.log` reports `warnings=0`.
#[ignore = "defect: GHC multi-line diagnostics and their file:line location are dropped"]
#[test]
fn ghc_diagnostics_are_recognised() {
    let (summary, _) = summarize_default("ci/build.log");
    let any = summary.items.iter().any(|i| {
        i.kind.as_str() == "error"
            && i.extras.get("file").map(String::as_str) == Some("tests/ServerSpec.hs")
    });
    assert!(
        any,
        "a GHC diagnostic with a file:line:col location must be reported; got {:?}",
        summary
            .items
            .iter()
            .map(|i| (&i.label, i.extras.get("file")))
            .collect::<Vec<_>>()
    );
}

/// A GHC diagnostic written on a single line *is* found, which isolates the
/// defect above to the multi-line shape rather than to GHC support generally.
#[test]
fn single_line_ghc_diagnostic_is_found() {
    let (summary, _) = summarize_default("ci/cargo-test.log");
    assert!(
        !summary.items.is_empty(),
        "sanity: this fixture is not empty"
    );
    // Same code path, message on the same line: this one works.
    let source =
        agent_reader::Source::from_text("src/Foo.hs:12:3: error: Variable not in scope: x\n");
    let s = agent_reader::summarize::by_name("ci-log")
        .unwrap()
        .summarize(&source, &Default::default());
    assert_eq!(
        s.items.len(),
        1,
        "{:?}",
        s.items.iter().map(|i| &i.label).collect::<Vec<_>>()
    );
    assert_eq!(s.items[0].label, "Variable not in scope: x");
}

/// Timestamped `##[group]` / `##[error]` step output falls back to the generic
/// summarizer, and the group names become structural sections.
#[test]
fn actions_style_step_output_falls_back_to_ci_log() {
    let (summary, _) = summarize_default("ci/actions-style.log");
    assert_eq!(summary.format, "ci-log");
    assert_eq!(
        labels_of(&summary, "section"),
        vec![
            "Run cabal build all",
            "executable agent-reader",
            "Run cabal test"
        ],
        "step groups and cabal build lines are structural sections"
    );
    assert!(
        summary
            .items
            .iter()
            .any(|i| i.label == "Process completed with exit code 1."),
        "the workflow command's message is an error item"
    );
}

/// **ANSI escapes must not defeat matching.**
///
/// The classic failure: an escape sequence wedges itself between `FAILED` and
/// the test name and every pattern silently stops matching. Matching runs on a
/// stripped copy; spans still address the original bytes.
#[test]
fn ansi_escapes_do_not_hide_diagnostics() {
    let (summary, _source) = summarize_default("ci/ansi.log");
    assert!(
        !summary.items.is_empty(),
        "a coloured log must not summarize to nothing"
    );

    let failure = summary
        .items
        .iter()
        .find(|i| i.kind.as_str() == "failure")
        .expect("the ANSI-coloured FAILED line");
    assert!(
        failure.label.contains("tests/test_x.py::test_y"),
        "got {:?}",
        failure.label
    );
    // The label is stripped for display…
    assert!(!failure.label.contains('\u{1b}'), "{:?}", failure.label);
    // …but the span still covers the original, escaped bytes.
    let raw = &fixture_bytes("ci/ansi.log")[failure.span.start..failure.span.end];
    assert!(
        raw.contains(&0x1b),
        "the span must address the original escaped bytes, got {:?}",
        String::from_utf8_lossy(raw)
    );
}

/// Severity that is *declared* beats severity guessed from prose. katip and
/// logfmt both say their level explicitly.
#[test]
fn structured_log_levels_are_recognised() {
    let (summary, _) = summarize_default("ci/structured.log");
    let labels: Vec<(&str, &str)> = summary
        .items
        .iter()
        .map(|i| (i.kind.as_str(), i.label.as_str()))
        .collect();

    assert!(
        labels
            .iter()
            .any(|(k, l)| *k == "error" && l.contains("writer daemon died")),
        "katip's `[Error]` bracket must produce an error: {labels:?}"
    );
    assert!(
        labels
            .iter()
            .any(|(k, l)| *k == "warning" && l.contains("slow query")),
        "katip's `[Warning]` bracket must produce a warning: {labels:?}"
    );
    assert!(
        labels
            .iter()
            .any(|(k, l)| *k == "error" && l.contains("connection refused")),
        "logfmt's `level=error` must produce an error: {labels:?}"
    );
}

/// An `[Error]` or `No such file or directory` that appears **inside quoted
/// prose** is not a build failure. Treating it as one turns a log full of commit
/// messages into hundreds of fake errors — a bug `docs/design.md` records as fixed.
#[test]
fn quoted_errors_are_not_diagnostics() {
    let (summary, _) = summarize_default("ci/quoted.log");
    assert_eq!(
        summary.items.len(),
        1,
        "only the real katip error qualifies, got {:?}",
        summary
            .items
            .iter()
            .map(|i| (&i.kind, &i.label))
            .collect::<Vec<_>>()
    );
    assert_eq!(summary.items[0].label, "the real failure");
}

/// Identical diagnostics are collapsed into one item carrying an occurrence
/// count and the distinct files, instead of 200 copies of one line. Nothing is
/// lost: every repeat span is preserved.
#[test]
fn duplicate_diagnostics_are_deduplicated_with_counts() {
    let (summary, source) = summarize_default("ci/dedup.log");

    let shared = summary
        .items
        .iter()
        .find(|i| i.label == "Variable not in scope: sharedHelper")
        .expect("the deduplicated error");
    assert_eq!(shared.occurrences, 4, "four identical lines");
    assert_eq!(
        shared.repeats.len(),
        3,
        "three repeats beyond the primary span"
    );
    assert_eq!(
        shared.extras.get("files").map(String::as_str),
        Some("4"),
        "four distinct source files"
    );

    // Every repeat span must extract to the same message.
    for span in &shared.repeats {
        assert!(
            source
                .slice(*span)
                .contains("Variable not in scope: sharedHelper"),
            "a repeat span does not cover the repeated message: {:?}",
            source.slice(*span)
        );
    }

    // `unique_errors` counts distinct messages; `errors` counts occurrences.
    assert_eq!(
        summary.metadata.get("unique_errors").map(String::as_str),
        Some("2")
    );
    assert_eq!(
        summary.metadata.get("errors").map(String::as_str),
        Some("5")
    );
}

/// A failure summary line is a `note` (informational), not an error: it reports
/// the tally, and repeating it as an error would double-count the run.
#[test]
fn summary_lines_are_notes_not_errors() {
    let (summary, _) = summarize_default("ci/build.log");
    let note = summary
        .items
        .iter()
        .find(|i| i.label.starts_with("test result:"))
        .expect("the test result line");
    assert_eq!(note.kind.as_str(), "note");
    assert_eq!(note.severity.map(|s| s.as_str()), Some("info"));
}

/// Log kind is detected from content and reported as metadata, so a caller can
/// tell a cabal log from a cargo one without re-reading the file.
#[test]
fn log_kind_is_reported() {
    for (fixture, expected) in [
        ("ci/build.log", "cabal"),
        ("ci/cargo-test.log", "cargo-test"),
    ] {
        let (summary, _) = summarize_default(fixture);
        assert_eq!(
            summary.metadata.get("log_kind").map(String::as_str),
            Some(expected),
            "{fixture}"
        );
    }
}

/// A bare `KeyError: ...` traceback tail is surfaced as an error.
///
/// # Known defect
///
/// **Fails: a Python traceback produces no items at all.** The module header
/// claims it "Understands ... Python tracebacks", and `detect_log_kind` returns
/// `"python"` for a file containing `Traceback (most recent call last)`, but no
/// pattern ever matches the traceback's terminating exception line
/// (`KeyError: 42`), which is the only line carrying the actual message. So a
/// pure traceback log summarizes to zero items — the exact "no items when there
/// is a failure" answer a tool built on this summarizer may not give.
#[ignore = "defect: Python traceback exception lines produce no items"]
#[test]
fn python_traceback_tail_is_surfaced() {
    let (summary, _) = summarize_default("ci/build.log");
    assert!(
        summary.items.iter().any(|i| i.label.contains("KeyError")),
        "a KeyError from a traceback should surface; got {:?}",
        summary.items.iter().map(|i| &i.label).collect::<Vec<_>>()
    );
}

/// Errors come first when there is any error: the summarizer's promise is that a
/// caller can stop reading after the first few items.
#[test]
fn errors_are_ordered_first() {
    let (summary, _) = summarize_default("ci/build.log");
    let kinds: Vec<&str> = summary.items.iter().map(|i| i.kind.as_str()).collect();
    let first_other = kinds
        .iter()
        .position(|k| *k != "error" && *k != "failure")
        .unwrap_or(kinds.len());
    assert!(
        !kinds[first_other..]
            .iter()
            .any(|k| *k == "error" || *k == "failure"),
        "every error and failure must precede every other kind, got {kinds:?}"
    );
}

/// `--failures-only` on a flat log keeps diagnostics and drops the structure
/// that would otherwise lead to them.
#[test]
fn failures_only_drops_structure_from_a_flat_log() {
    use agent_reader::summarize::SummaryOptions;

    let (base, _) = summarize_default("ci/build.log");
    let opts = SummaryOptions {
        failures_only: true,
        ..Default::default()
    };
    let (mut filtered, _) = summarize("ci/build.log", &opts);
    opts.apply_filters(&mut filtered);

    assert!(
        filtered
            .items
            .iter()
            .all(|i| matches!(i.kind.as_str(), "error" | "warning" | "failure")),
        "--failures-only must leave only diagnostics, got {:?}",
        filtered
            .items
            .iter()
            .map(|i| i.kind.as_str())
            .collect::<Vec<_>>()
    );
    assert!(
        filtered.items.len() < base.items.len(),
        "the flat log has notes and sections to drop"
    );
}

/// A `minimum severity` filter never lowers severity: `-s error` may hide
/// warnings but must not hide errors.
#[test]
fn severity_filter_keeps_errors() {
    use agent_reader::item::Severity;
    use agent_reader::summarize::SummaryOptions;

    let opts = SummaryOptions {
        min_severity: Some(Severity::Error),
        ..Default::default()
    };
    let (mut filtered, _) = summarize("ci/build.log", &opts);
    opts.apply_filters(&mut filtered);

    let errors = filtered
        .items
        .iter()
        .filter(|i| i.kind.as_str() == "error" || i.kind.as_str() == "failure")
        .count();
    assert!(errors > 0, "errors must survive an -s error filter");
    for item in &filtered.items {
        if let Some(sev) = item.severity {
            assert!(
                sev >= Severity::Error,
                "{} ({}) survived an error-only filter",
                item.label,
                sev.as_str()
            );
        }
    }
}
