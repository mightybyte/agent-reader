//! Unified diff / patch summarizer.
//!
//! A diff is the one format in the corpus that is *already* structured: `git
//! diff` and `diff -u` emit a header per file and a header per hunk, so this is
//! pattern matching rather than scanning. What it buys is the difference between
//! a review file that reads as 47 lines per unnamed section and one that reads
//! as "9 files, 41 hunks, and the three that touch tests".
//!
//! ## Items
//!
//! | source line | item | label |
//! | --- | --- | --- |
//! | `diff --git a/x b/x`, or a bare `--- ` / `+++ ` pair | `file` | the path, `a/`/`b/` stripped |
//! | `@@ -a,b +c,d @@ context` | `hunk` | `context` |
//! | `rename from`/`rename to`, `copy from`/`copy to` | `rename` | `old → new` |
//! | `old mode`/`new mode`, `new file mode`, `deleted file mode` | `mode` | `100644 → 100755`, `new file 100644`, … |
//! | `Binary files … differ`, `GIT binary patch` | `binary` | the path |
//!
//! A `file` item's span runs to the end of its section, so `-x path/to/file` on a
//! diff returns that whole file's diff. Its hunks and headers nest inside it,
//! which is the same parent/child shape the Actions summarizer uses for
//! job → step → diagnostic.
//!
//! Extras: `hunks`, `added`, `removed` on a `file`; `added`, `removed` and `at`
//! on a `hunk`. `at` is the hunk's new-file range in git's notation (`42,7`), so
//! a caller can hand it straight to `git log -L` or an editor — the *label* is a
//! function name, and a name is not an address.
//!
//! ## The hazards, and what stops each
//!
//! * **`+++`/`---` are not content.** Outside a body they are file headers; read
//!   as `+`/`-` lines they inflate a hunk's counts by one at each end.
//! * **A body can contain anything**, including a line that reads
//!   `diff --git a/x b/x` or `@@ -1,2 +1,2 @@` — a doc line showing someone how a
//!   diff looks. So the body length comes from the `@@` header's own counts,
//!   never from recognising header-shaped lines. That one rule is why the added
//!   `diff --git` line in `tests/fixtures/diff/hostile.diff` does not invent a
//!   file.
//! * **A hunk's context can contain `@@`.** `@@ -1,3 +1,4 @@ def f(): # @@` is a
//!   legal header; the context is what follows the *closing* run of `@`, and only
//!   a run as long as the opening one closes it.
//! * **`\ No newline at end of file` is not content.** It carries no `+`/`-` and
//!   does not count against the declared totals, but it does belong to the hunk.
//! * **Binary and mode-only diffs have no hunks at all** — a `file` item plus a
//!   `binary` or `mode` item, and nothing else. Seeing `hunks: 0` next to a
//!   `binary` sibling answers the question; seeing an empty list does not.
//! * **Renames have no hunks either**, and only the `diff --git` line carries
//!   both paths.
//!
//! ## Resynchronisation
//!
//! The counts are authoritative, which is what a truncated or hand-edited patch
//! can invalidate. So a column-0 `diff --git` / `Index: ` / `@@` ends a body
//! early: every line of a real body begins with a prefix byte (` `, `+`, `-`), so
//! seeing one of those at column 0 is proof the counts were wrong. The same
//! markers bound a combined (`@@@`) diff, whose counts do not map onto body lines
//! at all, and a base85 payload, which also ends at a blank line.
//!
//! The one case this cannot cover is a *non-git* diff whose hunk counts are wrong
//! and whose next file begins with a bare `--- `/`+++ ` pair: those lines carry
//! `-`/`+` prefixes, so they are indistinguishable from content without the
//! counts to trust. The file boundary is then missed and the following hunks are
//! attributed to the previous file. Counts are wrong only in a truncated or
//! hand-edited file, and git-format diffs — the ones review tools produce — still
//! resynchronise on `diff --git`.
//!
//! ## git-format-patch / email headers
//!
//! A patch from `git format-patch` is an email: `From <sha>`, `From:`, `Date:`,
//! `Subject:`, a body, a `---` separator, a diffstat, then the diff. None of that
//! is itemised. It is prose, and this tool has no vocabulary for "how much of an
//! email to summarize"; inventing a `subject` kind would put an unfilterable item
//! in every patch's summary. The preamble is simply bytes before the first item,
//! which is the region every summary is allowed to leave unclaimed. Nothing is
//! misparsed: `---` alone is the email separator and `--- ` with a trailing space
//! is a file header, so the diffstat is not read as a diff. A `--- a/x` / `+++ b/x`
//! pair *quoted inside the commit message* must be indented to survive the mail
//! transport (a column-0 pair would end the message), and indented lines are not
//! headers, so they are not read as files either.

use crate::item::{Item, ItemKind};
use crate::scan::{collapse, truncate};
use crate::source::{Source, Span};
use crate::summarize::{Summarize, SummaryOptions};
use crate::Summary;

pub struct Diff;

/// Longest label a hunk or header may carry. The same budget as the log
/// summarizers, so one pathological `@@` context cannot push a whole summary's
/// width out by itself.
const MAX_LABEL: usize = 200;

impl Summarize for Diff {
    fn name(&self) -> &'static str {
        "diff"
    }

    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary {
        let sections = parse(source);
        let mut items: Vec<Item> = Vec::new();

        // Counted before `wants_kind` filters anything: `metadata.files` is a
        // fact about the diff, not about the reader's filter, and a report that
        // says "3 files" after `-k hunk` has to mean it.
        let mut totals = Tally::default();

        for section in &sections {
            let hunk_count = section.hunks.len();
            totals.files += 1;
            totals.hunks += hunk_count;
            totals.added += section.added;
            totals.removed += section.removed;
            totals.binary += usize::from(section.binary.is_some());
            totals.renames += usize::from(section.rename.is_some());
            totals.modes += section.modes.len();

            let span = source.span_of_lines(section.first_line, section.last_content);
            let mut item = Item::new(ItemKind::File, section.label(), span)
                .with_extra("hunks", hunk_count.to_string())
                .with_extra("added", section.added.to_string())
                .with_extra("removed", section.removed.to_string());
            if section.rename.is_some() {
                item = item.with_extra("renamed", "true");
            }
            if section.binary.is_some() {
                item = item.with_extra("binary", "true");
            }
            push(&mut items, item, source, opts);

            // Headers in line order, then hunks in line order. A rename or a
            // mode change is the whole answer for a section with no hunks.
            let mut headers: Vec<(usize, ItemKind, String, Span)> = Vec::new();
            if let Some((first, last, label)) = &section.rename {
                headers.push((
                    *first,
                    ItemKind::Rename,
                    label.clone(),
                    source.span_of_lines(*first, *last),
                ));
            }
            for (first, label) in &section.modes {
                headers.push((
                    *first,
                    ItemKind::ModeChange,
                    label.clone(),
                    source.span_of_lines(*first, *first),
                ));
            }
            if let Some((first, last, label)) = &section.binary {
                headers.push((
                    *first,
                    ItemKind::Binary,
                    label.clone(),
                    source.span_of_lines(*first, *last),
                ));
            }
            headers.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
            for (_, kind, label, span) in headers {
                push(&mut items, Item::new(kind, label, span), source, opts);
            }

            for hunk in &section.hunks {
                let span = source.span_of_lines(hunk.first_line, hunk.last_line);
                let mut item = Item::new(ItemKind::Hunk, hunk.label.clone(), span)
                    .with_extra("added", hunk.added.to_string())
                    .with_extra("removed", hunk.removed.to_string());
                if let Some(at) = hunk.new.notation() {
                    item = item.with_extra("at", at);
                }
                push(&mut items, item, source, opts);
            }
        }

        Summary::new(source, self.name(), items)
            .with_metadata("files", totals.files.to_string())
            .with_metadata("hunks", totals.hunks.to_string())
            .with_metadata("added", totals.added.to_string())
            .with_metadata("removed", totals.removed.to_string())
            .with_metadata("renames", totals.renames.to_string())
            .with_metadata("mode_changes", totals.modes.to_string())
            .with_metadata("binary", totals.binary.to_string())
    }
}

/// Anchor an item and apply the `-k` filter.
fn push(items: &mut Vec<Item>, mut item: Item, source: &Source, opts: &SummaryOptions) {
    item.anchor(source);
    if opts.wants_kind(item.kind) {
        items.push(item);
    }
}

#[derive(Default)]
struct Tally {
    files: usize,
    hunks: usize,
    added: usize,
    removed: usize,
    renames: usize,
    modes: usize,
    binary: usize,
}

// ---- the parse ----

/// One file's section of the diff, while it is still being scanned.
struct Section {
    /// 1-based line the section starts on: the `diff --git` line, or the `--- `
    /// line for a diff with no git header.
    first_line: usize,
    /// How much of the `--- `/`+++ ` pair this section has consumed. A later
    /// `--- ` is read against this: the other half of the same header, or the
    /// start of a different file.
    header: Header,
    /// Last line that belongs to the section. The file item ends here, so a
    /// patch's email trailer stays outside its span.
    last_content: usize,
    /// Path from a `--- `/`+++ ` header, prefix included, as git wrote it.
    old_path: Option<String>,
    new_path: Option<String>,
    /// Label from an svn-style `Index: path`, which is nicer than either header.
    index_label: Option<String>,
    /// `(first line, last line, "old → new")`.
    rename: Option<(usize, usize, String)>,
    /// `(line, label)` per mode header.
    modes: Vec<(usize, String)>,
    /// `(first line, last line, label)`.
    binary: Option<(usize, usize, String)>,
    hunks: Vec<Hunk>,
    added: usize,
    removed: usize,
}

impl Section {
    fn new(first_line: usize, index_label: Option<String>) -> Section {
        Section {
            first_line,
            header: Header::None,
            last_content: first_line,
            old_path: None,
            new_path: None,
            index_label,
            rename: None,
            modes: Vec::new(),
            binary: None,
            hunks: Vec::new(),
            added: 0,
            removed: 0,
        }
    }

    /// The path this section is labelled with.
    ///
    /// `+++` wins over `---` because it names where the file is *now* — the path
    /// a reader has to open. `/dev/null` is never a label: a new file's old side
    /// and a deleted file's new side are both null, and in each case the other
    /// side is the answer.
    fn label(&self) -> String {
        for candidate in [&self.new_path, &self.old_path] {
            if let Some(path) = candidate {
                return path.clone();
            }
        }
        if let Some(label) = &self.index_label {
            return label.clone();
        }
        "(unnamed file)".to_owned()
    }
}

/// How much of a file header's `--- `/`+++ ` pair a section has consumed.
///
/// This is what distinguishes the two roles of a `--- ` line. Inside a file's
/// header it is the old side; anywhere else it begins a new file, because a
/// unified diff has exactly one such pair per file and `diff -u` writes no other
/// marker to tell them apart.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Header {
    /// No `--- ` seen yet.
    None,
    /// `--- ` seen, `+++ ` awaited.
    Old,
    /// Both sides seen; a second `--- ` starts a new file.
    Done,
}

/// One `@@` block.
struct Hunk {
    first_line: usize,
    last_line: usize,
    added: usize,
    removed: usize,
    label: String,
    new: Range,
}

/// One `±start[,count]` range from a hunk header.
///
/// `count` is optional because `@@ -5 +5 @@` means one line and git omits the
/// `,1`. Keeping "absent" distinct from "1" buys nothing for counting and
/// everything for `extras.at`, which is meant to be readable as the header git
/// would have printed.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct Range {
    start: usize,
    count: Option<usize>,
}

impl Range {
    /// How many body lines this side accounts for.
    fn lines(self) -> usize {
        self.count.unwrap_or(1)
    }

    /// git's notation for the range, or `None` for a side that adds nothing
    /// (`@@ -1,3 +0,0 @@` on a deletion has no new-file position to name).
    fn notation(self) -> Option<String> {
        match self.count {
            Some(c) => Some(format!("{},{}", self.start, c)),
            None if self.start > 0 => Some(self.start.to_string()),
            None => None,
        }
    }
}

/// Where in a hunk body the scanner is.
///
/// This *is* the state that keeps a hunk from swallowing the next file: a body
/// runs for exactly the number of lines its header declared.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Body {
    /// Not in a body.
    None,
    /// `n` content lines remain, from `@@ -a,b +c,d @@`.
    Counted(usize),
    /// The declared counts are satisfied; only `\ No newline …` markers may
    /// still belong to the hunk.
    Tail,
    /// A combined diff (`@@@ … @@@`) or a header whose counts could not be
    /// parsed: the body ends at the next marker that cannot be content.
    Uncounted,
    /// A `GIT binary patch` payload, whose base85 lines can begin with `+` or
    /// `-`, so prefixes mean nothing there either.
    Binary,
}

/// Parse the whole document into sections.
fn parse(source: &Source) -> Vec<Section> {
    let lines: Vec<&str> = (1..=source.line_count())
        .map(|k| source.line_text(k))
        .collect();

    let mut sections: Vec<Section> = Vec::new();
    let mut cur: Option<Section> = None;
    let mut pending_index: Option<String> = None;
    let mut body = Body::None;
    let mut i = 0usize;

    while i < lines.len() {
        let line = lines[i];
        let n = i + 1;

        // ---- inside a hunk body or a binary payload ----
        if body != Body::None {
            if is_body_marker(line) {
                // Counts were wrong, or the payload is over. Reprocess this
                // line as structure rather than consuming it.
                body = Body::None;
                continue;
            }

            let marker = line.starts_with('\\');
            let prefixed = matches!(line.as_bytes().first(), Some(b'+' | b'-' | b' '));

            let accept = match body {
                Body::None => false,
                Body::Tail => marker,
                Body::Binary => !line.trim().is_empty(),
                // A `\ No newline at end of file` marker belongs to whichever
                // hunk it follows, and one can appear *before* the counts are
                // spent (`-a` / marker / `+b` / marker). So it is accepted in a
                // counted body too — it simply does not spend a count, below.
                //
                // An empty line is a context line whose single leading space was
                // stripped somewhere in the pipeline; treating it as the end of
                // the hunk would silently truncate the body.
                Body::Counted(_) | Body::Uncounted => prefixed || marker || line.is_empty(),
            };

            if !accept {
                body = Body::None;
                continue;
            }

            if let Some(section) = cur.as_mut() {
                section.last_content = n;
                if body == Body::Binary {
                    if let Some((_, last, _)) = section.binary.as_mut() {
                        *last = n;
                    }
                } else if let Some(hunk) = section.hunks.last_mut() {
                    hunk.last_line = n;
                    if line.starts_with('+') {
                        hunk.added += 1;
                        section.added += 1;
                    } else if line.starts_with('-') {
                        hunk.removed += 1;
                        section.removed += 1;
                    }
                }
            }
            if let Body::Counted(remaining) = body {
                // A `\` marker is not a content line, so it does not spend one
                // of the header's counts.
                if !marker {
                    body = next_body(remaining);
                }
            }
            i += 1;
            continue;
        }

        // ---- structure ----
        if is_git_header(line) {
            close(&mut sections, &mut cur);
            let mut section = Section::new(n, pending_index.take());
            // The header names both paths, and for a rename or a mode-only
            // change it is the *only* place either path appears — there are no
            // `--- `/`+++ ` lines to defer to.
            if let Some((old, new)) = split_git_header(git_header_paths(line)) {
                section.old_path = path_from_header(&old);
                section.new_path = path_from_header(&new);
            }
            cur = Some(section);
            i += 1;
            continue;
        }

        if let Some(rest) = line.strip_prefix("Index: ") {
            // svn's `Index: path` names the file better than the `---`/`+++` pair
            // that follows it, which carries revision annotations. It closes any
            // open section, but the section itself starts at the `--- ` line.
            close(&mut sections, &mut cur);
            pending_index = Some(sanitize(rest.trim()));
            i += 1;
            continue;
        }

        if let Some(rest) = line.strip_prefix("--- ") {
            // The first `--- `/`+++ ` pair completes the header of the section a
            // `diff --git` line already opened. A pair arriving after that is a
            // different file — how `diff -u` and `svn diff` separate files, since
            // neither writes a `diff --git` marker.
            match cur.as_mut() {
                Some(section) if section.header == Header::None => {
                    section.old_path = path_from_header(rest);
                    section.header = Header::Old;
                    section.last_content = n;
                }
                _ => {
                    close(&mut sections, &mut cur);
                    let mut section = Section::new(n, pending_index.take());
                    section.old_path = path_from_header(rest);
                    section.header = Header::Old;
                    cur = Some(section);
                }
            }
            i += 1;
            continue;
        }

        if let Some(rest) = line.strip_prefix("+++ ") {
            if let Some(section) = cur.as_mut() {
                section.new_path = path_from_header(rest);
                // `/dev/null` yields no path; the side that exists still names
                // the file, so `Done` is recorded either way.
                section.header = Header::Done;
                section.last_content = n;
            }
            i += 1;
            continue;
        }

        if let Some(rest) = rename_from(line) {
            let from = sanitize(rest);
            // The `to` line is the next one in every real diff; record the pair
            // when it is there and the path alone when it is not.
            let to = lines
                .get(i + 1)
                .and_then(|l| rename_to(l))
                .map(sanitize);
            if let Some(section) = cur.as_mut() {
                let label = match &to {
                    Some(to) => format!("{from} → {to}"),
                    None => from,
                };
                let last = if to.is_some() { n + 1 } else { n };
                section.rename = Some((n, last, label));
                section.last_content = last;
            }
            i += if to.is_some() { 2 } else { 1 };
            continue;
        }

        if let Some(rest) = line.strip_prefix("old mode ") {
            let old = sanitize(rest);
            let next = lines.get(i + 1).and_then(|l| l.strip_prefix("new mode "));
            if let Some(section) = cur.as_mut() {
                let label = match next {
                    Some(new) => format!("{old} → {}", sanitize(new)),
                    None => old,
                };
                section.modes.push((n, label));
                section.last_content = if next.is_some() { n + 1 } else { n };
            }
            i += if next.is_some() { 2 } else { 1 };
            continue;
        }

        if let Some(label) = mode_header(line) {
            if let Some(section) = cur.as_mut() {
                section.modes.push((n, label));
                section.last_content = n;
            }
            i += 1;
            continue;
        }

        if line.starts_with("GIT binary patch") {
            if let Some(section) = cur.as_mut() {
                let label = section.label();
                section.binary = Some((n, n, label));
                section.last_content = n;
            }
            body = Body::Binary;
            i += 1;
            continue;
        }

        if line.starts_with("Binary files ") && line.ends_with(" differ") {
            if let Some(section) = cur.as_mut() {
                let label = section.label();
                section.binary = Some((n, n, label));
                section.last_content = n;
            }
            i += 1;
            continue;
        }

        if line.starts_with("@@") {
            if let Some(section) = cur.as_mut() {
                let parsed = parse_hunk_header(line);
                let new = parsed
                    .as_ref()
                    .map(|(_, new, _, _)| *new)
                    .unwrap_or_default();
                let label = match &parsed {
                    Some((_, _, _, context)) if !context.is_empty() => context.clone(),
                    // No function context: the only useful thing left to say is
                    // where in the new file the hunk lands.
                    _ => new
                        .notation()
                        .map(|at| format!("+{at}"))
                        .unwrap_or_else(|| "(no context)".to_owned()),
                };
                section.hunks.push(Hunk {
                    first_line: n,
                    last_line: n,
                    added: 0,
                    removed: 0,
                    label,
                    new,
                });
                section.last_content = n;
                body = match parsed {
                    // A `@@` line is a hunk header in every dialect, so it gets
                    // an item even when its counts do not parse: dropping it
                    // would hide a region for no gain.
                    Some((old, new, false, _)) => Body::Counted(old.lines() + new.lines()),
                    _ => Body::Uncounted,
                };
            }
            i += 1;
            continue;
        }

        i += 1;
    }

    close(&mut sections, &mut cur);
    sections
}

/// Decrement a counted body, arriving at [`Body::Tail`] when it is spent.
fn next_body(remaining: usize) -> Body {
    match remaining.checked_sub(1) {
        None | Some(0) => Body::Tail,
        Some(n) => Body::Counted(n),
    }
}

fn close(sections: &mut Vec<Section>, cur: &mut Option<Section>) {
    if let Some(section) = cur.take() {
        sections.push(section);
    }
}

fn is_git_header(line: &str) -> bool {
    line.starts_with("diff --git ")
        || line.starts_with("diff --cc ")
        || line.starts_with("diff --combined ")
}

/// The text after the `diff --git ` / `diff --cc ` / `diff --combined ` keyword.
fn git_header_paths(line: &str) -> &str {
    let keyword_end = line[..].find(' ').map(|i| i + 1).unwrap_or(line.len());
    &line[keyword_end..]
}

/// A column-0 line that cannot be hunk content in any dialect.
///
/// Every line of a unified-diff body begins with a prefix byte — a space for
/// context, `+` for an addition, `-` for a removal (or the wider sets combined
/// diffs use) — so these three at column 0 are proof that a body has ended:
/// the header's counts were wrong, or there were no usable counts to begin with.
fn is_body_marker(line: &str) -> bool {
    is_git_header(line) || line.starts_with("Index: ") || line.starts_with("@@")
}

fn rename_from(line: &str) -> Option<&str> {
    line.strip_prefix("rename from ")
        .or_else(|| line.strip_prefix("copy from "))
        .map(str::trim)
}

fn rename_to(line: &str) -> Option<&str> {
    line.strip_prefix("rename to ")
        .or_else(|| line.strip_prefix("copy to "))
        .map(str::trim)
}

/// Parse a `@@` / `@@@` hunk header into `(old, new, combined, context)`.
///
/// The context is everything after the **closing** run of `@`, which is what
/// makes `@@ -1,3 +1,4 @@ def f(): # @@` work: only a run at least as long as
/// the opening one closes the header, so an `@@` inside the context is text.
fn parse_hunk_header(line: &str) -> Option<(Range, Range, bool, String)> {
    let open = line.bytes().take_while(|b| *b == b'@').count();
    if open < 2 {
        return None;
    }
    let marker = "@".repeat(open);
    let after = &line[open..];
    let close_at = after.find(&marker)?;
    let middle = &after[..close_at];
    let context = sanitize(&after[close_at + open..]);

    let (mut old, mut new) = (Range::default(), Range::default());
    let mut matched = false;
    for token in middle.split_whitespace() {
        let (sign, rest) = match token.as_bytes().first() {
            Some(b'-') => ('-', &token[1..]),
            Some(b'+') => ('+', &token[1..]),
            _ => continue,
        };
        let Some(range) = parse_range(rest) else {
            continue;
        };
        matched = true;
        match sign {
            '-' => old = range,
            _ => new = range,
        }
    }
    if !matched {
        return None;
    }
    Some((old, new, open > 2, context))
}

/// Parse `start[,count]`.
fn parse_range(text: &str) -> Option<Range> {
    let (start, count) = match text.split_once(',') {
        Some((s, c)) => (s, Some(c)),
        None => (text, None),
    };
    let start: usize = start.parse().ok()?;
    let count = match count {
        Some(c) => Some(c.parse().ok()?),
        None => None,
    };
    Some(Range { start, count })
}

/// `new file mode 100644` and friends, as their own item labels.
///
/// `old mode` / `new mode` are pairs and are handled together by the caller;
/// these three stand alone.
fn mode_header(line: &str) -> Option<String> {
    for (prefix, label) in [
        ("new file mode ", "new file "),
        ("deleted file mode ", "deleted file "),
    ] {
        if let Some(rest) = line.strip_prefix(prefix) {
            return Some(sanitize(&format!("{label}{}", rest.trim())));
        }
    }
    None
}

/// The path from a `--- ` / `+++ ` line, with the `a/`/`b/` prefix stripped.
///
/// Anything after a tab is a timestamp (`diff -u`) and anything from ` (` onward
/// is a revision note (`svn diff`); neither is part of the path. `/dev/null`
/// yields `None`, so the section label falls through to the surviving side.
fn path_from_header(rest: &str) -> Option<String> {
    let mut path = rest.split('\t').next().unwrap_or(rest).trim();
    if path.ends_with(')') {
        if let Some(pos) = path.find(" (") {
            path = &path[..pos];
        }
    }
    let path = match parse_quoted(path) {
        Some((inner, _)) => inner,
        None => path.to_owned(),
    };
    let path = strip_prefix_component(&path);
    if path.is_empty() || path == "/dev/null" {
        return None;
    }
    Some(sanitize(&path))
}

/// Remove one of git's well-known leading path components.
///
/// `a/` and `b/` are git's own, `i/`/`w/` and `c/`/`o/` are `git diff
/// --src-prefix`/`--dst-prefix` defaults for the index and working tree, and svn
/// writes none of them.
fn strip_prefix_component(path: &str) -> String {
    for prefix in ["a/", "b/", "i/", "w/", "c/", "o/"] {
        if let Some(rest) = path.strip_prefix(prefix) {
            return rest.to_owned();
        }
    }
    path.to_owned()
}

/// Read a git C-style quoted path, returning the unescaped text and how many
/// bytes of the input it consumed.
fn parse_quoted(text: &str) -> Option<(String, usize)> {
    let mut chars = text.char_indices();
    match chars.next() {
        Some((_, '"')) => {}
        _ => return None,
    }
    let mut out = String::new();
    while let Some((idx, c)) = chars.next() {
        match c {
            '"' => return Some((out, idx + 1)),
            '\\' => match chars.next() {
                Some((_, 'n')) => out.push('\n'),
                Some((_, 't')) => out.push('\t'),
                Some((_, '"')) => out.push('"'),
                Some((_, '\\')) => out.push('\\'),
                // An octal escape (`\303\251` for a UTF-8 byte) is left as the
                // literal character git's digit stood for. An approximate path
                // is better than refusing the header it belongs to.
                Some((_, other)) => out.push(other),
                None => return None,
            },
            _ => out.push(c),
        }
    }
    None
}

/// Split a `diff --git ` header into its two paths.
///
/// git does not quote a path that merely contains a space, so `a/my file b/my
/// file` is genuinely ambiguous from that line alone — which is why every header
/// also carries `--- `/`+++ ` lines and this is only the fallback. Two heuristics
/// cover it: symmetry (a non-rename repeats the same path, so the separator sits
/// exactly at the midpoint) and the last ` b/` in the line.
fn split_git_header(rest: &str) -> Option<(String, String)> {
    if rest.starts_with('"') {
        let (first, used) = parse_quoted(rest)?;
        let (second, _) = parse_quoted(rest[used..].trim_start())?;
        return Some((first, second));
    }
    if rest.len() % 2 == 1 && rest.as_bytes()[rest.len() / 2] == b' ' {
        let (first, second) = rest.split_at(rest.len() / 2);
        return Some((first.to_owned(), second[1..].to_owned()));
    }
    let at = rest.rfind(" b/")?;
    Some((rest[..at].to_owned(), rest[at + 1..].to_owned()))
}

/// Label hygiene: one line, no tabs, bounded length.
///
/// A label is the selector key, and `-o labels` / `-o offsets` are TSV — a tab or
/// a newline in a path (both legal on disk) would split one record into two.
fn sanitize(text: &str) -> String {
    truncate(&collapse(text), MAX_LABEL)
}

/// Is this text a unified diff?
///
/// Content sniffing, for extension-less review files and `.mbox` output. Two
/// tells, both structural rather than heuristic: a `diff --git` / `diff --cc`
/// line, or a `--- ` line immediately followed by `+++ `. `---` on its own is
/// the email separator in a `git format-patch` file and is deliberately not
/// enough.
pub fn looks_like_diff(head: &str) -> bool {
    let lines: Vec<&str> = head.lines().collect();
    lines.iter().enumerate().any(|(i, line)| {
        is_git_header(line)
            || (line.starts_with("--- ")
                && lines.get(i + 1).is_some_and(|l| l.starts_with("+++ ")))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summarize(src: &str) -> Summary {
        let source = Source::from_text(src);
        Diff.summarize(&source, &SummaryOptions::default())
    }

    /// `(kind, label)` per item, in summary order.
    fn outline(src: &str) -> Vec<(String, String)> {
        summarize(src)
            .items
            .iter()
            .map(|i| (i.kind.as_str().to_owned(), i.label.clone()))
            .collect()
    }

    fn labels(src: &str, kind: ItemKind) -> Vec<String> {
        summarize(src)
            .items
            .iter()
            .filter(|i| i.kind == kind)
            .map(|i| i.label.clone())
            .collect()
    }

    fn extra(src: &str, kind: ItemKind, key: &str) -> Vec<String> {
        summarize(src)
            .items
            .iter()
            .filter(|i| i.kind == kind)
            .filter_map(|i| i.extras.get(key).cloned())
            .collect()
    }

    const TWO_FILES: &str = "\
diff --git a/src/one.rs b/src/one.rs
index 1111111..2222222 100644
--- a/src/one.rs
+++ b/src/one.rs
@@ -1,3 +1,4 @@ fn first() {
 keep
+added
-removed
 tail
diff --git a/src/two.rs b/src/two.rs
index 3333333..4444444 100644
--- a/src/two.rs
+++ b/src/two.rs
@@ -10,2 +10,2 @@ impl Second {
 a
 b
";

    #[test]
    fn reports_one_file_item_and_one_hunk_item_per_header() {
        assert_eq!(
            outline(TWO_FILES),
            vec![
                ("file".into(), "src/one.rs".into()),
                ("hunk".into(), "fn first() {".into()),
                ("file".into(), "src/two.rs".into()),
                ("hunk".into(), "impl Second {".into()),
            ]
        );
    }

    #[test]
    fn file_label_is_the_path_not_the_header_line() {
        // The label is what a reader types at `-x`, so it is the path a person
        // would open, not the `diff --git a/… b/…` line git printed.
        let labels = labels(TWO_FILES, ItemKind::File);
        assert_eq!(labels, vec!["src/one.rs", "src/two.rs"]);
        assert!(!labels.iter().any(|l| l.starts_with("diff --git")));
    }

    #[test]
    fn hunk_label_is_the_function_context() {
        assert_eq!(labels(TWO_FILES, ItemKind::Hunk), vec!["fn first() {", "impl Second {"]);
    }

    /// The counts are what the whole parser hangs on, so they are checked
    /// directly rather than through a rendered summary.
    #[test]
    fn hunk_counts_exclude_the_header_lines() {
        // `+++`/`---` are headers, not content. Counting them would make the
        // first hunk +2/-2 instead of +1/-1.
        assert_eq!(extra(TWO_FILES, ItemKind::Hunk, "added"), vec!["1", "0"]);
        assert_eq!(extra(TWO_FILES, ItemKind::Hunk, "removed"), vec!["1", "0"]);
        assert_eq!(extra(TWO_FILES, ItemKind::File, "added"), vec!["1", "0"]);
        assert_eq!(extra(TWO_FILES, ItemKind::File, "removed"), vec!["1", "0"]);
    }

    #[test]
    fn counts_come_from_the_body_not_the_declared_header() {
        // Deliberately inconsistent: the header claims 5+5 lines, the body has
        // one of each. Reporting the declared numbers would be reporting the
        // diff's claim rather than the file's content.
        let src = "\
diff --git a/x b/x
--- a/x
+++ b/x
@@ -1,5 +1,5 @@
-one
+two
";
        assert_eq!(extra(src, ItemKind::Hunk, "added"), vec!["1"]);
        assert_eq!(extra(src, ItemKind::Hunk, "removed"), vec!["1"]);
    }

    #[test]
    fn a_hunk_reports_its_new_file_range() {
        // A label is a name, not an address; `at` is the address.
        assert_eq!(extra(TWO_FILES, ItemKind::Hunk, "at"), vec!["1,4", "10,2"]);
    }

    // ---- the hazards from the issue ----

    #[test]
    fn hunk_context_may_contain_the_closing_marker() {
        let src = "\
diff --git a/x b/x
--- a/x
+++ b/x
@@ -1,3 +1,4 @@ def f(x=1, y=2):  # @@ in the context
 a
";
        assert_eq!(
            labels(src, ItemKind::Hunk),
            vec!["def f(x=1, y=2): # @@ in the context"]
        );
    }

    #[test]
    fn an_added_line_may_look_like_a_file_header() {
        // A doc line showing someone what a diff looks like is the classic way
        // to make a header-sniffing parser invent a file that does not exist.
        let src = "\
diff --git a/docs/guide.md b/docs/guide.md
--- a/docs/guide.md
+++ b/docs/guide.md
@@ -1,1 +1,3 @@
 text
+diff --git a/fake.rs b/fake.rs
+@@ -1,1 +1,1 @@
";
        assert_eq!(labels(src, ItemKind::File), vec!["docs/guide.md"]);
        assert_eq!(extra(src, ItemKind::Hunk, "added"), vec!["2"]);
        assert_eq!(labels(src, ItemKind::Hunk), vec!["+1,3"]);
    }

    #[test]
    fn an_added_line_may_look_like_a_plus_header() {
        let src = "\
diff --git a/patch.txt b/patch.txt
--- a/patch.txt
+++ b/patch.txt
@@ -1,1 +1,2 @@
 old
+++ b/not-a-header
";
        assert_eq!(labels(src, ItemKind::File), vec!["patch.txt"]);
        assert_eq!(extra(src, ItemKind::Hunk, "added"), vec!["1"]);
        assert_eq!(extra(src, ItemKind::Hunk, "removed"), vec!["0"]);
    }

    #[test]
    fn no_newline_marker_is_not_content() {
        let src = "\
diff --git a/x b/x
--- a/x
+++ b/x
@@ -1,1 +1,1 @@
-old
\\ No newline at end of file
+new
\\ No newline at end of file
";
        assert_eq!(extra(src, ItemKind::Hunk, "added"), vec!["1"]);
        assert_eq!(extra(src, ItemKind::Hunk, "removed"), vec!["1"]);
        // Both markers belong to the hunk's span: they describe its last lines.
        let summary = summarize(src);
        let hunk = summary.items.iter().find(|i| i.kind == ItemKind::Hunk).unwrap();
        assert_eq!((hunk.first_line, hunk.last_line), (4, 8));
    }

    #[test]
    fn binary_diff_has_a_file_item_and_a_binary_item_and_no_hunks() {
        let src = "\
diff --git a/img/logo.png b/img/logo.png
index 1111111..2222222 100644
Binary files a/img/logo.png and b/img/logo.png differ
";
        assert_eq!(
            outline(src),
            vec![
                ("file".into(), "img/logo.png".into()),
                ("binary".into(), "img/logo.png".into()),
            ]
        );
        assert_eq!(extra(src, ItemKind::File, "hunks"), vec!["0"]);
    }

    #[test]
    fn git_binary_patch_payload_is_not_read_as_content() {
        // A base85 payload line can begin with `+`, so a parser that trusts
        // prefix characters sees content that is not there.
        let src = "\
diff --git a/img/logo.png b/img/logo.png
new file mode 100644
index 0000000..2222222
GIT binary patch
literal 12
+cmZ?wbhEHbWMp7uXkc1|O
-cmZ?wbhEHbWMp7uXkc1|O

diff --git a/src/after.rs b/src/after.rs
--- a/src/after.rs
+++ b/src/after.rs
@@ -1,1 +1,1 @@ fn after() {
-a
+b
";
        assert_eq!(
            outline(src),
            vec![
                ("file".into(), "img/logo.png".into()),
                ("mode".into(), "new file 100644".into()),
                ("binary".into(), "img/logo.png".into()),
                ("file".into(), "src/after.rs".into()),
                ("hunk".into(), "fn after() {".into()),
            ]
        );
        assert_eq!(extra(src, ItemKind::Hunk, "added"), vec!["1"]);
    }

    #[test]
    fn mode_only_diff_has_no_hunks() {
        let src = "\
diff --git a/run.sh b/run.sh
old mode 100644
new mode 100755
";
        assert_eq!(
            outline(src),
            vec![
                ("file".into(), "run.sh".into()),
                ("mode".into(), "100644 → 100755".into()),
            ]
        );
    }

    #[test]
    fn rename_has_its_own_item_and_no_hunks() {
        let src = "\
diff --git a/src/old.rs b/src/new.rs
similarity index 100%
rename from src/old.rs
rename to src/new.rs
";
        assert_eq!(
            outline(src),
            vec![
                ("file".into(), "src/new.rs".into()),
                ("rename".into(), "src/old.rs → src/new.rs".into()),
            ]
        );
        assert_eq!(extra(src, ItemKind::File, "renamed"), vec!["true"]);
    }

    #[test]
    fn new_and_deleted_files_take_their_label_from_the_surviving_side() {
        let src = "\
diff --git a/added.rs b/added.rs
new file mode 100644
index 0000000..1111111
--- /dev/null
+++ b/added.rs
@@ -0,0 +1,1 @@
+hello
diff --git a/gone.rs b/gone.rs
deleted file mode 100644
index 1111111..0000000
--- a/gone.rs
+++ /dev/null
@@ -1,1 +0,0 @@
-bye
";
        assert_eq!(labels(src, ItemKind::File), vec!["added.rs", "gone.rs"]);
        assert_eq!(
            labels(src, ItemKind::ModeChange),
            vec!["new file 100644", "deleted file 100644"]
        );
    }

    #[test]
    fn a_bare_dash_dash_pair_is_a_file_header() {
        // `diff -u` and most `patch`-tool output has no `diff --git` line.
        let src = "\
--- a/one.c\t2026-01-01 00:00:00
+++ b/one.c\t2026-01-01 00:00:01
@@ -1,2 +1,2 @@ int main(void) {
-a
+b
 c
";
        assert_eq!(
            outline(src),
            vec![
                ("file".into(), "one.c".into()),
                ("hunk".into(), "int main(void) {".into()),
            ]
        );
    }

    #[test]
    fn a_path_with_a_space_survives() {
        // git does not quote a path that merely contains a space, so the header
        // is ambiguous; the `+++` line is not.
        let src = "\
diff --git a/my notes.txt b/my notes.txt
--- a/my notes.txt
+++ b/my notes.txt
@@ -1,1 +1,1 @@
-a
+b
";
        assert_eq!(labels(src, ItemKind::File), vec!["my notes.txt"]);
    }

    #[test]
    fn a_path_with_no_headers_falls_back_to_the_split_header() {
        // No `---`/`+++` lines: the header is the only source, and symmetry is
        // what makes it parseable.
        assert_eq!(
            split_git_header("a/my file.txt b/my file.txt"),
            Some(("a/my file.txt".to_owned(), "b/my file.txt".to_owned()))
        );
        assert_eq!(
            split_git_header("a/old.rs b/new.rs"),
            Some(("a/old.rs".to_owned(), "b/new.rs".to_owned()))
        );
        assert_eq!(
            split_git_header(r#""a/tab\there" "b/tab\there""#),
            Some(("a/tab\there".to_owned(), "b/tab\there".to_owned()))
        );
    }

    #[test]
    fn a_quoted_path_is_unquoted() {
        let src = "\
diff --git \"a/weird name.rs\" \"b/weird name.rs\"
--- \"a/weird name.rs\"
+++ \"b/weird name.rs\"
@@ -1,1 +1,1 @@
-a
+b
";
        assert_eq!(labels(src, ItemKind::File), vec!["weird name.rs"]);
    }

    #[test]
    fn svn_index_line_supplies_the_label() {
        let src = "\
Index: src/main.c
===================================================================
--- src/main.c\t(revision 123)
+++ src/main.c\t(working copy)
@@ -1,1 +1,1 @@
-a
+b
";
        assert_eq!(labels(src, ItemKind::File), vec!["src/main.c"]);
    }

    #[test]
    fn a_format_patch_preamble_is_not_itemised() {
        let src = "\
From 0f28a98ba1c3d4e5f60718293a4b5c6d7e8f9012 Mon Sep 17 00:00:00 2001
From: A Person <a@example.com>
Date: Fri, 2 Jul 2026 10:00:00 -0400
Subject: [PATCH] feat(x): do the thing

The body of the commit message explains the thing.
It may even quote a diff:

  --- a/quoted.rs
  +++ b/quoted.rs

and that is prose, not a file header.
---
 src/x.rs | 2 +-
 1 file changed, 1 insertion(+), 1 deletion(-)

diff --git a/src/x.rs b/src/x.rs
index 1111111..2222222 100644
--- a/src/x.rs
+++ b/src/x.rs
@@ -1,1 +1,1 @@ fn x() {
-a
+b
-- 
2.39.2
";
        assert_eq!(
            outline(src),
            vec![
                ("file".into(), "src/x.rs".into()),
                ("hunk".into(), "fn x() {".into()),
            ]
        );
        // The mail trailer is not part of the last file's span.
        let summary = summarize(src);
        let file = summary.items.iter().find(|i| i.kind == ItemKind::File).unwrap();
        assert_eq!(file.last_line, 23);
    }

    #[test]
    fn a_combined_diff_hunk_ends_at_the_next_file() {
        // `@@@` counts do not map onto body lines, so the body ends at the next
        // marker rather than swallowing the file that follows.
        let src = "\
diff --cc src/merge.rs
index 1111111,2222222..3333333
--- a/src/merge.rs
+++ b/src/merge.rs
@@@ -1,2 -1,2 +1,3 @@@ fn merged() {
  context
++added
diff --git a/src/after.rs b/src/after.rs
--- a/src/after.rs
+++ b/src/after.rs
@@ -1,1 +1,1 @@ fn after() {
-a
+b
";
        assert_eq!(labels(src, ItemKind::File), vec!["src/merge.rs", "src/after.rs"]);
        // A combined hunk's three-way counts are not a `+`/`-` pair, so the
        // counts reported are the prefixes actually present.
        assert_eq!(extra(src, ItemKind::Hunk, "added"), vec!["1", "1"]);
        assert_eq!(labels(src, ItemKind::Hunk), vec!["fn merged() {", "fn after() {"]);
    }

    #[test]
    fn a_hunk_with_no_context_is_labelled_with_its_new_line_range() {
        let src = "\
diff --git a/x b/x
--- a/x
+++ b/x
@@ -1,2 +1,3 @@
 a
+b
 c
";
        assert_eq!(labels(src, ItemKind::Hunk), vec!["+1,3"]);
    }

    #[test]
    fn a_truncated_hunk_does_not_swallow_the_rest_of_the_file() {
        // The header claims 90 lines; the body has one of each. The next
        // `diff --git` must still start a file.
        let src = "\
diff --git a/x b/x
--- a/x
+++ b/x
@@ -1,90 +1,90 @@ fn x() {
-a
+b
diff --git a/y b/y
--- a/y
+++ b/y
@@ -1,1 +1,1 @@ fn y() {
-c
+d
";
        assert_eq!(labels(src, ItemKind::File), vec!["x", "y"]);
        assert_eq!(extra(src, ItemKind::Hunk, "added"), vec!["1", "1"]);
    }

    #[test]
    fn empty_and_headerless_input_yields_no_items() {
        assert!(summarize("").items.is_empty());
        assert!(summarize("\n\n\n").items.is_empty());
        assert!(summarize("just some prose\n").items.is_empty());
    }

    #[test]
    fn metadata_counts_agree_with_the_items() {
        let summary = summarize(TWO_FILES);
        assert_eq!(summary.metadata.get("files").map(String::as_str), Some("2"));
        assert_eq!(summary.metadata.get("hunks").map(String::as_str), Some("2"));
        assert_eq!(summary.metadata.get("added").map(String::as_str), Some("1"));
        assert_eq!(summary.format, "diff");
    }

    #[test]
    fn the_kind_filter_selects_file_items_alone() {
        let opts = SummaryOptions {
            kinds: vec![ItemKind::File],
            ..Default::default()
        };
        let source = Source::from_text(TWO_FILES);
        let summary = Diff.summarize(&source, &opts);
        assert_eq!(
            summary.items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(),
            vec!["src/one.rs", "src/two.rs"]
        );
        // Metadata describes the diff, not the filter.
        assert_eq!(summary.metadata.get("hunks").map(String::as_str), Some("2"));
    }

    #[test]
    fn a_hunk_span_ends_at_its_last_body_line() {
        let summary = summarize(TWO_FILES);
        let hunk = &summary.items[1];
        assert_eq!(hunk.kind, ItemKind::Hunk);
        assert_eq!((hunk.first_line, hunk.last_line), (5, 9));
        // The file item contains it.
        assert!(summary.items[0].span.start <= hunk.span.start);
        assert!(summary.items[0].span.end >= hunk.span.end);
    }

    #[test]
    fn content_sniffing_recognises_both_shapes() {
        assert!(looks_like_diff(TWO_FILES));
        assert!(looks_like_diff("--- a/x\n+++ b/x\n@@ -1 +1 @@\n"));
        assert!(!looks_like_diff("# Heading\n\nprose\n"));
        // A `---` email separator with no trailing space is not a header.
        assert!(!looks_like_diff("Subject: x\n\n---\n x | 2 +-\n"));
        // A setext underline is not a header either.
        assert!(!looks_like_diff("Title\n---\n\nBody\n"));
    }

    #[test]
    fn a_context_line_that_lost_its_space_is_still_content() {
        // Some tools strip the single leading space of a context line. An empty
        // line in a body must not end the hunk, or the body is truncated silently.
        let src = "\
diff --git a/x b/x
--- a/x
+++ b/x
@@ -1,3 +1,3 @@ fn f() {
 a

 b
";
        assert_eq!(extra(src, ItemKind::Hunk, "added"), vec!["0"]);
        let summary = summarize(src);
        let hunk = summary.items.iter().find(|i| i.kind == ItemKind::Hunk).unwrap();
        assert_eq!(hunk.last_line, 7);
    }

    #[test]
    fn a_rename_without_a_to_line_keeps_the_from_path() {
        let src = "\
diff --git a/x b/x
rename from src/old.rs
";
        assert_eq!(labels(src, ItemKind::Rename), vec!["src/old.rs"]);
    }
}
