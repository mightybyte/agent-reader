//! CI / build log summarizer.
//!
//! Build logs are the highest-volume structured text in a developer's life: a
//! single failed CI run can produce hundreds of thousands of lines, of which a
//! dozen matter. This summarizer extracts the signal — errors, warnings, test
//! failures, and the job/step structure — and drops the noise, keeping exact
//! line numbers and byte offsets so a caller can jump straight back to the
//! original text.
//!
//! Understands GitHub Actions logs (timestamped lines, `##[group]` /
//! `##[error]` workflow commands), GHC / rustc / gcc / clang diagnostics,
//! Python tracebacks, and the common test-runner failure shapes.
//!
//! It also understands the framing `gh run view --log` emits — `<job>\t<step>\t`
//! before every timestamped line — which is how a log usually reaches a reader
//! in practice. Without stripping that prefix every pattern anchored at the
//! start of a line misses, and a real failure is invisible.
//!
//! ## Rust panics carry their explanation
//!
//! A panic header says *where* it panicked, never *why*: the reason is the
//! `assertion ...` line beneath it. A failure item's span covers the whole
//! block, and its **label folds in that explanation**, because
//! `--failures-only` reporting a bare header still leaves the reader opening the
//! log to learn what broke.
//!
//! ## Deduplication
//!
//! A missing-import error in a shared header is reported once per translation
//! unit: 200 copies of one line. Identical messages are collapsed into a single
//! item with an occurrence count and a distinct-file count, which is far more
//! useful than the repetition. The first span is the item's primary span and
//! the rest are kept in `repeats`, so nothing is lost.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use regex::Regex;

use crate::item::{Item, ItemKind, Severity};
use crate::scan::{collapse, truncate};
use crate::source::{Source, Span};
use crate::summarize::{Summarize, SummaryOptions};
use crate::Summary;

pub struct CiLog;

impl Summarize for CiLog {
    fn name(&self) -> &'static str {
        "ci-log"
    }

    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary {
        let found = scan(source, opts);
        let counts = Tally::from(&found);
        let items = build_items(source, found, opts);

        Summary::new(source, self.name(), items)
            .with_metadata("errors", counts.errors.to_string())
            .with_metadata("warnings", counts.warnings.to_string())
            .with_metadata("failures", counts.failures.to_string())
            .with_metadata("sections", counts.sections.to_string())
            .with_metadata("unique_errors", counts.unique_errors.to_string())
            .with_metadata(
                "log_kind",
                detect_log_kind(source).unwrap_or("generic").to_owned(),
            )
    }
}

#[derive(Default)]
struct Tally {
    errors: usize,
    warnings: usize,
    failures: usize,
    sections: usize,
    unique_errors: usize,
}

impl Tally {
    fn from(found: &[Found]) -> Tally {
        let mut t = Tally::default();
        for f in found {
            match f.kind {
                ItemKind::Error => t.errors += 1,
                ItemKind::Warning => t.warnings += 1,
                ItemKind::Failure => t.failures += 1,
                ItemKind::Section => t.sections += 1,
                _ => {}
            }
        }
        let mut keys: Vec<&str> = found
            .iter()
            .filter(|f| matches!(f.kind, ItemKind::Error | ItemKind::Failure))
            .map(|f| f.key.as_str())
            .filter(|k| !k.is_empty())
            .collect();
        keys.sort_unstable();
        keys.dedup();
        t.unique_errors = keys.len();
        t
    }
}

/// A candidate diagnostic before deduplication.
struct Found {
    kind: ItemKind,
    severity: Option<Severity>,
    label: String,
    /// Dedup key; empty means never merge.
    key: String,
    span: Span,
    depth: u16,
    files: Vec<String>,
    extras: Vec<(&'static str, String)>,
}

fn detect_log_kind(source: &Source) -> Option<&'static str> {
    let text = source.text();
    if text.contains("##[group]")
        || text.contains("##[error]")
        || text.contains("Run actions/")
        || text.contains("##[section]")
    {
        return Some("github-actions");
    }
    if text.contains("cabal: ") || text.contains("Building executable") {
        return Some("cabal");
    }
    if text.contains("running ") && text.contains("test result:") {
        return Some("cargo-test");
    }
    if text.contains("Compiling ") && text.contains("Finished ") {
        return Some("cargo");
    }
    if text.contains("Traceback (most recent call last)") {
        return Some("python");
    }
    None
}

/// Remove ANSI SGR / cursor escapes.
///
/// Colored output is the norm for test runners, cargo, GHC and anything using
/// a tty. Left in place, an escape sequence wedges itself between `FAIL` and
/// the test name, and every pattern in this file silently stops matching. Log
/// offsets stay correct because only the *matching* copy of each line is
/// stripped; spans always come from the original bytes.
fn strip_ansi(s: &str) -> String {
    if !s.contains('\u{1b}') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        // CSI: ESC [ params letter. OSC: ESC ] ... BEL/ST.
        match chars.peek() {
            Some('[') => {
                chars.next();
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                while let Some(c) = chars.next() {
                    if c == '\u{7}' {
                        break;
                    }
                    if c == '\u{1b}' {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Strip a leading RFC 3339 timestamp as GitHub Actions prepends.
fn strip_timestamp(line: &str) -> &str {
    let b = line.as_bytes();
    if b.len() > 21
        && b[4] == b'-'
        && b[7] == b'-'
        && b[10] == b'T'
        && b[13] == b':'
        && b[16] == b':'
    {
        if let Some(space) = line.find(' ') {
            if space <= 33 {
                return line[space + 1..].trim_start();
            }
        }
    }
    // `gh run view --log` prefixes every line with `<job>\t<step>\t`, and the
    // timestamp follows that. Without this the prefix defeats every pattern
    // anchored at the start of the line: a panic never matches, a diagnostic
    // never matches, and continuation detection sees an unindented foreign
    // line. This is the format `gh` produces and the one people actually paste
    // into a session, so it has to work.
    //
    // The whole `<job>\t<step>\t` prefix is removed, not just the timestamp,
    // because the job and step are already carried as item extras and repeating
    // them in every label wastes the label budget.
    strip_gh_log_prefix(line)
}

/// Strip a leading `gh run view --log` framing: `<job>\t<step>\t<timestamp>Z `.
///
/// Returns the remainder when the shape matches, otherwise `None`. Requires a
/// timestamp after the tabs, so a log that merely contains tabs is untouched.
fn strip_gh_log_prefix(line: &str) -> &str {
    // Two tabs before the timestamp is the documented `gh` shape.
    let first = match line.find('\t') {
        Some(i) => i,
        None => return line,
    };
    let rest = &line[first + 1..];
    let second = match rest.find('\t') {
        Some(i) => i,
        None => return line,
    };
    let after = &rest[second + 1..];
    if !starts_with_rfc3339(after) {
        return line;
    }
    // Drop `YYYY-MM-DDTHH:MM:SS.nnnnnnnZ `.
    match after.find(' ') {
        Some(sp) if sp <= 33 => after[sp + 1..].trim_start(),
        _ => after,
    }
}

/// True when `s` begins with an RFC-3339 timestamp (`2026-12-13T20:40:40.58Z`).
fn starts_with_rfc3339(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() > 19
        && b[4] == b'-'
        && b[7] == b'-'
        && b[10] == b'T'
        && b[13] == b':'
        && b[16] == b':'
}

fn scan(source: &Source, opts: &SummaryOptions) -> Vec<Found> {
    let lines: Vec<&str> = source.text().lines().collect();
    let mut found: Vec<Found> = Vec::new();
    let mut depth: u16 = 0;
    // Consecutive duplicate lines in one run are folded before emitting so a
    // 5000-line progress bar does not become 5000 items.
    let mut i = 0;

    while i < lines.len() {
        let raw = lines[i];
        // Strip ANSI first: escapes sit between words and break every pattern.
        let raw_clean = strip_ansi(raw);
        let body = strip_timestamp(&raw_clean);
        let trimmed = body.trim_end();
        let line_no = i + 1;

        if let Some(cmd) = trimmed.trim_start().strip_prefix("##[") {
            let (name, arg) = match cmd.find(']') {
                Some(close) => (&cmd[..close], cmd[close + 1..].trim_start()),
                None => (cmd, ""),
            };
            match name {
                "group" => {
                    found.push(Found {
                        kind: ItemKind::Section,
                        severity: None,
                        label: truncate(&collapse(arg), 160),
                        key: String::new(),
                        span: source.span_of_lines(line_no, line_no),
                        depth,
                        files: Vec::new(),
                        extras: vec![("group", "start".to_string())],
                    });
                    depth = depth.saturating_add(1);
                    // A group's body is context, not structure.
                    i += 1;
                    continue;
                }
                "endgroup" => {
                    depth = depth.saturating_sub(1);
                    i += 1;
                    continue;
                }
                "section" => {
                    found.push(Found {
                        kind: ItemKind::Section,
                        severity: None,
                        label: truncate(&collapse(arg), 160),
                        key: String::new(),
                        span: source.span_of_lines(line_no, line_no),
                        depth,
                        files: Vec::new(),
                        extras: vec![("section", "true".to_string())],
                    });
                    i += 1;
                    continue;
                }
                "error" => {
                    let msg = collapse(arg);
                    found.push(Found {
                        kind: ItemKind::Error,
                        severity: Some(Severity::Error),
                        label: truncate(&msg, 200),
                        key: msg,
                        span: source.span_of_lines(line_no, line_no),
                        depth,
                        files: Vec::new(),
                        extras: vec![("source", "workflow-command".to_string())],
                    });
                    i += 1;
                    continue;
                }
                "warning" => {
                    let msg = collapse(arg);
                    found.push(Found {
                        kind: ItemKind::Warning,
                        severity: Some(Severity::Warning),
                        label: truncate(&msg, 200),
                        key: msg,
                        span: source.span_of_lines(line_no, line_no),
                        depth,
                        files: Vec::new(),
                        extras: vec![("source", "workflow-command".to_string())],
                    });
                    i += 1;
                    continue;
                }
                _ => {
                    i += 1;
                    continue;
                }
            }
        }

        if let Some(mut hit) = classify_line(trimmed, &lines, source, line_no, depth) {
            // Extend over an indented / trace continuation block so the span
            // covers the whole diagnostic, not just its first line.
            let end = if hit.multiline {
                continuation_end(&lines, i)
            } else {
                i
            };
            if end > i {
                hit.found.span = source.span_of_lines(line_no, end + 1);
                i = end;
            }
            found.push(hit.found);
            i += 1;
            continue;
        }

        i += 1;
    }

    // `opts.include_noise == false` drops structural-only items.
    if !opts.include_noise {
        found.retain(|f| !matches!(f.kind, ItemKind::Section | ItemKind::Note));
    }

    found
}

struct Hit {
    found: Found,
    multiline: bool,
}

/// Last 0-based line index of the block following a diagnostic.
fn continuation_end(lines: &[&str], start: usize) -> usize {
    const MAX: usize = 60;
    let mut end = start;
    let mut i = start + 1;
    while i < lines.len() && i - start <= MAX {
        // Everything below must be judged on the line BODY, not the raw line.
        // A `gh run view --log` line begins with `<job>\t<step>\t<timestamp>Z `,
        // so it never *starts* with a space and never starts with `assertion`.
        // `t` used to be `lines[i].trim()`, which kept the prefix and made
        // every continuation check below silently miss.
        let cleaned = strip_ansi(lines[i]);
        let body = strip_timestamp(&cleaned);
        let t = body.trim();
        if t.is_empty() {
            break;
        }
        if is_diagnostic_lead(t) {
            break;
        }
        let indented = body.starts_with(' ') || body.starts_with('\t');
        if !indented && !looks_like_trace(t) {
            break;
        }
        end = i;
        i += 1;
    }
    end
}

fn looks_like_trace(t: &str) -> bool {
    t.starts_with("at ")
        // A Rust panic's explanation is flush-left, not indented:
        //   thread 'x' panicked at tests/a.rs:168:13:
        //   assertion `left == right` failed: c/example.c: agr found 4, rg found 0
        //     left: 4
        //    right: 0
        // The `assertion ...` line carries the diagnosis and has no marker the
        // other branches below would catch, so it is named explicitly.
        || t.starts_with("assertion ")
        || t.starts_with("assertion failed")
        || t.starts_with("left:")
        || t.starts_with("right:")
        || t.starts_with("File \"")
        || t.starts_with("Caused by")
        || t.starts_with("Traceback")
        || t.starts_with("-->")
        || t.starts_with('|')
        || t.starts_with("...")
        || t.starts_with("note:")
        || t.starts_with("help:")
        || t.contains("panicked at")
        || is_code_frame(t)
}

/// A rustc/gcc style source excerpt line: `4 |     let x = 1;`, `  |`, `  |
/// ^^^^ expected`. These carry the actual error context, so a diagnostic span
/// must extend through them.
fn is_code_frame(t: &str) -> bool {
    let trimmed = t.trim_start();
    if trimmed.starts_with('|') || trimmed.starts_with('^') {
        return true;
    }
    // `12 | code` or `12 |` — a line number followed by a pipe.
    let digits = trimmed.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 {
        let rest = trimmed[digits..].trim_start();
        return rest.starts_with('|');
    }
    false
}

fn is_diagnostic_lead(t: &str) -> bool {
    static LEAD: OnceLock<Regex> = OnceLock::new();
    let re = LEAD.get_or_init(|| {
        Regex::new(r"^(?:\S+:\d+(?::\d+)?:\s*)?(?:fatal error|error|warning|note)(?:\[\w+\])?:")
            .unwrap()
    });
    re.is_match(t)
}

/// True when `t` reports a process failure rather than quoting one.
///
/// The bar is deliberately high: the pattern must appear in the first part of
/// the line, with no quote characters before it. Log lines that embed a diff or
/// a commit message quote errors constantly; those are not diagnostics.
fn matches_process_failure(t: &str, pattern: &str) -> bool {
    let Some(at) = t.find(pattern) else {
        return false;
    };
    let prefix = &t[..at];

    // A Rust panic header is its own shape and must be recognized before the
    // prose heuristics below, which are tuned for shell-style failures and
    // reject it: the prefix `thread 'name' (1234) ` is long, contains spaces,
    // and has no colon. That combination is exactly what those guards are
    // built to refuse, so a panic used to be discarded outright — meaning the
    // single most informative line in a failing Rust CI job was invisible.
    //
    // Three shapes, all anchored at the start so a quoted panic stays out:
    //   thread 'main' panicked at src/lib.rs:1:1:
    //   thread 'main' (1234) panicked at src/lib.rs:1:1:
    //   panicked at src/lib.rs:1:1:
    if pattern == "panicked at" && is_rust_panic_header(t) {
        return true;
    }

    // A `"` or backtick before the pattern means it is quoted text.
    if prefix.contains(['"', '`']) {
        return false;
    }
    // Real process failures lead with the failing command or program name:
    //   `/bin/sh: 1: foo: command not found`
    //   `python3: can't open file 'x': No such file or directory`
    // The lead-in is a path or program token, so it contains no sentence
    // punctuation and is short. Prose like "commit body mentions No such file
    // or directory" has spaces and no colon, and is rejected.
    if prefix.len() > 120 {
        return false;
    }
    let lead = prefix.trim_end_matches([':', ' ']);
    if lead.is_empty() {
        return true;
    }
    // A program/path lead-in: one or a few tokens joined by colons or slashes,
    // no sentence-like word spacing.
    let tokens = lead.split_whitespace().count();
    let looks_like_program = !lead.contains(", ")
        && !lead.ends_with('.')
        && (tokens == 1
            || prefix.contains(':')
            || lead.starts_with('/')
            || lead.starts_with("error:"));
    looks_like_program && !prefix.trim().contains(" mentions ")
}

/// Is `t` a Rust panic header?
///
/// Accepts the shapes rustc emits, anchored at the start of the line so a log
/// line *quoting* a panic (a commit message, a test fixture) is not mistaken
/// for one. The optional `(tid)` appears in newer toolchains.
fn is_rust_panic_header(t: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(concat!(
            r"^(?:",
            r"thread '[^']*'(?: \(\d+\))? panicked at \S+:\d+:\d+:?",
            r"|panicked at \S+:\d+:\d+:?",
            r")"
        ))
        .unwrap()
    });
    re.is_match(t)
}

/// The explanatory line that follows a Rust panic header.
///
/// `line_no` is 1-based, matching the rest of this module. Returns the first
/// non-blank body line after the header when it looks like an explanation
/// (`assertion ...`, `index out of bounds`, `called `Option::unwrap()` on a
/// `None` value`, ...), collapsed to one line. `None` when the next line is
/// unrelated, so a panic that is genuinely alone stays a one-line item.
fn panic_explanation(lines: &[&str], line_no: usize) -> Option<String> {
    // The `t` used for matching was already trimmed and timestamp-stripped, but
    // `lines` here are raw, so re-strip rather than assume.
    let raw = lines.get(line_no)?; // 1-based -> index of the NEXT line
    let cleaned = strip_ansi(raw);
    let body = strip_timestamp(&cleaned);
    let t = body.trim();
    if t.is_empty() {
        return None;
    }
    // Only adopt lines that read as an explanation. A blank line, a new test
    // result, or a workflow command means the panic carried no detail.
    const LEADS: &[&str] = &[
        "assertion ",
        "assertion failed",
        "index out of bounds",
        "called `",
        "attempt to ",
        "unwrap() on",
        "arithmetic overflow",
        "slice index starts",
        "byte index ",
        "capacity overflow",
        "not yet implemented",
        "explicit panic",
    ];
    if LEADS.iter().any(|p| t.starts_with(p)) {
        Some(truncate(&collapse(t), 160))
    } else {
        None
    }
}

fn classify_line(
    line: &str,
    lines: &[&str],
    source: &Source,
    line_no: usize,
    depth: u16,
) -> Option<Hit> {
    let t = line.trim_start();
    if t.is_empty() {
        return None;
    }
    let span = source.span_of_lines(line_no, line_no);

    // Structured application logs (katip, logfmt, serde_json, Python logging)
    // mark severity explicitly, which is far more reliable than guessing from
    // prose. Check this first: it is the only signal a 500k-line service log
    // gives you.
    if let Some(d) = parse_structured_level(t) {
        return Some(Hit {
            found: Found {
                kind: if d.severity == Severity::Error {
                    ItemKind::Error
                } else {
                    ItemKind::Warning
                },
                severity: Some(d.severity),
                label: truncate(&collapse(&d.message), 200),
                // Structured logs repeat the same failure constantly, so dedup
                // by message.
                key: collapse(&d.message),
                span,
                depth,
                files: Vec::new(),
                extras: {
                    let mut e = vec![("source", "log-level".to_string())];
                    if let Some(level) = d.level {
                        e.push(("level", level));
                    }
                    e
                },
            },
            multiline: false,
        });
    }

    if let Some(d) = parse_diagnostic(t) {
        let mut extras: Vec<(&'static str, String)> = Vec::new();
        let files = match &d.location {
            Some((file, loc)) => {
                extras.push(("file", file.clone()));
                extras.push(("log_location", loc.clone()));
                vec![file.clone()]
            }
            None => Vec::new(),
        };
        if let Some(code) = d.code.clone() {
            extras.push(("code", code));
        }
        let is_error = d.severity == Severity::Error;
        return Some(Hit {
            found: Found {
                kind: if is_error {
                    ItemKind::Error
                } else {
                    ItemKind::Warning
                },
                severity: Some(d.severity),
                label: truncate(&collapse(&d.message), 200),
                key: collapse(&d.message),
                span,
                depth,
                files,
                extras,
            },
            // Only errors carry a useful continuation block; warnings rarely do.
            multiline: is_error,
        });
    }

    if let Some((label, key)) = test_failure(t) {
        return Some(Hit {
            found: Found {
                kind: ItemKind::Failure,
                severity: Some(Severity::Error),
                label: truncate(&label, 200),
                key,
                span,
                depth,
                files: Vec::new(),
                extras: vec![("source", "test".to_string())],
            },
            multiline: false,
        });
    }

    // Process-level catastrophes. These must be an *anchored* shape, not a
    // substring: a commit message quoting "No such file or directory" is not a
    // build failure, and substring matching on a 500k-line log turns prose
    // into thousands of fake errors.
    for (pat, kind) in [
        ("panicked at", "panic"),
        ("Segmentation fault", "signal"),
        ("command not found", "process"),
        ("No such file or directory", "process"),
    ] {
        if matches_process_failure(t, pat) {
            // A panic header names *where* it panicked but not *why*. The why
            // is the next non-blank line — `assertion `left == right` failed:
            // c/example.c: agr -s "struct" found 4 matches, rg --count-matches
            // found 0` — and on a real Actions log that is the only line that
            // explains the failure. `--failures-only` reported the panic and
            // stopped, so the reader still had to open the log to learn
            // anything. Folding the explanation into the label makes the
            // failure item self-contained.
            let base = collapse(t);
            let msg = if kind == "panic" {
                // The header ends with `:` so the explanation reads as a
                // continuation of it rather than as a new sentence.
                match panic_explanation(lines, line_no) {
                    Some(why) => format!("{base} {why}"),
                    None => base,
                }
            } else {
                base
            };
            return Some(Hit {
                found: Found {
                    kind: ItemKind::Error,
                    severity: Some(Severity::Error),
                    label: truncate(&msg, 200),
                    key: msg,
                    span,
                    depth,
                    files: Vec::new(),
                    extras: vec![("source", kind.to_string())],
                },
                // Only the panic absorbs a block: the other process failures
                // here (`command not found`, `No such file or directory`) are
                // single-line events that say everything they have to say.
                multiline: kind == "panic",
            });
        }
    }

    if let Some(label) = step_header(t) {
        return Some(Hit {
            found: Found {
                kind: ItemKind::Section,
                severity: None,
                label: truncate(&label, 160),
                key: String::new(),
                span,
                depth,
                files: Vec::new(),
                extras: vec![("source", "step".to_string())],
            },
            multiline: false,
        });
    }

    if let Some(msg) = summary_line(t) {
        return Some(Hit {
            found: Found {
                kind: ItemKind::Note,
                severity: Some(Severity::Info),
                label: collapse(&msg),
                key: String::new(),
                span,
                depth,
                files: Vec::new(),
                extras: vec![("source", "summary".to_string())],
            },
            multiline: false,
        });
    }

    None
}

struct Diagnostic {
    severity: Severity,
    code: Option<String>,
    /// `(file, "line:col")`
    location: Option<(String, String)>,
    message: String,
}

fn parse_diagnostic(t: &str) -> Option<Diagnostic> {
    static RE: OnceLock<Regex> = OnceLock::new();
    // `[file:line:col: ]severity[CODE]: message`
    let re = RE.get_or_init(|| {
        Regex::new(
            // Both code positions occur in the wild: rustc writes
            // `error[E0308]: msg`, GHC writes `error: [GHC-12345] msg`.
            r"^(?:(?P<file>[^\s:][^:]*):(?P<line>\d+)(?::(?P<col>\d+))?:\s*)?(?P<sev>fatal error|error|warning|note)(?:\[(?P<code>[A-Za-z0-9_-]+)\])?:[ \t]*(?:\[(?P<code2>[A-Za-z0-9_-]+)\][ \t]*)?(?P<msg>.*)$",
        )
        .unwrap()
    });
    let caps = re.captures(t)?;

    let sev = match &caps["sev"] {
        "warning" => Severity::Warning,
        "note" => return None,
        _ => Severity::Error,
    };

    // Reject prose that merely starts with the word "error", e.g.
    // "error handling was skipped". A real diagnostic's message is non-empty
    // and the line is short or has a location.
    let message = caps
        .name("msg")
        .map(|m| m.as_str().trim().to_owned())
        .unwrap_or_default();
    let has_location = caps.name("file").is_some();
    if message.is_empty() && !has_location {
        return None;
    }
    if message.is_empty() {
        return None;
    }
    // Long messages with no file location are prose that happens to start with
    // "error:", typically a quoted commit message or doc snippet.
    if !has_location && message.split_whitespace().count() > 40 {
        return None;
    }
    // A path-shaped lead-in must actually look like a path; `test/Katip.hs`
    // qualifies, `[local] git commit -m` does not.
    if has_location {
        let file = caps.name("file").map(|f| f.as_str()).unwrap_or("");
        if !plausible_source_path(file) {
            return None;
        }
    }

    let location = caps.name("file").map(|f| {
        let mut loc = caps["line"].to_owned();
        if let Some(c) = caps.name("col") {
            loc.push(':');
            loc.push_str(c.as_str());
        }
        (f.as_str().trim().to_owned(), loc)
    });

    Some(Diagnostic {
        severity: sev,
        code: caps
            .name("code")
            .or_else(|| caps.name("code2"))
            .map(|c| c.as_str().to_owned()),
        location,
        message,
    })
}

pub(crate) struct StructuredLevel {
    pub(crate) severity: Severity,
    pub(crate) level: Option<String>,
    pub(crate) message: String,
}

/// Detect an explicitly-marked severity in a structured log line.
///
/// Handles the shapes that actually appear in service logs:
///
/// * katip:  `[ts][ns][Error][host][PID 1][ThreadId 2] "message"`
/// * katip bracket: `[ts][ns][Error] ...`
/// * logfmt: `time=... level=error msg="message"`
/// * Python: `ERROR:root:message`, `CRITICAL ...`
/// * bare:   `ERROR message`, `FATAL: message`
///
/// `Info` and `Debug` are ignored: they are the noise a summary exists to
/// skip.
pub(crate) fn parse_structured_level(t: &str) -> Option<StructuredLevel> {
    static KATIP: OnceLock<Regex> = OnceLock::new();
    static LOGFMT: OnceLock<Regex> = OnceLock::new();
    static BARE: OnceLock<Regex> = OnceLock::new();

    // katip's level bracket is one of the *leading* bracket groups:
    // `[timestamp][namespace][Error][host][PID n][ThreadId n] "message"`.
    // It must be anchored there — an unanchored search also matches an
    // `[Error]` quoted inside an embedded PR body or commit message, which is
    // how a 500k-line log turns prose into fake failures.
    let katip = KATIP.get_or_init(|| {
        Regex::new(
            r"^(?:\[[^\]]*\]){1,4}?\[(?P<level>Error|Warning|Fatal|Critical|Emergency|Alert)\](?P<rest>.*)$",
        )
        .unwrap()
    });
    if let Some(c) = katip.captures(t) {
        let sev = match &c["level"] {
            "Warning" => Severity::Warning,
            _ => Severity::Error,
        };
        // katip quotes and escapes its message (`"\"boom\""`, `\8212` for
        // non-ASCII), so unescape before extracting the quoted payload.
        let unescaped = unescape_haskell(&c["rest"]);
        let message = extract_quoted(&unescaped).unwrap_or_else(|| collapse(&unescaped));
        if message.is_empty() {
            return None;
        }
        return Some(StructuredLevel {
            severity: sev,
            level: Some(c["level"].to_owned()),
            message,
        });
    }

    // logfmt / JSON-ish key-value output.
    let logfmt = LOGFMT.get_or_init(|| {
        Regex::new(
            r#"(?:^|\s)(?:level|lvl|severity)=(?P<level>error|warn|warning|fatal|critical)(?:\s|$)"#,
        )
        .unwrap()
    });
    if let Some(c) = logfmt.captures(t) {
        let level = c["level"].to_lowercase();
        let sev = if level.starts_with('w') {
            Severity::Warning
        } else {
            Severity::Error
        };
        let message = find_kv_message(t).unwrap_or_else(|| collapse(t));
        return Some(StructuredLevel {
            severity: sev,
            level: Some(level),
            message,
        });
    }

    // Python logging and bare prefixes.
    let bare = BARE.get_or_init(|| {
        Regex::new(r"^(?:\S+ - )?(?P<level>ERROR|WARNING|CRITICAL|FATAL):?\s+(?P<msg>.+)$").unwrap()
    });
    if let Some(c) = bare.captures(t) {
        let level = c["level"].to_owned();
        let sev = if level == "WARNING" {
            Severity::Warning
        } else {
            Severity::Error
        };
        return Some(StructuredLevel {
            severity: sev,
            level: Some(level),
            message: c["msg"].trim().to_owned(),
        });
    }

    None
}

/// Undo Haskell `show`-style escaping, which katip applies to log messages.
///
/// Handles `\\`, `\"`, `\n`, `\t`, `\r` and decimal codepoint escapes like
/// `\8212`. Anything else is left alone so corrupt text stays visible rather
/// than silently vanishing.
fn unescape_haskell(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'\\' || i + 1 >= bytes.len() {
            // Copy one full char.
            let ch = s[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        let next = bytes[i + 1];
        match next {
            b'"' => {
                out.push('"');
                i += 2;
            }
            b'\\' => {
                out.push('\\');
                i += 2;
            }
            b'n' => {
                out.push('\n');
                i += 2;
            }
            b't' => {
                out.push('\t');
                i += 2;
            }
            b'r' => {
                out.push('\r');
                i += 2;
            }
            b'0'..=b'9' => {
                // Decimal codepoint: consume the digit run.
                let start = i + 1;
                let mut end = start;
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    end += 1;
                }
                match s[start..end].parse::<u32>().ok().and_then(char::from_u32) {
                    Some(ch) => {
                        out.push(ch);
                        i = end;
                    }
                    None => {
                        out.push('\\');
                        i += 1;
                    }
                }
            }
            _ => {
                out.push('\\');
                i += 1;
            }
        }
    }
    out
}

/// The payload of the outermost quoted string in `s`, if any.
///
/// katip emits `[host][PID 1][ThreadId 2] "message"`, and messages that
/// themselves contain quotes arrive double-quoted (`""msg""`) after
/// unescaping. Taking the first-to-last quote (rather than first-to-second)
/// and unwrapping repeated layers yields the actual message either way.
fn extract_quoted(s: &str) -> Option<String> {
    let first = s.find('"')?;
    let last = s.rfind('"')?;
    if last <= first {
        return None;
    }
    let mut inner = &s[first + 1..last];
    // Strip further quote layers introduced by escaping.
    while inner.len() >= 2 && inner.starts_with('"') && inner.ends_with('"') {
        inner = &inner[1..inner.len() - 1];
    }
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(collapse(trimmed))
    }
}

/// Value of a `msg="..."` or `message="..."` field.
fn find_kv_message(t: &str) -> Option<String> {
    for key in ["msg=", "message="] {
        if let Some(at) = t.find(key) {
            let after = &t[at + key.len()..];
            if let Some(q) = extract_quoted(after) {
                return Some(q);
            }
            let end = after.find(' ').unwrap_or(after.len());
            let v = after[..end].trim_matches('"');
            if !v.is_empty() {
                return Some(v.to_owned());
            }
        }
    }
    None
}

/// Does `file` look like a source path rather than arbitrary text before a
/// colon?
///
/// The diagnostic regex allows any non-space, non-colon prefix as a `file`, so
/// `[local] git commit -m 'fix: ...` can be mistaken for a location. A real
/// location has an extension, or a slash-separated path, and no brackets.
fn plausible_source_path(file: &str) -> bool {
    if file.is_empty() || file.contains(['[', ']', '"', '\'', ' ']) {
        return false;
    }
    // `Name.ext`, `dir/Name.ext`, `dir/Name`, `./Name`.
    let last = file.rsplit('/').next().unwrap_or(file);
    if last.is_empty() {
        return false;
    }
    let has_ext = last.rsplit_once('.').map(|(stem, ext)| {
        !stem.is_empty() && !ext.is_empty() && ext.chars().all(|c| c.is_ascii_alphanumeric())
    });
    let has_slash = file.contains('/');
    matches!(has_ext, Some(true)) || has_slash
}

/// Recognise the common test-failure line shapes.
///
/// Shared with the Actions summarizer: a `FAIL: <test>` line means the same
/// thing whether it appears in a plain build log or inside a CI job, and two
/// copies of these patterns drifted apart once already -- the Actions path
/// silently classified none of them, so every failing test in a CI run was
/// reported as an anonymous `Process completed with exit code 2`.
pub(crate) fn test_failure(t: &str) -> Option<(String, String)> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(concat!(
            r"^(?:",
            r"---\s+FAIL:\s+(?P<go>.+?)(?:\s+\(\d+\.\d+s\))?$",
            r"|FAILED\s+(?P<pytest>\S+)(?:\s+-\s+(?P<pymsg>.+))?$",
            r"|(?P<junit>FAIL|FAILED):\s*(?P<jmsg>.+)$",
            r"|(?P<dots>\S*\s*test\s+.*?\s+\.\.\.\s+FAILED)$",
            r"|(?P<bracket>\[\s*fail\s*\]\s*(?P<bmsg>.*))$",
            // vitest / jest: " × src/foo.test.ts > suite > case 12ms"
            r"|^(?:\s*)(?P<cross>[×✗✘])\s+(?P<cmsg>.+?)(?:\s+\d+(?:\.\d+)?\s*m?s)?$",
            r"|^(?:\s*)(?:FAIL|×)\s+(?P<vfile>\S+\.(?:test|spec)\.[jt]sx?)\s*>\s*(?P<vcase>.+)$",
            r")"
        ))
        .unwrap()
    });
    let caps = re.captures(t)?;
    let label = if let Some(m) = caps.name("go") {
        format!("FAIL {}", m.as_str().trim())
    } else if let Some(m) = caps.name("pytest") {
        let name = m.as_str().trim();
        match caps.name("pymsg") {
            Some(msg) => format!("FAILED {name} - {}", msg.as_str().trim()),
            None => format!("FAILED {name}"),
        }
    } else if let Some(m) = caps.name("jmsg") {
        format!("FAIL {}", m.as_str().trim())
    } else if let Some(m) = caps.name("dots") {
        m.as_str().trim().to_owned()
    } else if let Some(m) = caps.name("bmsg") {
        format!("FAIL {}", m.as_str().trim())
    } else if let Some(case) = caps.name("vcase") {
        format!("FAIL {} > {}", caps["vfile"].trim(), case.as_str().trim())
    } else if let Some(m) = caps.name("cmsg") {
        format!("FAIL {}", m.as_str().trim())
    } else {
        return None;
    };
    Some((label.clone(), label))
}

fn step_header(t: &str) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(concat!(
            r"^(?:",
            r"Run\s+(?P<run>\S.*)$",
            r"|==>\s+(?P<arrow>.*)$",
            r"|Building\s+(?P<build>\S.*)$",
            r"|Linking\s+(?P<link>\S.*)$",
            r")$"
        ))
        .unwrap()
    });
    let caps = re.captures(t)?;
    for name in ["run", "arrow", "build", "link"] {
        if let Some(m) = caps.name(name) {
            return Some(collapse(m.as_str()));
        }
    }
    None
}

fn summary_line(t: &str) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(concat!(
            r"(?:",
            // "test result: FAILED. 12 passed; 3 failed"
            r"^test result:\s+\w+\.",
            // "Tests:       3 failed, 10 passed"
            r"|^Tests:\s+\d+",
            // "3 tests failed", "1 error generated", "2 warnings emitted"
            r"|^\d+\s+(?:tests?|errors?|warnings?|failures?)\s+(?:failed|generated|emitted|found|passed)",
            // "10 passed, 2 failed"
            r"|^\d+\s+passed,\s+\d+\s+failed",
            // vitest: "Test Files  2 failed | 44 passed (46)",
            //         "Tests  3 failed | 2483 passed (2486)"
            r"|^Test Files\s+.*\d+\s+failed",
            r"|^Tests\s+.*\d+\s+failed",
            r"|^Tests:\s+.*\d+\s+failed",
            r")"
        ))
        .unwrap()
    });
    if re.is_match(t) {
        Some(collapse(t))
    } else {
        None
    }
}

/// Merge duplicates and produce final items.
fn build_items(source: &Source, found: Vec<Found>, opts: &SummaryOptions) -> Vec<Item> {
    // Preserve first-seen order while accumulating repeats.
    let mut order: Vec<usize> = Vec::new();
    let mut index: BTreeMap<String, usize> = BTreeMap::new();
    let mut merged: Vec<Found> = Vec::new();

    for f in found {
        if f.key.is_empty() {
            order.push(merged.len());
            merged.push(f);
            continue;
        }
        match index.get(&f.key) {
            Some(&at) => {
                let target: &mut Found = &mut merged[at];
                target.extras.extend(
                    f.extras
                        .iter()
                        .filter(|(k, _)| *k != "file" && *k != "log_location")
                        .map(|(k, v)| (*k, v.clone())),
                );
                for file in f.files {
                    if !target.files.contains(&file) {
                        target.files.push(file);
                    }
                }
                // Record the repeat on the item later; stash in extras as a
                // delimited list of byte offsets.
                let offsets = target
                    .extras
                    .iter()
                    .find(|(k, _)| *k == "repeat_offsets")
                    .map(|(_, v)| v.clone())
                    .unwrap_or_default();
                let entry = format!("{}:{}", f.span.start, f.span.end);
                let new = if offsets.is_empty() {
                    entry
                } else {
                    format!("{offsets};{entry}")
                };
                target.extras.retain(|(k, _)| *k != "repeat_offsets");
                target.extras.push(("repeat_offsets", new));
            }
            None => {
                index.insert(f.key.clone(), merged.len());
                order.push(merged.len());
                merged.push(f);
            }
        }
    }

    let mut items: Vec<Item> = merged
        .into_iter()
        .filter(|f| opts.wants_kind(f.kind))
        .map(|f| {
            let mut item = Item::new(f.kind, f.label, f.span).with_depth(f.depth);
            if let Some(s) = f.severity {
                item = item.with_severity(s);
            }
            for (k, v) in f.extras {
                if k == "repeat_offsets" {
                    for part in v.split(';') {
                        let mut it = part.split(':');
                        if let (Some(a), Some(b)) = (it.next(), it.next()) {
                            if let (Ok(a), Ok(b)) = (a.parse::<usize>(), b.parse::<usize>()) {
                                if Span::new(a, b) != item.span {
                                    item.repeats.push(Span::new(a, b));
                                }
                            }
                        }
                    }
                } else {
                    item = item.with_extra(k, v);
                }
            }
            item.occurrences = 1 + item.repeats.len() as u32;
            if item.occurrences > 1 {
                item.extras
                    .insert("occurrences".to_owned(), item.occurrences.to_string());
            }
            if f.files.len() > 1 {
                item.extras
                    .insert("files".to_owned(), f.files.len().to_string());
            }
            item.anchor(source);
            item
        })
        .collect();

    // Errors first when there is any error: the whole point of this summarizer
    // is that a caller can stop reading after the first few items. Otherwise
    // keep file order, which is the log's own narrative.
    let has_failure = items
        .iter()
        .any(|i| matches!(i.kind, ItemKind::Error | ItemKind::Failure));
    if has_failure {
        items.sort_by_key(|i| (i.kind.rank(), i.span.start));
    }

    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summarize(src: &str) -> Summary {
        let source = Source::from_text(src);
        CiLog.summarize(&source, &SummaryOptions::default())
    }

    fn labels(src: &str) -> Vec<String> {
        summarize(src).items.into_iter().map(|i| i.label).collect()
    }

    #[test]
    fn gh_error_and_group() {
        let src = "\
2024-01-01T00:00:00.0000000Z ##[group]Run cargo test
2024-01-01T00:00:01.0000000Z test foo ... ok
2024-01-01T00:00:02.0000000Z ##[endgroup]
2024-01-01T00:00:03.0000000Z ##[error]Process completed with exit code 1.
";
        let s = summarize(src);
        assert_eq!(
            s.metadata.get("log_kind").map(String::as_str),
            Some("github-actions")
        );
        assert_eq!(s.metadata.get("errors").map(String::as_str), Some("1"));
        let items = s.items;
        assert!(items
            .iter()
            .any(|i| i.kind == ItemKind::Section && i.label == "Run cargo test"));
        assert!(items.iter().any(|i| i.kind == ItemKind::Error));
    }

    #[test]
    fn ghc_error_with_location() {
        let src = "src/Foo.hs:12:5: error: [GHC-12345] Not in scope: `bar'\n";
        let s = summarize(src);
        let e = &s.items[0];
        assert_eq!(e.kind, ItemKind::Error);
        assert_eq!(e.extras.get("file").map(String::as_str), Some("src/Foo.hs"));
        assert_eq!(
            e.extras.get("log_location").map(String::as_str),
            Some("12:5")
        );
        assert_eq!(e.extras.get("code").map(String::as_str), Some("GHC-12345"));
        assert!(e.label.contains("Not in scope"));
    }

    #[test]
    fn rustc_error_with_location_and_trace() {
        let src = "\
error[E0308]: mismatched types
 --> src/main.rs:4:9
  |
4 |     let x: u8 = 300;
  |            ^^ expected `u8`, found integer
";
        let s = summarize(src);
        let e = &s.items[0];
        assert_eq!(e.kind, ItemKind::Error);
        assert_eq!(e.extras.get("code").map(String::as_str), Some("E0308"));
        // The span covers the whole compiler block.
        assert_eq!(e.first_line, 1);
        assert_eq!(e.last_line, 5);
    }

    #[test]
    fn warning_is_distinct_from_error() {
        let src = "src/A.hs:1:1: warning: [-Wunused-imports] unused import\n";
        let s = summarize(src);
        assert_eq!(s.items[0].kind, ItemKind::Warning);
        assert_eq!(s.metadata.get("warnings").map(String::as_str), Some("1"));
    }

    #[test]
    fn duplicate_errors_collapse() {
        let mut src = String::new();
        for i in 0..50 {
            src.push_str(&format!(
                "module{i}.hs:1:1: error: Could not find module `Shared'\n"
            ));
        }
        let s = summarize(&src);
        assert_eq!(s.items.len(), 1);
        let e = &s.items[0];
        assert_eq!(e.occurrences, 50);
        assert_eq!(e.repeats.len(), 49);
        assert_eq!(e.extras.get("files").map(String::as_str), Some("50"));
        assert_eq!(s.metadata.get("errors").map(String::as_str), Some("50"));
        assert_eq!(
            s.metadata.get("unique_errors").map(String::as_str),
            Some("1")
        );
    }

    #[test]
    fn cargo_test_failures() {
        let src = "\
running 12 tests
test a ... ok
test b ... FAILED
failures:
    b
test result: FAILED. 11 passed; 1 failed; 0 ignored
";
        let l = labels(src);
        assert!(l.iter().any(|s| s.contains("test b")), "{l:?}");
        assert!(l.iter().any(|s| s.starts_with("test result:")), "{l:?}");
    }

    #[test]
    fn go_test_failure() {
        let src = "--- FAIL: TestFoo (0.00s)\n";
        let l = labels(src);
        assert_eq!(l, vec!["FAIL TestFoo"]);
    }

    #[test]
    fn pytest_failure() {
        let src = "FAILED tests/test_api.py::test_status - AssertionError: 500 != 200\n";
        let l = labels(src);
        assert!(
            l[0].starts_with("FAILED tests/test_api.py::test_status"),
            "{l:?}"
        );
    }

    #[test]
    fn plain_prose_error_is_ignored() {
        let src = "error handling was skipped because the config was missing but that is fine for now and we do not care at all about it honestly\n";
        let s = summarize(src);
        assert!(
            s.items.is_empty(),
            "{:?}",
            s.items.iter().map(|i| &i.label).collect::<Vec<_>>()
        );
    }

    #[test]
    fn errors_sort_before_structure() {
        let src = "\
##[group]Run build
##[group]Compile
##[error]boom
##[endgroup]
##[endgroup]
";
        let s = summarize(src);
        assert_eq!(s.items[0].kind, ItemKind::Error);
    }

    #[test]
    fn byte_spans_are_accurate() {
        let src = "noise line\nsrc/A.hs:3:1: error: bad\nmore noise\n";
        let source = Source::from_text(src);
        let s = CiLog.summarize(&source, &SummaryOptions::default());
        let e = &s.items[0];
        // The trailing newline is absorbed so the next item starts flush; the
        // diagnostic line itself is unchanged.
        assert_eq!(source.slice(e.span).trim_end(), "src/A.hs:3:1: error: bad");
    }

    #[test]
    fn ansi_escapes_do_not_break_matching() {
        // vitest/pytest emit colored output; escapes between words would
        // otherwise defeat every pattern.
        let src = "\u{1b}[31mFAILED\u{1b}[39m tests/test_x.py::test_y\n";
        let l = labels(src);
        assert!(l.iter().any(|s| s.contains("test_x.py")), "{l:?}");
    }

    #[test]
    fn vitest_failure_and_summary() {
        let src = "\u{1b}[31m \u{00d7} \u{1b}[39m src/a.test.ts > does a thing \u{1b}[32m12\u{1b}[2mms\u{1b}[22m\n\
                   \u{1b}[2m      Tests \u{1b}[22m \u{1b}[31m3 failed\u{1b}[39m | 10 passed\n";
        let l = labels(src);
        assert!(
            l.iter()
                .any(|s| s.starts_with("FAIL src/a.test.ts > does a thing")),
            "{l:?}"
        );
        assert!(l.iter().any(|s| s.contains("3 failed")), "{l:?}");
    }

    #[test]
    fn katip_structured_levels_are_found() {
        let src = "\
[2026-10-19 16:55:23][app.ns][Error][host][PID 1][ThreadId 2] \"writer daemon died\"
[2026-10-19 16:55:24][app.ns][Info][host][PID 1][ThreadId 2] \"all good\"
[2026-10-19 16:55:25][app.ns][Warning][host][PID 1][ThreadId 2] \"low disk\"
";
        let s = summarize(src);
        let errs: Vec<&Item> = s
            .items
            .iter()
            .filter(|i| i.kind == ItemKind::Error)
            .collect();
        assert_eq!(
            errs.len(),
            1,
            "{:?}",
            s.items.iter().map(|i| &i.label).collect::<Vec<_>>()
        );
        assert_eq!(errs[0].label, "writer daemon died");
        let warns: Vec<&Item> = s
            .items
            .iter()
            .filter(|i| i.kind == ItemKind::Warning)
            .collect();
        assert_eq!(warns.len(), 1);
        // Info lines are the noise a summary exists to skip.
        assert!(!s.items.iter().any(|i| i.label.contains("all good")));
    }

    #[test]
    fn katip_escaped_and_double_quoted_message() {
        let src = "\
[2026-10-19 16:55:23][app][Error][host][PID 6][ThreadId 1] \"\\\"plainTurn failed: blocked\\\"\"
";
        let l = labels(src);
        assert_eq!(l, vec!["plainTurn failed: blocked"], "{l:?}");
    }

    #[test]
    fn katip_unicode_escape_decoded() {
        let src = "\
[2026-10-17 13:38:27][app][Warning][host][PID 3][ThreadId 1] \"binding to 0.0.0.0 \\8212 reachable\"
";
        let l = labels(src);
        assert!(l[0].contains('\u{2014}'), "{l:?}");
        assert!(!l[0].contains("8212"), "{l:?}");
    }

    #[test]
    fn error_quoted_inside_a_commit_message_is_not_a_diagnostic() {
        // This shape appears constantly: a git commit whose body quotes a CI
        // failure. It is not itself a failure.
        let src = "\
[2026-10-23 18:29:31][app][Debug][host][PID 1][ThreadId 2] \"[local] git commit -m 'fix: make build-backend fail while compiling the test suite:\n  test/Katip.hs:17:1: error:\n      Failed to load interface file'\"
";
        let s = summarize(src);
        assert!(
            s.items.iter().all(|i| i.kind != ItemKind::Error),
            "{:?}",
            s.items
                .iter()
                .map(|i| (&i.kind, &i.label))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn no_such_file_in_prose_is_not_an_error() {
        let src = "commit body mentions No such file or directory but the command succeeded\n";
        let s = summarize(src);
        assert!(
            s.items.is_empty(),
            "{:?}",
            s.items.iter().map(|i| &i.label).collect::<Vec<_>>()
        );
    }

    #[test]
    fn huge_log_is_cheap() {
        // 200k lines of noise with three errors buried in it.
        let mut src = String::with_capacity(4 << 20);
        for i in 0..100_000 {
            src.push_str(&format!("compiling unit {i} ok\n"));
            if i == 500 {
                src.push_str("a.hs:1:1: error: first failure\n");
            }
            if i == 5000 {
                src.push_str("b.hs:2:2: error: second failure\n");
            }
            if i == 90_000 {
                src.push_str("c.hs:3:3: error: third failure\n");
            }
        }
        let source = Source::from_text(&src);
        let s = CiLog.summarize(&source, &SummaryOptions::default());
        assert_eq!(s.items.len(), 3);
        assert!(s.items.iter().all(|i| i.kind == ItemKind::Error));
        assert_eq!(s.metadata.get("errors").map(String::as_str), Some("3"));
    }

    // ── gh run view --log: panic diagnosis ────────────────────────────────
    //
    // Regression tests for the format `gh run view --log` produces, which is
    // what people actually paste into a session: every line carries
    // `<job>\t<step>\t<timestamp>Z `. Two separate bugs hid real failures:
    //
    //   1. the prefix was never stripped, so a line never *started* with
    //      anything a pattern recognized;
    //   2. continuation detection judged indentation on the raw line, so the
    //      `assertion ...` line after a panic looked unrelated.
    //
    // Together they made `--failures-only` report a Rust test panic as a bare
    // header with no explanation — the one line that says what broke.

    const GH_LOG: &str = concat!(
        "coverage\tRun tests under coverage\t2026-12-13T20:40:39.1000000Z running 3 tests\n",
        "coverage\tRun tests under coverage\t2026-12-13T20:40:40.5831021Z test counts_match ... ok\n",
        "coverage\tRun tests under coverage\t2026-12-13T20:40:40.5831321Z thread 'counts_match' (3921) panicked at tests/a.rs:168:13:\n",
        "coverage\tRun tests under coverage\t2026-12-13T20:40:40.5832330Z assertion `left == right` failed: c/example.c: agr found 4 matches, rg found 0\n",
        "coverage\tRun tests under coverage\t2026-12-13T20:40:40.5832916Z   left: 4\n",
        "coverage\tRun tests under coverage\t2026-12-13T20:40:40.5833128Z  right: 0\n",
        "coverage\tRun tests under coverage\t2026-12-13T20:40:40.5900000Z test result: FAILED. 2 passed; 1 failed\n",
    );

    #[test]
    fn gh_run_view_prefix_is_stripped() {
        // The timestamp is what follows the two tabs; the job and step are
        // carried as item extras and must not be repeated in the label.
        assert_eq!(
            strip_timestamp("coverage\tRun tests\t2026-12-13T20:40:40.5Z hello world"),
            "hello world"
        );
        // A log that merely contains tabs but no timestamp is left alone.
        let plain = "col1\tcol2\tsomething";
        assert_eq!(strip_timestamp(plain), plain);
    }

    #[test]
    fn rust_panic_in_gh_log_is_found() {
        let s = summarize(GH_LOG);
        let p = s
            .items
            .iter()
            .find(|i| i.kind == ItemKind::Error && i.label.contains("panicked at"))
            .expect("the panic must be reported");
        // One line is where it panicked; the span must also cover the why.
        assert_eq!(
            (p.first_line, p.last_line),
            (3, 6),
            "span must absorb the assertion block"
        );
    }

    #[test]
    fn panic_label_carries_the_diagnosis() {
        // The point of the change: the failure item is self-contained. A reader
        // of `--failures-only` should not have to open the log to learn why.
        let s = summarize(GH_LOG);
        let p = s
            .items
            .iter()
            .find(|i| i.label.contains("panicked at"))
            .expect("the panic must be reported");
        assert!(
            p.label.contains("assertion `left == right` failed"),
            "label must carry the assertion text, got: {}",
            p.label
        );
        assert!(
            p.label.contains("found 4 matches"),
            "label must carry the concrete counts, got: {}",
            p.label
        );
    }

    #[test]
    fn a_lone_panic_keeps_a_one_line_label() {
        // No explanation follows, so do not invent one.
        let src = "2026-12-13T00:00:00Z thread 'x' (7) panicked at src/a.rs:1:1:\n\
                   2026-12-13T00:00:01Z test result: FAILED. 0 passed; 1 failed\n";
        let s = summarize(src);
        let p = s
            .items
            .iter()
            .find(|i| i.label.contains("panicked at"))
            .expect("the panic must be reported");
        assert!(
            !p.label.contains("assertion "),
            "no explanation to fold in, got: {}",
            p.label
        );
    }

    #[test]
    fn a_quoted_panic_is_not_a_failure() {
        // A commit message or fixture quoting a panic is not a CI failure.
        let src = "2026-12-13T00:00:00Z commit body says \"thread 'x' panicked at src/a.rs:1:1:\"\n";
        let s = summarize(src);
        assert!(
            !s.items.iter().any(|i| i.label.contains("panicked at")),
            "quoted panic must not be reported as a failure"
        );
    }
}
