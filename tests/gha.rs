//! GitHub Actions summarizers: the three document shapes (run log, job log,
//! step output) and the tree they produce — job → failing step → diagnostic.

mod common;

use common::*;

/// A run log is detected as `gha`, not flattened into `ci-log` line noise.
///
/// The distinction matters: the generic summarizer leads with "Operating System"
/// and reports `Process completed with exit code 2` as the error, while the run
/// summarizer names the job, the step and the real failure.
#[test]
fn run_log_is_detected_as_gha() {
    let (summary, _) = summarize_default("gha/run.log");
    assert_eq!(summary.format, "gha");
    assert_eq!(
        summary.metadata.get("record").map(String::as_str),
        Some("run")
    );
    assert_eq!(
        summary.metadata.get("jobs_total").map(String::as_str),
        Some("3")
    );
    assert_eq!(
        summary.metadata.get("jobs_failed").map(String::as_str),
        Some("2")
    );
    assert_eq!(
        summary.metadata.get("conclusion").map(String::as_str),
        Some("failure")
    );
}

/// The summary is a tree: run header, then each job, then its failing steps and
/// the diagnostics they produced. A reader can stop at the first diagnostic and
/// already know which job and step broke.
#[test]
fn run_log_produces_a_job_step_diagnostic_tree() {
    let (summary, _) = summarize_default("gha/run.log");
    let kinds: Vec<&str> = summary.items.iter().map(|i| i.kind.as_str()).collect();

    assert_eq!(kinds.first(), Some(&"section"), "the run header leads");
    assert!(kinds.contains(&"job"), "jobs are items: {kinds:?}");
    assert!(
        kinds.contains(&"step"),
        "failing steps are items: {kinds:?}"
    );
    assert!(
        kinds.contains(&"failure"),
        "heuristic failures are items: {kinds:?}"
    );

    // The first failing job is followed immediately by its step.
    let job_at = summary
        .items
        .iter()
        .position(|i| i.kind.as_str() == "job" && i.label.contains("aarch64-darwin"))
        .expect("the first failing job");
    let step_at = summary
        .items
        .iter()
        .position(|i| i.kind.as_str() == "step")
        .expect("a step");
    assert!(
        step_at > job_at,
        "the step must follow its job in narrative order"
    );
}

/// Job names that GitHub renders as `Parent / Child` are de-duplicated when both
/// halves are identical, so the label reads as one job rather than two.
#[test]
fn matrix_job_names_are_deduplicated() {
    let (summary, _) = summarize_default("gha/run.log");
    let jobs = labels_of(&summary, "job");
    assert!(
        jobs.iter().any(|j| j == "Gate (aarch64-darwin) — FAILURE"),
        "the `A / A` matrix name collapses to `A`: {jobs:?}"
    );
    for job in &jobs {
        assert!(
            !job.contains(" / ")
                || job
                    .split(" / ")
                    .collect::<Vec<_>>()
                    .windows(2)
                    .all(|w| w[0] != w[1]),
            "a duplicated matrix name survived: {job:?}"
        );
    }
}

/// Every diagnostic is attributed to a job and a step through `extras`, which is
/// what makes the summary navigable rather than a prettier line stream.
#[test]
fn diagnostics_carry_job_and_step_attribution() {
    let (summary, _) = summarize_default("gha/run.log");
    let drift = summary
        .items
        .iter()
        .find(|i| i.kind.as_str() == "failure" && i.label.starts_with("drift:"))
        .expect("the drift failure");

    assert_eq!(
        drift.extras.get("job").map(String::as_str),
        Some("Gate (aarch64-darwin)")
    );
    assert_eq!(
        drift.extras.get("job_number").map(String::as_str),
        Some("1")
    );
    assert_eq!(
        drift.extras.get("step").map(String::as_str),
        Some("make check-agents")
    );
    assert_eq!(
        drift.extras.get("origin").map(String::as_str),
        Some("heuristic"),
        "a `DRIFT:` line is a heuristic detection, not a GitHub annotation"
    );
}

/// The single most useful sentence about why the run failed is reported at the
/// top level, and it is the real failure rather than `Process completed with
/// exit code N`.
#[test]
fn failure_reason_is_the_real_failure() {
    let (summary, _) = summarize_default("gha/run.log");
    let reason = summary
        .metadata
        .get("failure_reason")
        .expect("failure_reason is reported");
    assert!(
        reason.contains("drift"),
        "failure_reason should name the actual problem, got {reason:?}"
    );
    assert!(
        !reason.contains("Process completed with exit code"),
        "an exit marker repeats no information and must never be the failure reason"
    );
}

/// A single job's log is its own shape: `gha-job`, structured by step groups with
/// no run header and no job list.
#[test]
fn job_log_is_detected_as_its_own_shape() {
    let (summary, _) = summarize_default("gha/job-log.log");
    assert_eq!(summary.format, "gha-job");
    assert_eq!(
        summary.metadata.get("record").map(String::as_str),
        Some("job-log")
    );
    assert_eq!(
        summary.metadata.get("steps_total").map(String::as_str),
        Some("2")
    );
    assert_eq!(
        summary.metadata.get("steps_failed").map(String::as_str),
        Some("1")
    );
}

/// In a job log the step group is the ancestor: the failing step is reported,
/// then the diagnostics printed inside it.
#[test]
fn job_log_reports_the_failing_step_then_its_diagnostics() {
    let (summary, _) = summarize_default("gha/job-log.log");
    let kinds: Vec<&str> = summary.items.iter().map(|i| i.kind.as_str()).collect();
    assert_eq!(
        kinds,
        vec!["step", "failure", "failure", "error"],
        "the failing step, then what it printed"
    );
    assert_eq!(
        summary.items[0].extras.get("status").map(String::as_str),
        Some("failed")
    );
    assert_eq!(
        summary.items[0].label, "make check-agents",
        "the `Run ` prefix is stripped from the step group name"
    );
}

/// `make: *** [Makefile:35: check-agents] Error 1` becomes a readable failure
/// naming the target and the exit code, not the raw make syntax.
#[test]
fn make_errors_are_summarised() {
    let (summary, _) = summarize_default("gha/run.log");
    let make = summary
        .items
        .iter()
        .find(|i| i.label.starts_with("make failed:"))
        .expect("the make failure");
    assert_eq!(
        make.label, "make failed: check-agents (exit 1)",
        "the bracket's `Makefile:35:` prefix is reduced to the target name"
    );
}

/// `known drift: ...` is informational output, not a failure: only the
/// unqualified `DRIFT:` marker starts a failure. Misreading the lowercase form
/// would report a passing check as broken.
#[test]
fn known_drift_is_not_a_failure() {
    let (summary, _) = summarize_default("gha/run.log");
    assert!(
        !summary
            .items
            .iter()
            .any(|i| i.label.to_lowercase().starts_with("known drift")),
        "`known drift: x` is informational output"
    );
}

/// The `##[error]` annotation is kept as an error so the reader can see GitHub's
/// own verdict, but it is marked as an exit marker — the flag that stops it from
/// being chosen as the failure reason.
#[test]
fn exit_marker_annotations_are_flagged() {
    let (summary, _) = summarize_default("gha/run.log");
    let marker = summary
        .items
        .iter()
        .find(|i| i.label == "Process completed with exit code 2.")
        .expect("the exit marker annotation");
    assert_eq!(marker.kind.as_str(), "error");
    assert_eq!(
        marker.extras.get("kind").map(String::as_str),
        Some("exit-marker"),
        "the annotation must be flagged so it is never the failure reason"
    );
}

/// `##[warning]` annotations become warnings, not errors.
#[test]
fn warning_annotations_become_warnings() {
    let (summary, _) = summarize_default("gha/run.log");
    let warning = summary
        .items
        .iter()
        .find(|i| i.label.contains("Node.js 20 is deprecated"))
        .expect("the deprecation warning");
    assert_eq!(warning.kind.as_str(), "warning");
    assert_eq!(warning.severity.map(|s| s.as_str()), Some("warning"));
}

/// `--failures-only` keeps the job → step → diagnostic path and drops the
/// passing steps, the job-log bodies and the run header.
#[test]
fn failures_only_keeps_the_path_to_the_failure() {
    use agent_reader::summarize::SummaryOptions;

    let (base, _) = summarize_default("gha/run.log");
    let opts = SummaryOptions {
        failures_only: true,
        ..Default::default()
    };
    let (mut filtered, _) = summarize("gha/run.log", &opts);
    opts.apply_filters(&mut filtered);

    assert!(
        filtered.items.len() < base.items.len(),
        "--failures-only must drop something: {} vs {}",
        filtered.items.len(),
        base.items.len()
    );
    assert!(
        filtered.items.iter().any(|i| i.kind.as_str() == "step"),
        "the failing step is the `which step broke` half of the answer"
    );
    assert!(
        !filtered
            .items
            .iter()
            .any(|i| i.label.starts_with("JOB LOG:")),
        "the job-log body is dropped"
    );
    assert!(
        !filtered
            .items
            .iter()
            .any(|i| i.extras.get("record").map(String::as_str) == Some("run")),
        "the run header is dropped"
    );
}

/// A step output file with `##[group]` markers but no job list is *not* a run
/// log, and must not be treated as one.
#[test]
fn ambiguous_step_output_is_not_mistaken_for_a_run_log() {
    let (summary, _) = summarize_default("ci/actions-style.log");
    assert_eq!(
        summary.format, "ci-log",
        "no run header and no job list means this is plain step output"
    );
}
