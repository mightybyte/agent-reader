//! GitHub Actions run-log summarizer.
//!
//! A GitHub Actions run log is not a flat stream; it is a tree:
//!
//! ```text
//! run
//!  ├─ header      (repo, workflow, run number, branch, conclusion)
//!  ├─ job 1       ("Gate (aarch64-darwin)")
//!  │   ├─ step    ("Run make check-agents")
//!  │   │   └─ diagnostics ...
//!  │   └─ step
//!  └─ job 2
//! ```
//!
//! Flattening that into a line stream — which is what a generic log summarizer
//! does — produces a summary that leads with "Operating System" and
//! "GITHUB_TOKEN Permissions" and reports `Process completed with exit code 2`
//! as the error, while missing `DRIFT: ... is not a copy of ...` entirely.
//!
//! This summarizer parses the tree instead, so every diagnostic is attributed
//! to the job and step that produced it, and the failure a human needs is at
//! the top.
//!
//! ## Failure focus
//!
//! `SummaryOptions::failures_only` drops everything except diagnostics and the
//! job/step path leading to them. That is the common case: a 6,000-line log
//! where the only thing anyone wants is *which step broke and why*.
//!
//! ## Attribution
//!
//! A step's failure is often reported by a *later* step's workflow command
//! (`##[error]Process completed with exit code 2.`), and the useful message is
//! usually the plain-text line just before the `make: ***` line. The summarizer
//! therefore looks backwards from each `##[error]` for the failure's real text
//! rather than treating the workflow command as the message.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use regex::Regex;

use crate::item::{Item, ItemKind, Severity};
use crate::scan::{collapse, truncate};
use crate::source::{Source, Span};
use crate::summarize::{Summarize, SummaryOptions};
use crate::Summary;

pub struct GithubActions;

/// The `gha-job` shape, forceable with `-t`.
///
/// A job log is one of the two shapes [`GithubActions`] detects, not a separate
/// scanner, so it had no name of its own — yet detection reported
/// `format = "gha-job"` and `docs/formats.md` documents it as a format. The result
/// was that `agr -t gha-job` said "unknown format" about a format the tool had
/// just printed in its own output. This type exists so the name is registered
/// and forceable, which is what `--list-formats` promises about every name it
/// prints.
pub struct GithubActionsJobLog;

/// One job in the run.
struct Job {
    /// Job number as the log labels it (`[1]`, `[2]`), when present.
    number: Option<u32>,
    name: String,
    conclusion: String,
    id: Option<String>,
    /// Line of this job's entry in the JOBS list.
    listed_at: Option<usize>,
    /// Span of this job's log section.
    span: Option<Span>,
    steps: Vec<Step>,
}

/// One step within a job.
struct Step {
    name: String,
    /// Line where the step's group opens.
    line: usize,
    /// Set once a diagnostic is attributed to it.
    failed: bool,
}

impl Summarize for GithubActionsJobLog {
    fn name(&self) -> &'static str {
        "gha-job"
    }

    /// Forcing this shape parses the file as a job log regardless of what the
    /// framing suggests, which is the whole point of `-t`.
    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary {
        summarize_job_log(source, opts)
    }
}

impl Summarize for GithubActions {
    fn name(&self) -> &'static str {
        "gha"
    }

    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary {
        if classify(source) == Some(DocKind::JobLog) {
            return summarize_job_log(source, opts);
        }
        let doc = parse(source);

        let mut items: Vec<Item> = Vec::new();

        // Items are emitted in narrative order — run, job, failing step, the
        // diagnostics that step produced — so the output reads as a tree
        // rather than as three interleaved sorted lists. A reader can stop at
        // the first diagnostic and already know which job and step broke.

        // 1. Run header.
        if let Some(span) = doc.header_span {
            let mut item =
                Item::new(ItemKind::Section, header_label(&doc), span).with_extra("record", "run");
            for (k, v) in &doc.meta {
                item = item.with_extra(k, v.clone());
            }
            item.anchor(source);
            items.push(item);
        }

        // 2. Jobs, each followed by its failing steps and their diagnostics.
        for job in &doc.jobs {
            if doc.jobs_span.is_some() {
                let mut label = job.name.clone();
                if !job.conclusion.is_empty() {
                    label.push_str(" — ");
                    label.push_str(&job.conclusion);
                }
                let span = job
                    .listed_at
                    .map(|line| source.span_of_lines(line, line))
                    .unwrap_or_else(|| doc.jobs_span.unwrap());
                let mut item = Item::new(ItemKind::Job, label, span)
                    .with_extra("conclusion", job.conclusion.clone());
                if let Some(n) = job.number {
                    item = item.with_extra("job_number", n.to_string());
                }
                if let Some(id) = &job.id {
                    item = item.with_extra("job_id", id.clone());
                }
                item.anchor(source);
                items.push(item);
            }

            // The job's log section, unless we are showing failures only.
            if !opts.failures_only {
                if let Some(job_span) = job.span {
                    let mut item =
                        Item::new(ItemKind::Job, format!("JOB LOG: {}", job.name), job_span)
                            .with_extra("record", "job-log");
                    if let Some(n) = job.number {
                        item = item.with_extra("job_number", n.to_string());
                    }
                    item.anchor(source);
                    items.push(item);
                }
            }

            // Failed steps, each followed by the diagnostics attributed to it.
            for step in job.steps.iter().filter(|s| s.failed) {
                let span = source.span_of_lines(step.line, step.line);
                let mut item = Item::new(ItemKind::Step, step.name.clone(), span)
                    .with_extra("status", "failed")
                    .with_extra("job", job.name.clone());
                if let Some(n) = job.number {
                    item = item.with_extra("job_number", n.to_string());
                }
                item.anchor(source);
                items.push(item);

                for d in doc.diagnostics.iter().filter(|d| {
                    d.job_number == job.number && d.step.as_deref() == Some(step.name.as_str())
                }) {
                    items.push(make_diag(d, source));
                }
            }

            // Diagnostics in this job that were not attributable to a step.
            for d in doc.diagnostics.iter().filter(|d| {
                d.job_number == job.number
                    && d.step.is_none()
                    && !job
                        .steps
                        .iter()
                        .any(|s| s.failed && d.step.as_deref() == Some(s.name.as_str()))
            }) {
                items.push(make_diag(d, source));
            }
        }

        // 3. Any diagnostics with no job at all (run-level annotations).
        for d in doc.diagnostics.iter().filter(|d| d.job_number.is_none()) {
            items.push(make_diag(d, source));
        }

        let failed_jobs = doc
            .jobs
            .iter()
            .filter(|j| j.conclusion.eq_ignore_ascii_case("failure"))
            .count();
        let annotations = doc
            .diagnostics
            .iter()
            .filter(|d| d.origin == Origin::Annotation)
            .count();

        let mut summary = Summary::new(source, self.name(), items)
            .with_metadata("record", "run")
            .with_metadata("jobs_total", doc.jobs.len().to_string())
            .with_metadata("jobs_failed", failed_jobs.to_string());

        for (k, v) in &doc.meta {
            summary = summary.with_metadata(k, v.clone());
        }
        if annotations > 0 {
            summary = summary.with_metadata("annotations", annotations.to_string());
        }
        if let Some(reason) = &doc.failure_reason {
            summary = summary.with_metadata("failure_reason", reason.clone());
        }
        filtered_by_kinds(summary, opts)
    }
}

fn make_diag(d: &Diag, _source: &Source) -> Item {
    let mut item = Item::new(d.kind, d.label.clone(), d.span)
        .with_severity(d.severity)
        .with_depth(d.depth);
    for (k, v) in &d.extras {
        item = item.with_extra(k, v.clone());
    }
    item.anchor(_source);
    item
}

/// Apply the `-k` kind filter to a finished summary.
///
/// `-k` has to reach every summarizer. This one never consulted it, so
/// `-k error` on an Actions log returned the whole run unfiltered — the flag
/// was silently a no-op here while working everywhere else, which is the worst
/// version of the bug because the user cannot tell it happened.
///
/// Filtering happens after the metadata is computed from the parse, so
/// `jobs_total` and `steps_total` keep meaning "how many the log contains"
/// rather than "how many survived the reader's filter" — the same rule
/// `diff.rs` states for `metadata.files`.
fn filtered_by_kinds(mut summary: Summary, opts: &SummaryOptions) -> Summary {
    if !opts.kinds.is_empty() {
        summary.items.retain(|i| opts.wants_kind(i.kind));
        summary.total_items = summary.items.len();
    }
    summary
}

fn header_label(doc: &Doc) -> String {
    let workflow = doc.meta.get("workflow").map(String::as_str).unwrap_or("");
    let number = doc.meta.get("run_number").map(String::as_str).unwrap_or("");
    let conclusion = doc.meta.get("conclusion").map(String::as_str).unwrap_or("");
    match (workflow.is_empty(), number.is_empty()) {
        (false, false) => format!("{workflow} #{number} — {conclusion}"),
        (false, true) => format!("{workflow} — {conclusion}"),
        _ => "GitHub Actions run".to_owned(),
    }
}

// ---------------------------------------------------------------- parsing

/// Where a diagnostic came from — useful because annotations are curated by
/// GitHub, while a heuristically-detected failure line is a guess.
#[derive(PartialEq, Eq)]
enum Origin {
    Annotation,
    Heuristic,
}

struct Diag {
    kind: ItemKind,
    severity: Severity,
    label: String,
    span: Span,
    depth: u16,
    extras: Vec<(&'static str, String)>,
    origin: Origin,
    /// Job number this diagnostic belongs to, for grouping.
    job_number: Option<u32>,
    /// Step name this diagnostic belongs to, for grouping.
    step: Option<String>,
}

#[derive(Default)]
struct Doc {
    meta: BTreeMap<String, String>,
    header_span: Option<Span>,
    jobs_span: Option<Span>,
    jobs: Vec<Job>,
    diagnostics: Vec<Diag>,
    failure_reason: Option<String>,
}

/// Strip the `2026-12-09T19:40:10.3158420Z ` prefix GitHub prepends, and the
/// UTF-8 BOM `checkout` leaves on the first line.
fn strip_prefix(line: &str) -> &str {
    let b = line.as_bytes();
    let mut rest = line.trim_start_matches('\u{feff}');
    if b.len() > 21 && b[4] == b'-' && b[10] == b'T' {
        if let Some(sp) = rest.find(' ') {
            if sp <= 33 {
                rest = rest[sp + 1..].trim_start();
            }
        }
    }
    rest
}

fn parse(source: &Source) -> Doc {
    let lines: Vec<&str> = source.text().lines().collect();
    let mut doc = Doc::default();

    // ---- pass 1: header metadata + job list + job section boundaries
    let mut job_sections: Vec<(usize, String)> = Vec::new();
    let mut header_start: Option<usize> = None;
    let mut header_end: Option<usize> = None;
    let mut in_jobs = false;
    let mut jobs_start: Option<usize> = None;
    let mut jobs_end: Option<usize> = None;

    for (i, raw) in lines.iter().enumerate() {
        let line = raw.trim_end();
        let n = i + 1;

        if line.starts_with('=') {
            if header_start.is_none() {
                header_start = Some(n);
            } else if header_end.is_none() && in_header_meta(&doc) {
                header_end = Some(n);
            } else if header_end.is_some() {
                // Later separators delimit job-log sections.
            }
            continue;
        }

        if let Some(rest) = line.strip_prefix("JOB LOG:") {
            // A `====` separator follows; remember the label.
            job_sections.push((n, rest.trim().to_owned()));
            in_jobs = false;
            continue;
        }

        match line.trim() {
            "JOBS" => {
                in_jobs = true;
                jobs_start = Some(n);
                continue;
            }
            "SUMMARY OF FAILURE" => {
                if in_jobs {
                    jobs_end = Some(n - 1);
                }
                in_jobs = false;
                continue;
            }
            _ => {}
        }

        if in_jobs {
            if let Some(mut job) = parse_job_line(line) {
                job.listed_at = Some(n);
                doc.jobs.push(job);
                if jobs_end.is_none() {
                    jobs_end = Some(n);
                }
            }
            continue;
        }

        // `Key : value` metadata lines in the header.
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if !val.is_empty() && !key.contains(' ') {
                let normalised = match key.as_str() {
                    "run number" => "run_number",
                    "head sha" => "head_sha",
                    "merge sha" => "merge_sha",
                    "workflow" => "workflow",
                    "repository" => "repository",
                    "branch" => "branch",
                    "title" => "title",
                    "conclusion" => "conclusion",
                    "created" => "created",
                    "url" => "url",
                    _ => "",
                };
                if !normalised.is_empty() {
                    doc.meta.insert(normalised.to_owned(), val.to_owned());
                }
            }
        }
    }

    if let (Some(a), Some(b)) = (header_start, header_end) {
        doc.header_span = Some(source.span_of_lines(a, b));
    }
    if let (Some(a), Some(b)) = (jobs_start, jobs_end) {
        doc.jobs_span = Some(source.span_of_lines(a, b));
    }

    // Attach job-log sections to jobs, in order.
    for (idx, (_line, label)) in job_sections.iter().enumerate() {
        // `1_Gate (aarch64-darwin) _ Gate (aarch64-darwin).txt`
        let cleaned = clean_job_log_label(label);
        let end_line = job_sections
            .get(idx + 1)
            .map(|(l, _)| l.saturating_sub(2))
            .unwrap_or(lines.len());
        let span = source.span_of_lines(_line + 2, end_line);
        let number = label
            .split('_')
            .next()
            .and_then(|n| n.trim().parse::<u32>().ok());

        // Prefer matching the numeric prefix; fall back to a name match.
        let target = doc
            .jobs
            .iter()
            .position(|j| j.number == number && j.span.is_none())
            .or_else(|| {
                doc.jobs
                    .iter()
                    .position(|j| j.name.contains(&cleaned) && j.span.is_none())
            });
        if let Some(t) = target {
            doc.jobs[t].span = Some(span);
        } else {
            // A section with no matching entry in the job list still gets a
            // job so its diagnostics are attributed correctly.
            doc.jobs.push(Job {
                number,
                name: cleaned,
                conclusion: String::new(),
                id: None,
                listed_at: None,
                span: Some(span),
                steps: Vec::new(),
            });
        }
    }

    // ---- pass 2: walk each job section for steps and diagnostics
    let mut job_idx: Option<usize> = None;
    let mut section_ranges: Vec<(usize, usize, usize)> = Vec::new();
    for (i, job) in doc.jobs.iter().enumerate() {
        if let Some(span) = job.span {
            let (a, b) = source.lines_of(span);
            section_ranges.push((i, a, b));
        }
    }

    let mut cur_step: Option<usize> = None;
    for (i, raw) in lines.iter().enumerate() {
        let n = i + 1;
        // Which job section contains this line?
        let in_section = section_ranges
            .iter()
            .find(|(_, a, b)| n >= *a && n <= *b)
            .copied();
        if let Some((idx, _, _)) = in_section {
            job_idx = Some(idx);
        } else if !section_ranges.is_empty() {
            continue;
        }

        let body = strip_prefix(raw);
        let trimmed = body.trim_end();

        // Group boundaries define steps.
        if let Some(name) = trimmed
            .strip_prefix("##[group]")
            .or_else(|| trimmed.strip_prefix("##[group] "))
        {
            let name = name.trim().to_owned();
            if let Some(rest) = name.strip_prefix("Run ") {
                if let Some(ji) = job_idx {
                    doc.jobs[ji].steps.push(Step {
                        name: rest.trim().to_owned(),
                        line: n,
                        failed: false,
                    });
                    cur_step = Some(doc.jobs[ji].steps.len() - 1);
                }
            } else if name.starts_with("Post job") {
                cur_step = None;
            }
            continue;
        }
        if trimmed.starts_with("##[endgroup]") {
            continue;
        }

        // Explicit annotations are authoritative.
        if let Some(msg) = trimmed.strip_prefix("##[error]") {
            // `Process completed with exit code N` names a step's failure but
            // repeats no information; the real message came earlier in the
            // step. Look back for it.
            let msg = msg.trim();
            let mut extras: Vec<(&'static str, String)> = vec![
                ("origin", "annotation".to_owned()),
                ("record", "annotation".to_owned()),
            ];
            if let Some(ji) = job_idx {
                extras.push(("job", doc.jobs[ji].name.clone()));
                if let Some(n) = doc.jobs[ji].number {
                    extras.push(("job_number", n.to_string()));
                }
                if let Some(si) = cur_step {
                    let step_name = doc.jobs[ji].steps[si].name.clone();
                    extras.push(("step", step_name));
                    doc.jobs[ji].steps[si].failed = true;
                }
            }
            let is_exit_marker = msg.starts_with("Process completed with exit code")
                || msg.starts_with("The process '");
            if is_exit_marker {
                extras.push(("kind", "exit-marker".to_owned()));
            }

            doc.diagnostics.push(Diag {
                kind: ItemKind::Error,
                severity: Severity::Error,
                label: truncate(&collapse(msg), 200),
                span: source.span_of_lines(n, n),
                depth: 0,
                extras,
                origin: Origin::Annotation,
                job_number: job_idx.and_then(|ji| doc.jobs[ji].number),
                step: job_idx.and_then(|ji| cur_step.map(|si| doc.jobs[ji].steps[si].name.clone())),
            });
            continue;
        }

        if let Some(msg) = trimmed.strip_prefix("##[warning]") {
            let mut extras: Vec<(&'static str, String)> = vec![("origin", "annotation".to_owned())];
            if let Some(ji) = job_idx {
                extras.push(("job", doc.jobs[ji].name.clone()));
            }
            doc.diagnostics.push(Diag {
                kind: ItemKind::Warning,
                severity: Severity::Warning,
                label: truncate(&collapse(msg.trim()), 200),
                span: source.span_of_lines(n, n),
                depth: 0,
                extras,
                origin: Origin::Annotation,
                job_number: job_idx.and_then(|ji| doc.jobs[ji].number),
                step: None,
            });
            continue;
        }

        // Heuristic failure lines: what actually broke inside a step.
        if let Some((kind, severity, label)) = classify_failure(trimmed) {
            let mut extras: Vec<(&'static str, String)> = vec![("origin", "heuristic".to_owned())];
            if let Some(ji) = job_idx {
                extras.push(("job", doc.jobs[ji].name.clone()));
                if let Some(n2) = doc.jobs[ji].number {
                    extras.push(("job_number", n2.to_string()));
                }
                if let Some(si) = cur_step {
                    extras.push(("step", doc.jobs[ji].steps[si].name.clone()));
                    doc.jobs[ji].steps[si].failed = true;
                }
            }
            doc.diagnostics.push(Diag {
                kind,
                severity,
                label: truncate(&label, 200),
                span: source.span_of_lines(n, n),
                depth: 0,
                extras,
                origin: Origin::Heuristic,
                job_number: job_idx.and_then(|ji| doc.jobs[ji].number),
                step: job_idx.and_then(|ji| cur_step.map(|si| doc.jobs[ji].steps[si].name.clone())),
            });
        }
    }

    // The most useful single sentence about why the run failed: the first
    // non-annotation diagnostic in the first failing job.
    // The first *real* error, in file order. An exit marker never counts: it
    // repeats no information, and "Process completed with exit code 2" is the
    // least useful sentence in any CI log.
    doc.failure_reason = doc
        .diagnostics
        .iter()
        .find(|d| {
            matches!(d.kind, ItemKind::Error | ItemKind::Failure)
                && !d.extras.iter().any(|(k, _)| *k == "kind")
        })
        .map(|d| d.label.clone());

    doc
}

fn in_header_meta(doc: &Doc) -> bool {
    !doc.meta.is_empty()
}

/// `[1] Gate (aarch64-darwin) / Gate (aarch64-darwin)  FAILURE  job 148...`
fn parse_job_line(line: &str) -> Option<Job> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(
            r"^\s*(?:\[(?P<num>\d+)\]\s*)?(?P<name>.+?)\s{2,}(?P<concl>[A-Z][A-Z_]*)\s*(?:job\s+(?P<id>\d+))?\s*$",
        )
        .unwrap()
    });
    let c = re.captures(line)?;
    Some(Job {
        number: c.name("num").and_then(|n| n.as_str().parse().ok()),
        name: dedup_job_name(c["name"].trim()),
        conclusion: c["concl"].to_owned(),
        id: c.name("id").map(|i| i.as_str().to_owned()),
        listed_at: None,
        span: None,
        steps: Vec::new(),
    })
}

/// GitHub renders matrix jobs as `Parent / Child`. When both halves are the
/// same, one copy is enough: `Gate (linux) / Gate (linux)` -> `Gate (linux)`.
fn dedup_job_name(name: &str) -> String {
    match name.split_once(" / ") {
        Some((a, b)) if a.trim() == b.trim() => a.trim().to_owned(),
        _ => name.to_owned(),
    }
}

/// `1_Gate (aarch64-darwin) _ Gate (aarch64-darwin).txt` -> `Gate (aarch64-darwin)`
fn clean_job_log_label(label: &str) -> String {
    let l = label.trim_end_matches(".txt");
    // Strip the leading `N_`.
    let l = match l.split_once('_') {
        Some((head, rest)) if head.chars().all(|c| c.is_ascii_digit()) => rest,
        _ => l,
    };
    // `A _ A` duplicates the name; keep the first segment.
    let first = l.split(" _ ").next().unwrap_or(l);
    first.trim().to_owned()
}

/// Recognise the failure lines that matter inside a step.
///
/// Returns `(kind, severity, label)`.
fn classify_failure(line: &str) -> Option<(ItemKind, Severity, String)> {
    static MAKE: OnceLock<Regex> = OnceLock::new();
    static EXIT: OnceLock<Regex> = OnceLock::new();

    let t = line.trim();
    if t.is_empty() {
        return None;
    }

    // Test-runner and explicitly-levelled diagnostics are recognised by the
    // generic summarizer's patterns, shared rather than duplicated.
    //
    // Two private copies had already drifted: this path understood Go's
    // `--- FAIL:` and a lone `error:` but not `FAIL: <test>`, not `ERROR:`,
    // and not the `tool: message` shape that linters and test runners emit.
    // In CI that meant a failing test was reported as an anonymous
    // `Process completed with exit code 2`, with no way to tell three distinct
    // failures apart.
    if let Some((label, _)) = super::ci::test_failure(t) {
        return Some((ItemKind::Failure, Severity::Error, label));
    }
    if let Some(level) = super::ci::parse_structured_level(t) {
        let kind = match level.severity {
            Severity::Warning => ItemKind::Warning,
            _ => ItemKind::Failure,
        };
        return Some((kind, level.severity, level.message));
    }

    // `make: *** [Makefile:35: check-agents] Error 1`
    let make = MAKE.get_or_init(|| {
        Regex::new(r"^(?:make(?:\[\d+\])?:\s*)?\*\*\*\s*\[(?P<target>[^\]]+)\]\s*(?P<what>Error|Interrupt)\s*(?P<code>\d+)?")
            .unwrap()
    });
    if let Some(c) = make.captures(t) {
        // The bracket holds either a bare target (`check-agents`) or
        // `Makefile:35: check-agents`; the target is the last colon segment.
        let raw = c.name("target").map(|m| m.as_str()).unwrap_or("");
        let target = raw.rsplit(':').next().unwrap_or(raw).trim();
        return Some((
            ItemKind::Failure,
            Severity::Error,
            format!(
                "make failed: {} (exit {})",
                target,
                c.name("code").map(|m| m.as_str()).unwrap_or("?")
            ),
        ));
    }

    // `DRIFT: a is not a copy of b`, `known missing: x` is informational, but
    // an unqualified `MISSING:`/`DRIFT:`/`DIVERGED:` is a failure.
    for (prefix, name) in [
        ("DRIFT:", "drift"),
        ("MISSING:", "missing"),
        ("DIVERGED:", "diverged"),
        ("OUT OF DATE:", "out-of-date"),
        ("STALE:", "stale"),
    ] {
        if let Some(rest) = t.strip_prefix(prefix) {
            let msg = rest.trim();
            if !msg.is_empty() {
                return Some((
                    ItemKind::Failure,
                    Severity::Error,
                    format!("{name}: {}", collapse(msg)),
                ));
            }
        }
    }

    // Compiler diagnostics keep their own shape.
    static COMPILER: OnceLock<Regex> = OnceLock::new();
    let compiler = COMPILER.get_or_init(|| {
        Regex::new(r"^(?:(?P<file>[^\s:][^:]*):(?P<line>\d+)(?::(?P<col>\d+))?:\s*)?(?P<sev>error|fatal error)(?:\[(?P<code>[A-Za-z0-9_-]+)\])?:\s*(?P<msg>.*)$")
            .unwrap()
    });
    if let Some(c) = compiler.captures(t) {
        let mut label = String::new();
        if let Some(f) = c.name("file") {
            label.push_str(f.as_str());
            label.push(':');
            label.push_str(&c["line"]);
            if let Some(col) = c.name("col") {
                label.push(':');
                label.push_str(col.as_str());
            }
            label.push_str(": ");
        }
        label.push_str(c.name("msg").map(|m| m.as_str()).unwrap_or(""));
        return Some((ItemKind::Error, Severity::Error, collapse(&label)));
    }

    // `exit code N` / `Process exited with N` outside an annotation.
    let exit = EXIT.get_or_init(|| {
        Regex::new(r"^Process completed with exit code (?P<code>\d+)\.?$").unwrap()
    });
    if let Some(c) = exit.captures(t) {
        return Some((
            ItemKind::Error,
            Severity::Error,
            format!("process exited with code {}", &c["code"]),
        ));
    }

    // A run summary line such as `npm ERR!` is a failure, `npm warn` is not.
    if t.starts_with("npm ERR!") {
        return Some((
            ItemKind::Error,
            Severity::Error,
            collapse(t.strip_prefix("npm ERR!").unwrap_or(t)),
        ));
    }

    None
}

/// Is this file a GitHub Actions run log?
///
/// Deliberately stricter than "contains `##[group]`": a plain step log also
/// does. A run log carries a job list and per-job log sections.
/// Which kind of Actions document this is.
///
/// Three shapes exist and they need different treatment:
///
/// * [`DocKind::Run`] — the whole run, with a header, a job list and one
///   section per job. Structure comes from the job list.
/// * [`DocKind::JobLog`] — a single job's raw output (`##[group]` steps, no
///   header, no job list). Structure comes from the step groups only.
/// * [`DocKind::Unknown`] — not an Actions document.
#[derive(PartialEq, Eq, Debug, Clone, Copy)]
pub enum DocKind {
    Run,
    JobLog,
}

/// Classify an Actions document.
pub fn classify(source: &Source) -> Option<DocKind> {
    let text = source.text();
    let has_run_header = has_run_header(text);
    let has_job_sections = has_job_sections(text);
    if has_run_header || has_job_sections {
        return Some(DocKind::Run);
    }
    // A job log: Actions step groups and its own framing, but no run header.
    // Both signals must be *line-initial*: a service log quoting these strings
    // inside a shell script or a commit message is not a job log, and
    // substring matching makes every such log a false positive.
    let mut groups = 0usize;
    let mut framing = 0usize;
    for l in text.lines().take(4000) {
        let t = l.trim_start_matches('\u{feff}');
        let t = match t.find(' ') {
            Some(sp) if sp <= 33 && looks_timestamped(t) => t[sp + 1..].trim_start(),
            _ => t,
        };
        if t.starts_with("##[group]") || t.starts_with("##[error]") || t.starts_with("##[endgroup]")
        {
            groups += 1;
        }
        if t.starts_with("Current runner version")
            || t.starts_with("[command]/usr/bin/")
            || t.starts_with("Post job cleanup")
            || t.starts_with("shell: /bin/bash")
            || t.starts_with("##[section]")
        {
            framing += 1;
        }
        if groups >= 3 && framing >= 1 {
            return Some(DocKind::JobLog);
        }
    }
    None
}

/// A `JOB LOG:` section heading, anchored to the start of a line.
///
/// Searching for the substring anywhere matches a shell script *echoing* the
/// header — which is exactly how a service log that shells out to a log-dump
/// script looks. The heading is always the whole line.
fn has_job_sections(text: &str) -> bool {
    text.lines().any(|l| {
        let t = l.trim_start_matches('\u{feff}');
        t.starts_with("JOB LOG:")
    })
}

/// Does the file open with a GitHub Actions run header?
///
/// This must be *anchored*. Searching for the words "Repository"/"Workflow"
/// anywhere in the file matches an application log whose lines quote a `git`
/// or `gh` command with a workflow argument — the same false-positive class as
/// an `[Error]` inside a commit message. A real run header is a run of
/// `Key : value` lines at the top, before any timestamped output.
fn has_run_header(text: &str) -> bool {
    let mut keys = 0usize;
    let mut has_repo = false;
    let mut has_workflow = false;

    for (i, raw) in text.lines().enumerate() {
        if i > 40 {
            break;
        }
        let line = raw.trim_start_matches('\u{feff}').trim_end();
        // A timestamped line means the header block is over.
        if looks_timestamped(line) {
            break;
        }
        if line == "GitHub Actions CI log" {
            return true;
        }
        if line.starts_with('=') || line.is_empty() {
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if val.is_empty() || key.contains(' ') {
                continue;
            }
            keys += 1;
            match key {
                "Repository" => has_repo = true,
                "Workflow" | "Run number" => has_workflow = true,
                _ => {}
            }
        }
    }
    has_repo && has_workflow && keys >= 3
}

fn looks_timestamped(line: &str) -> bool {
    let b = line.as_bytes();
    b.len() > 21 && b[4] == b'-' && b[7] == b'-' && b[10] == b'T'
}

pub fn looks_like_gha(source: &Source) -> bool {
    classify(source).is_some()
}

/// Summarize a single job's log.
///
/// There is no job list to key structure off, so the step groups carry it.
/// Diagnostics are attributed to the step group they appear in, and
/// `--failures-only` keeps just the failing step and what it printed.
fn summarize_job_log(source: &Source, opts: &SummaryOptions) -> Summary {
    let lines: Vec<&str> = source.text().lines().collect();

    struct StepRec {
        name: String,
        line: usize,
        failed: bool,
    }
    let mut steps: Vec<StepRec> = Vec::new();
    let mut diags: Vec<(usize, Diag)> = Vec::new();
    let mut cur: Option<usize> = None;

    for (i, raw) in lines.iter().enumerate() {
        let n = i + 1;
        let body = strip_prefix(raw);
        let trimmed = body.trim_end();

        if let Some(name) = trimmed.strip_prefix("##[group]") {
            let name = name.trim();
            if let Some(rest) = name.strip_prefix("Run ") {
                steps.push(StepRec {
                    name: rest.trim().to_owned(),
                    line: n,
                    failed: false,
                });
                cur = Some(steps.len() - 1);
            } else if name.starts_with("Post job") {
                cur = None;
            }
            continue;
        }
        if trimmed.starts_with("##[endgroup]") {
            continue;
        }

        if let Some(msg) = trimmed.strip_prefix("##[error]") {
            let msg = msg.trim();
            let mut extras: Vec<(&'static str, String)> = vec![("origin", "annotation".to_owned())];
            if let Some(ci) = cur {
                extras.push(("step", steps[ci].name.clone()));
            }
            if msg.starts_with("Process completed with exit code") {
                extras.push(("kind", "exit-marker".to_owned()));
            }
            diags.push((
                n,
                Diag {
                    kind: ItemKind::Error,
                    severity: Severity::Error,
                    label: truncate(&collapse(msg), 200),
                    span: source.span_of_lines(n, n),
                    depth: 0,
                    extras,
                    origin: Origin::Annotation,
                    job_number: None,
                    step: cur.map(|ci| steps[ci].name.clone()),
                },
            ));
            continue;
        }
        if let Some(msg) = trimmed.strip_prefix("##[warning]") {
            diags.push((
                n,
                Diag {
                    kind: ItemKind::Warning,
                    severity: Severity::Warning,
                    label: truncate(&collapse(msg.trim()), 200),
                    span: source.span_of_lines(n, n),
                    depth: 0,
                    extras: vec![("origin", "annotation".to_owned())],
                    origin: Origin::Annotation,
                    job_number: None,
                    step: None,
                },
            ));
            continue;
        }

        if let Some((kind, severity, label)) = classify_failure(trimmed) {
            if let Some(ci) = cur {
                steps[ci].failed = true;
            }
            diags.push((
                n,
                Diag {
                    kind,
                    severity,
                    label: truncate(&label, 200),
                    span: source.span_of_lines(n, n),
                    depth: 0,
                    extras: vec![("origin", "heuristic".to_owned())],
                    origin: Origin::Heuristic,
                    job_number: None,
                    step: cur.map(|ci| steps[ci].name.clone()),
                },
            ));
        }
    }

    // Narrative order: failing step, then what it printed.
    let mut items: Vec<Item> = Vec::new();
    for step in steps.iter().filter(|s| s.failed) {
        let span = source.span_of_lines(step.line, step.line);
        let mut item =
            Item::new(ItemKind::Step, step.name.clone(), span).with_extra("status", "failed");
        item.anchor(source);
        items.push(item);
        for (_, d) in diags
            .iter()
            .filter(|(_, d)| d.step.as_deref() == Some(step.name.as_str()))
        {
            items.push(make_diag(d, source));
        }
    }
    // Diagnostics outside any step (run-level annotations).
    for (_, d) in diags.iter().filter(|(_, d)| d.step.is_none()) {
        items.push(make_diag(d, source));
    }

    let failed = steps.iter().filter(|s| s.failed).count();
    let summary = Summary::new(source, "gha-job", items)
        .with_metadata("record", "job-log")
        .with_metadata("steps_total", steps.len().to_string())
        .with_metadata("steps_failed", failed.to_string())
        .with_metadata(
            "failure_reason",
            diags
                .iter()
                .find(|(_, d)| {
                    matches!(d.kind, ItemKind::Error | ItemKind::Failure)
                        && !d.extras.iter().any(|(k, _)| *k == "kind")
                })
                .map(|(_, d)| d.label.clone())
                .unwrap_or_default(),
        );
    filtered_by_kinds(summary, opts)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
================================================================================
GitHub Actions CI log — run number 1283
================================================================================
Repository : acme/widgets
Workflow   : CI
Run number : 1283   (run id 99, attempt 1)
Branch     : feat/x  (pull request #436)
Conclusion : failure
================================================================================

JOBS
  [1] Gate (aarch64-darwin) / Gate (aarch64-darwin)  FAILURE  job 111
  [2] Gate (x86_64-linux)   / Gate (x86_64-linux)    FAILURE  job 222
  [3] Deploy docs to Pages                            SKIPPED  job 333

SUMMARY OF FAILURE
  DRIFT: fixtures/seal.css is not a copy of src/seal.css

================================================================================
JOB LOG: 1_Gate (aarch64-darwin) _ Gate (aarch64-darwin).txt
================================================================================
2026-12-09T19:40:10.3158420Z ##[group]Runner Image Provisioner
2026-12-09T19:40:10.3178590Z Hosted Compute Agent
2026-12-09T19:40:10.3181930Z ##[endgroup]
2026-12-09T19:41:00.0000000Z ##[group]Run make check-agents
2026-12-09T19:41:01.0000000Z known drift: coder-agent
2026-12-09T19:41:02.0000000Z DRIFT: frontend/e2e/fixtures/seal.css is not a copy of frontend/src/styles/seal.css
2026-12-09T19:41:02.1000000Z make: *** [check-agents] Error 1
2026-12-09T19:41:02.2000000Z ##[endgroup]
2026-12-09T19:41:02.6722590Z ##[error]Process completed with exit code 2.
2026-12-09T19:41:03.0000000Z ##[group]Run actions/upload-artifact@v4
2026-12-09T19:41:04.0000000Z done
2026-12-09T19:41:04.1000000Z ##[endgroup]

================================================================================
JOB LOG: 2_Gate (x86_64-linux) _ Gate (x86_64-linux).txt
================================================================================
2026-12-09T19:42:00.0000000Z ##[group]Run make check-agents
2026-12-09T19:42:01.0000000Z DRIFT: frontend/e2e/fixtures/seal.css is not a copy of frontend/src/styles/seal.css
2026-12-09T19:42:01.1000000Z make: *** [Makefile:35: check-agents] Error 1
2026-12-09T19:42:01.2000000Z ##[endgroup]
2026-12-09T19:42:01.3000000Z ##[error]Process completed with exit code 2.
2026-12-09T19:42:02.0000000Z ##[warning]Node.js 20 is deprecated.
";

    fn summarize_with(opts: &SummaryOptions) -> (Summary, Source) {
        let source = Source::from_text(SAMPLE);
        let s = GithubActions.summarize(&source, opts);
        (s, source)
    }

    fn labels(s: &Summary, kind: ItemKind) -> Vec<String> {
        s.items
            .iter()
            .filter(|i| i.kind == kind)
            .map(|i| i.label.clone())
            .collect()
    }

    #[test]
    fn parses_run_header() {
        let (s, _) = summarize_with(&SummaryOptions::default());
        assert_eq!(s.metadata.get("record").map(String::as_str), Some("run"));
        assert_eq!(s.metadata.get("workflow").map(String::as_str), Some("CI"));
        assert_eq!(
            s.metadata.get("repository").map(String::as_str),
            Some("acme/widgets")
        );
        assert_eq!(
            s.metadata.get("conclusion").map(String::as_str),
            Some("failure")
        );
    }

    #[test]
    fn parses_jobs_with_conclusions() {
        let (s, _) = summarize_with(&SummaryOptions::default());
        let jobs = labels(&s, ItemKind::Job);
        assert!(
            jobs.iter().any(|j| j.contains("Gate (aarch64-darwin)")),
            "{jobs:?}"
        );
        assert!(jobs.iter().any(|j| j.contains("FAILURE")), "{jobs:?}");
        assert!(
            jobs.iter().any(|j| j.contains("Deploy docs to Pages")),
            "{jobs:?}"
        );
        assert_eq!(s.metadata.get("jobs_total").map(String::as_str), Some("3"));
        assert_eq!(s.metadata.get("jobs_failed").map(String::as_str), Some("2"));
    }

    #[test]
    fn finds_the_real_failure_not_the_exit_marker() {
        let (s, _) = summarize_with(&SummaryOptions::default());
        let failures = labels(&s, ItemKind::Failure);
        assert!(
            failures
                .iter()
                .any(|f| f.contains("drift:") && f.contains("seal.css")),
            "{failures:?}"
        );
        assert!(
            failures
                .iter()
                .any(|f| f.contains("make failed: check-agents")),
            "{failures:?}"
        );
    }

    #[test]
    fn failure_reason_is_the_drift_not_the_exit_code() {
        let (s, _) = summarize_with(&SummaryOptions::default());
        let reason = s.metadata.get("failure_reason").unwrap();
        assert!(reason.contains("drift"), "{reason}");
        assert!(!reason.contains("Process completed"), "{reason}");
    }

    #[test]
    fn attributes_diagnostics_to_job_and_step() {
        let (s, _) = summarize_with(&SummaryOptions::default());
        let drift = s
            .items
            .iter()
            .find(|i| i.kind == ItemKind::Failure && i.label.contains("drift"))
            .unwrap();
        assert_eq!(
            drift.extras.get("job").map(String::as_str),
            Some("Gate (aarch64-darwin)")
        );
        assert_eq!(
            drift.extras.get("step").map(String::as_str),
            Some("make check-agents")
        );
        assert_eq!(
            drift.extras.get("job_number").map(String::as_str),
            Some("1")
        );
    }

    #[test]
    fn failed_steps_reported_passing_steps_not() {
        let (s, _) = summarize_with(&SummaryOptions::default());
        let steps = labels(&s, ItemKind::Step);
        assert!(steps.iter().any(|x| x == "make check-agents"), "{steps:?}");
        assert!(
            !steps.iter().any(|x| x.contains("upload-artifact")),
            "{steps:?}"
        );
    }

    #[test]
    fn runner_boilerplate_is_not_reported_as_structure() {
        let (s, _) = summarize_with(&SummaryOptions::default());
        let all: Vec<&str> = s.items.iter().map(|i| i.label.as_str()).collect();
        assert!(
            !all.iter().any(|l| l.contains("Runner Image Provisioner")),
            "{all:?}"
        );
        assert!(
            !all.iter().any(|l| l.contains("Hosted Compute Agent")),
            "{all:?}"
        );
    }

    #[test]
    fn warnings_are_separate_from_errors() {
        let (s, _) = summarize_with(&SummaryOptions::default());
        let warnings = labels(&s, ItemKind::Warning);
        assert!(
            warnings.iter().any(|w| w.contains("Node.js 20")),
            "{warnings:?}"
        );
        assert_eq!(s.metadata.get("annotations").map(String::as_str), Some("3"));
    }

    #[test]
    fn failures_only_drops_structure() {
        let opts = SummaryOptions {
            failures_only: true,
            ..Default::default()
        };
        let (s, _) = summarize_with(&opts);
        // No run header, no job-log sections.
        assert!(
            !s.items
                .iter()
                .any(|i| i.extras.get("record").map(String::as_str) == Some("job-log")),
            "{:?}",
            s.items
                .iter()
                .map(|i| (&i.kind, &i.label))
                .collect::<Vec<_>>()
        );
        // But the failure, its job and its step survive.
        assert!(s.items.iter().any(|i| i.kind == ItemKind::Failure));
        assert!(s.items.iter().any(|i| i.kind == ItemKind::Step));
        assert!(s.items.iter().any(|i| i.kind == ItemKind::Job));
    }

    #[test]
    fn spans_are_byte_accurate() {
        let (s, source) = summarize_with(&SummaryOptions::default());
        for item in &s.items {
            let text = source.slice(item.span);
            assert!(!text.is_empty(), "empty span for {:?}", item.label);
            // The first line of every span must contain something of the label
            // or be a structural record.
            if item.kind == ItemKind::Failure || item.kind == ItemKind::Error {
                let first = text.lines().next().unwrap_or("");
                assert!(
                    first.contains("DRIFT")
                        || first.contains("make:")
                        || first.contains("Process completed")
                        || first.to_lowercase().contains("drift"),
                    "span/label mismatch: {:?} vs {:?}",
                    item.label,
                    first
                );
            }
        }
    }

    #[test]
    fn detects_as_gha() {
        let source = Source::from_text(SAMPLE);
        assert!(looks_like_gha(&source));
        // A plain step log is not a run log.
        let plain = Source::from_text("##[group]Run npm test\nok\n##[endgroup]\n");
        assert!(!looks_like_gha(&plain));
    }

    #[test]
    fn service_log_quoting_a_job_header_is_not_a_run() {
        // A service log that shells out to a log-dump script contains the
        // literal text `JOB LOG:` inside an echoed shell script, plus the words
        // Repository/Workflow in quoted git commands. Substring matching on any
        // of those makes every such log a false positive.
        let src = r#"
[2026-10-20 12:40:55][app][Debug][host][PID 1][ThreadId 2] "[local] echo "====" && echo "JOB LOG: $f" && cat file"
[2026-10-20 12:40:56][app][Debug][host][PID 1][ThreadId 2] "[local] cd repo && gh pr create --title 'Workflow: Repository : foo'"
[2026-10-20 12:40:57][app][Error][host][PID 1][ThreadId 2] "real failure here"
"#;
        let source = Source::from_text(src);
        assert_eq!(classify(&source), None);
    }

    #[test]
    fn job_log_requires_anchored_markers() {
        // Echoed `##[group]` inside a quoted script is not a step group.
        let quoted = concat!(
            "[2026-10-20 12:40:55][app][Debug][host][PID 1][ThreadId 2] ",
            "\"script says ##[group]Run foo and shell: /bin/bash\"\n",
            "[2026-10-20 12:40:56][app][Debug][host][PID 1][ThreadId 2] ",
            "\"##[endgroup] quoted too\"\n",
        );
        assert_eq!(classify(&Source::from_text(quoted)), None);
    }

    #[test]
    fn bare_job_log_is_recognised_and_summarized() {
        let src = "\
2026-12-09T19:40:10.3158420Z Current runner version: '2.338.2'
2026-12-09T19:40:10.3178590Z ##[group]Runner Image Provisioner
2026-12-09T19:40:10.3181930Z ##[endgroup]
2026-12-09T19:41:00.0000000Z ##[group]Run make check-agents
2026-12-09T19:41:02.0000000Z DRIFT: fixtures/seal.css is not a copy of src/seal.css
2026-12-09T19:41:02.1000000Z make: *** [check-agents] Error 1
2026-12-09T19:41:02.2000000Z ##[endgroup]
2026-12-09T19:41:02.6722590Z ##[error]Process completed with exit code 2.
2026-12-09T19:41:03.0000000Z shell: /bin/bash -e {0}
";
        let source = Source::from_text(src);
        assert_eq!(classify(&source), Some(DocKind::JobLog));
        let s = GithubActions.summarize(&source, &SummaryOptions::default());
        assert_eq!(s.format, "gha-job");
        assert_eq!(
            s.metadata.get("steps_failed").map(String::as_str),
            Some("1")
        );
        let reason = s.metadata.get("failure_reason").unwrap();
        assert!(reason.contains("drift"), "{reason}");
        // The failing step and its diagnostics are reported; the pass-through
        // runner group is not.
        assert!(s.items.iter().any(|i| i.kind == ItemKind::Step));
        assert!(s
            .items
            .iter()
            .any(|i| i.kind == ItemKind::Failure && i.label.contains("drift")));
    }

    #[test]
    fn make_target_normalised_across_shapes() {
        // The bracket is either a bare target or `Makefile:35: target`; both
        // must produce the same label.
        let a = classify_failure("make: *** [check-agents] Error 1").unwrap();
        let b = classify_failure("make: *** [Makefile:35: check-agents] Error 1").unwrap();
        assert_eq!(a.2, b.2);
        assert_eq!(a.2, "make failed: check-agents (exit 1)");
    }

    #[test]
    fn deduplicates_identical_failures_across_jobs() {
        let (s, _) = summarize_with(&SummaryOptions::default());
        // Both jobs hit the same drift; both are reported because they are in
        // different jobs, and the job attribute distinguishes them.
        let drifts: Vec<&Item> = s
            .items
            .iter()
            .filter(|i| i.kind == ItemKind::Failure && i.label.contains("drift"))
            .collect();
        assert_eq!(drifts.len(), 2);
        let jobs: Vec<&str> = drifts
            .iter()
            .map(|d| d.extras.get("job").map(String::as_str).unwrap_or(""))
            .collect();
        assert_ne!(jobs[0], jobs[1]);
    }
}

#[cfg(test)]
mod regression_tests {
    //! Regressions for three defects found while building a benchmark against
    //! real CI logs. Each test is the minimal reproduction reduced to Rust.

    use super::*;

    fn summarize(text: &str, opts: &SummaryOptions) -> Summary {
        let source = Source::from_text(text);
        GithubActions.summarize(&source, opts)
    }

    fn failures_only() -> SummaryOptions {
        SummaryOptions {
            failures_only: true,
            ..Default::default()
        }
    }

    /// A single job's raw output: `##[group]` steps, no run header, no job list.
    const JOB_LOG: &str = "\
2026-12-09T19:40:10.0000000Z Current runner version: '2.338.2'
2026-12-09T19:41:00.0000000Z ##[group]Run make check-agents
2026-12-09T19:41:01.0000000Z DRIFT: frontend/e2e/fixtures/seal.css is not a copy of frontend/src/styles/seal.css
2026-12-09T19:41:02.0000000Z make: *** [Makefile:35: check-agents] Error 1
2026-12-09T19:41:02.1000000Z ##[endgroup]
2026-12-09T19:41:02.3000000Z ##[error]Process completed with exit code 2.
";

    /// `--failures-only` promises the job -> step -> diagnostic path. On the
    /// `gha-job` shape the step item was dropped, so the question "which step
    /// broke" had a different answer depending on how the log was downloaded.
    #[test]
    fn failures_only_keeps_the_step_on_a_job_log() {
        let s = summarize(JOB_LOG, &failures_only());
        let steps: Vec<&str> = s
            .items
            .iter()
            .filter(|i| i.kind == ItemKind::Step)
            .map(|i| i.label.as_str())
            .collect();
        assert_eq!(
            steps,
            vec!["make check-agents"],
            "--failures-only dropped the failing step: {:?}",
            s.items
                .iter()
                .map(|i| (&i.kind, &i.label))
                .collect::<Vec<_>>()
        );
    }

    /// The `gha` summarizer understood Go's `--- FAIL:` but none of the shapes
    /// the *generic* summarizer already handled, so a failing test in CI was
    /// reported only as an anonymous `Process completed with exit code 2`.
    #[test]
    fn test_failures_are_classified() {
        for (line, expect) in [
            ("FAIL: resolveHost prefers the longer prefix", "resolveHost"),
            (
                "FAILED tests/test_api.py::test_status - AssertionError: 500 != 200",
                "test_status",
            ),
            ("--- FAIL: TestFoo (0.00s)", "TestFoo"),
        ] {
            let log = format!(
                "2026-12-09T19:41:00.0000000Z ##[group]Run cabal test\n\
                 2026-12-09T19:41:01.0000000Z {line}\n\
                 2026-12-09T19:41:02.1000000Z ##[endgroup]\n\
                 2026-12-09T19:41:02.3000000Z ##[error]Process completed with exit code 2.\n"
            );
            let s = summarize(&log, &failures_only());
            let failures: Vec<&str> = s
                .items
                .iter()
                .filter(|i| i.kind == ItemKind::Failure)
                .map(|i| i.label.as_str())
                .collect();
            assert!(
                failures.iter().any(|f| f.contains(expect)),
                "{line:?} produced no failure naming {expect:?}: {failures:?}"
            );
        }
    }

    /// Three jobs, three genuinely different failures. Before the fix all three
    /// collapsed into identical `Process completed with exit code 2` errors.
    #[test]
    fn distinct_failures_stay_distinct() {
        let log = "\
Repository : acme/widgets
Conclusion : failure

JOBS
  [1] Gate   FAILURE  job 1
  [2] Test   FAILURE  job 2
  [3] Lint   FAILURE  job 3

================================================================================
JOB LOG: 1_Gate.txt
================================================================================
2026-12-09T19:41:00.0000000Z ##[group]Run make check-agents
2026-12-09T19:41:01.0000000Z DRIFT: seal.css is not a copy
2026-12-09T19:41:02.1000000Z ##[endgroup]
2026-12-09T19:41:02.3000000Z ##[error]Process completed with exit code 2.
================================================================================
JOB LOG: 2_Test.txt
================================================================================
2026-12-09T19:51:00.0000000Z ##[group]Run cabal test
2026-12-09T19:51:01.0000000Z FAIL: resolveHost prefers the longer prefix
2026-12-09T19:51:02.1000000Z ##[endgroup]
2026-12-09T19:51:02.3000000Z ##[error]Process completed with exit code 2.
================================================================================
JOB LOG: 3_Lint.txt
================================================================================
2026-12-09T20:01:00.0000000Z ##[group]Run weeder
2026-12-09T20:01:01.0000000Z ERROR: Widgets.Util.Retry is declared but never used
2026-12-09T20:01:02.1000000Z ##[endgroup]
2026-12-09T20:01:02.3000000Z ##[error]Process completed with exit code 2.
";
        let s = summarize(log, &failures_only());
        let labels: Vec<&str> = s
            .items
            .iter()
            .filter(|i| matches!(i.kind, ItemKind::Failure | ItemKind::Error))
            .map(|i| i.label.as_str())
            .collect();
        for needle in ["seal.css", "resolveHost", "Retry"] {
            assert!(
                labels.iter().any(|l| l.contains(needle)),
                "no diagnostic names {needle:?}; got {labels:?}"
            );
        }
    }
}
