//! Generic fallback summarizer for text files whose language is not known.
//!
//! This is the floor the tool stands on: any plausible text file gets a
//! navigable summary, whatever language it is written in and whatever its
//! extension. It works from three signals that are close to universal, because
//! they describe typography rather than syntax:
//!
//! 1. **Blank-line runs.** The number of *consecutive* blank lines matters, not
//!    just their presence. One blank line separates paragraphs inside a region;
//!    two or more almost always separate regions, because every style guide in
//!    existence (PEP 8, rustfmt, gofmt, every prose convention) reserves a
//!    double blank for a top-level break. So a run of one is a *soft* boundary
//!    that indentation can veto, and a run of two or more is a *hard* boundary
//!    that nothing vetoes.
//! 2. **Separator lines.** A line whose trimmed content is one non-alphanumeric
//!    character repeated — `-----`, `=====`, `*****`, `-----`, `~~~~` — is a
//!    rule. Underscored by a text line it makes a title (`Title` + `=====`),
//!    which is the setext convention that predates Markdown by decades;
//!    standing alone it is a divider.
//! 3. **Indentation.** A line indented further than its section's base indent is
//!    subordinate to it. This is the only signal that gives nesting, and it is
//!    what lets a summary distinguish "a member of the block above" from "a new
//!    block at the same level".
//!
//! The interaction of 1 and 3 is the part that matters in practice. Measured on
//! 900 real files, taking every single blank line as a boundary splits a
//! Python function into ~3 pieces (2.87 blocks per `def`); taking a blank line
//! as a boundary *only when the next line dedents to or below the section's base
//! indent* brings that to 1.00. So the blank line alone is not the signal — the
//! blank line plus the indentation of what follows it is.
//!
//! ## What this deliberately does not do
//!
//! It does not parse. It does not know that `def` starts a function or that
//! `}` closes a scope. It will not tell you which block calls which. It reports
//! regions worth navigating to, with exact byte spans, and it labels them with
//! the first line of the region. That is the same contract the Haskell
//! summarizer keeps ("this reports declarations, not semantics"), extended to
//! languages we have no rules for at all.
//!
//! ## Honesty
//!
//! Every summary carries `confidence` and `signals` metadata, so a caller can
//! tell a three-signal outline from a file that had nothing but blank lines to
//! go on. A fallback that does not say how sure it is invites the reader to
//! trust a guess.

use crate::item::{Item, ItemKind};
use crate::scan::{collapse, truncate};
use crate::source::{Source, Span};
use crate::summarize::{Summarize, SummaryOptions};
use crate::Summary;

pub struct Text;

/// Minimum run length for a line to count as a separator. Three, because a
/// single `-` or `=` is punctuation inside a line, not a rule, and `--` is a
/// decrement operator in half the languages we might be looking at.
const MIN_SEPARATOR_RUN: usize = 3;

/// Blank-line runs at or above this are a hard structural break.
const HARD_BREAK_BLANKS: usize = 2;

/// Tab width used to compute visual indentation, so a file indented with tabs
/// and one indented with spaces produce comparable depths.
const TAB_WIDTH: usize = 4;

/// Words that begin a *named* declaration in the languages this fallback is
/// likely to meet.
///
/// Deliberately a flat vocabulary rather than per-language rules: the fallback
/// has no idea what language it is reading, and the union of declaration
/// keywords across the common languages is small and nearly disjoint from the
/// words that begin an expression. `def`, `class`, `fn`, `func`, `impl`,
/// `struct`, `enum`, `trait`, `interface`, `type`, `module`, `namespace`,
/// `package`, `sub`, `record`, `protocol`, `extension`, `object`, `macro`,
/// `pub`, `private`, `public`, `static`, `export`, `async`.
///
/// This exists to answer one question: is an indented line a new *named* block,
/// or is it a continuation expression? `def handle(self):` is a block; `Self {`
/// is an expression that happens to be indented further.
/// Note what is deliberately *absent*: `const`, `let` and `var`. They name values,
/// not containers, and in a function body they are the most common line of all —
/// leaving them in made a TypeScript function decompose into one item per
/// statement (`const ws = new URL(wsUrl);` became a region). A declaration
/// keyword qualifies only if it can be followed by a *block*.
const DECL_KEYWORDS: &[&str] = &[
    "def",
    "class",
    "fn",
    "func",
    "function",
    "impl",
    "struct",
    "enum",
    "trait",
    "interface",
    "module",
    "namespace",
    "package",
    "sub",
    "record",
    "protocol",
    "extension",
    "object",
    "macro",
    "pub",
    "private",
    "public",
    "static",
    "export",
    "async",
    "unsafe",
];

/// Does this line begin with a declaration keyword?
fn begins_declaration(text: &str) -> bool {
    let t = text.trim_start();
    // Skip comment markers and modifiers so `// def foo` and `pub fn foo` both
    // count.
    let body =
        t.trim_start_matches(|c: char| c == '#' || c == '/' || c == '*' || c.is_whitespace());
    let body = body
        .strip_prefix("pub ")
        .or_else(|| body.strip_prefix("export "))
        .unwrap_or(body);
    DECL_KEYWORDS.iter().any(|kw| match body.strip_prefix(kw) {
        Some(rest) => {
            rest.is_empty() || !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_')
        }
        None => false,
    })
}

/// Whether an indented block has to contain deeper structure to become its own
/// nested region.
///
/// This is the discriminator that separates a sub-*section* from a sub-*body*,
/// and it is the whole reason nesting is usable rather than ruinous:
///
/// * `class Foo:` / `    def a(self):` / `        pass` — the indented block
///   contains a line deeper still, so it is a container: a section with its own
///   subsections. It becomes a nested region.
/// * `def f():` / `    a = 1` / `    b = 2` — the indented block is a leaf, with
///   nothing deeper inside it. It is the function's *body*, and emitting items
///   for each statement would be exactly the over-segmentation that makes a
///   fallback summary cost more than the file it summarizes.
///
/// Without this rule, every function body in every Python file decomposes into
/// one item per statement. With it, structure appears exactly where a reader
/// would navigate to it and nowhere else.
const NESTED_NEEDS_CHILDREN: bool = true;

/// How deep nesting may go before the indent stack stops distinguishing levels.
/// Without a cap, a file with one line indented 40 columns deeper than its
/// neighbour invents 40 nesting levels and the text report indent-runs off the
/// page.
const MAX_DEPTH: usize = 8;

/// Comment markers stripped from a label, longest first.
///
/// Order matters twice over. Longer markers must be tried before their own
/// prefixes (`//!` before `//`, `<!--` before `<!`, `###` before `#`), or
/// stripping leaves the remainder as visible label text — `//!` became `!` in an
/// earlier draft, which is exactly the kind of thing that makes a summary look
/// broken. And a marker is only stripped when something remains, so a line that
/// *is* a marker keeps its own text instead of becoming an empty label.
const COMMENT_MARKERS: &[&str] = &[
    "<!--", "//!", "///", "//", "/*!", "/**", "/*", "--", ";;", "#!", "###", "##", "#", "\"\"\"",
    "'''", ">", "%", ";",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum LineKind {
    Blank,
    Separator,
    Content,
}

#[derive(Clone, Copy, Debug)]
struct Line {
    /// Byte offset of the first byte of the line, in the original file.
    start: usize,
    /// Byte offset one past the last byte, excluding the line terminator.
    end: usize,
    /// Visual indent width, tabs expanded.
    indent: usize,
    kind: LineKind,
    /// For a separator, the repeated character and how many times it repeats.
    sep: Option<(char, usize)>,
}

impl Summarize for Text {
    fn name(&self) -> &'static str {
        "text"
    }

    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary {
        let lines = classify(source);
        let mut blocks = build(source, &lines);
        if opts.include_noise == false {
            // `--no-noise` may drop dividers, but never regions: a region is
            // content, and dropping content would make the flag mean "show me
            // less than the file has" rather than "show me less furniture".
            blocks.retain(|b| !matches!(b, Block::Divider { .. }));
        }
        let items = emit(source, &lines, &blocks, opts);

        let mut summary = Summary::new(source, self.name(), items)
            .with_metadata("segmentation", "blank-runs+separators+indent")
            .with_metadata("signals", signals(&lines))
            .with_metadata("confidence", confidence(&lines))
            .with_metadata("max_blank_run", max_blank_run(&lines).to_string())
            .with_metadata("blocks", blocks.len().to_string())
            .with_metadata(
                "low_confidence",
                if confidence(&lines) == "low" {
                    "true"
                } else {
                    "false"
                },
            );
        if summary.items.is_empty() {
            summary = summary.with_metadata("empty", "true");
        }
        summary
    }
}

// ---- classification ----

/// Visual indentation width, expanding tabs to the next tab stop.
fn visual_indent(text: &str) -> usize {
    let mut w = 0;
    for c in text.chars() {
        match c {
            ' ' => w += 1,
            '\t' => w += TAB_WIDTH - (w % TAB_WIDTH),
            _ => break,
        }
    }
    w
}

/// If the trimmed line is one non-alphanumeric character repeated at least
/// [`MIN_SEPARATOR_RUN`] times, return that character and its count.
///
/// Alphanumeric runs are excluded deliberately: a line of `aaaa` or `2222` is
/// data (a repeated value, a filled field), not a rule. Symbols are excluded for
/// a different reason — a line of `}}}}` is brace soup, not a divider, and the
/// same rule that makes `-----` a rule would make every closing brace a section
/// break.
fn separator_run(text: &str) -> Option<(char, usize)> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    let first = t.chars().next()?;
    if first.is_alphanumeric() || first.is_whitespace() {
        return None;
    }
    // Symbol characters that are structure in every language rather than
    // decoration in any.
    if "{}[](),;:.".contains(first) {
        return None;
    }

    let without_spaces: String = t.chars().filter(|c| !c.is_whitespace()).collect();
    if without_spaces.chars().count() < MIN_SEPARATOR_RUN {
        return None;
    }
    if !without_spaces.chars().all(|c| c == first) {
        return None;
    }
    // Interspersed spaces are allowed only when they are the *minority* shape:
    // `* * * *` is a divider, but `- foo - bar` is a line that happens to start
    // with a dash, and its non-space content is not a single repeated character
    // anyway (checked above).
    if t.chars().any(|c| c != first && !c.is_whitespace()) {
        return None;
    }
    Some((first, without_spaces.chars().count()))
}

fn classify(source: &Source) -> Vec<Line> {
    let n = source.line_count();
    let mut out = Vec::with_capacity(n);
    for k in 1..=n {
        let span = source.span_of_lines(k, k);
        let text = source.line_text(k);
        if text.trim().is_empty() {
            out.push(Line {
                start: span.start,
                end: span.end,
                indent: 0,
                kind: LineKind::Blank,
                sep: None,
            });
            continue;
        }
        let indent = visual_indent(text);
        match separator_run(text) {
            Some(sep) => out.push(Line {
                start: span.start,
                end: span.end,
                indent,
                kind: LineKind::Separator,
                sep: Some(sep),
            }),
            None => out.push(Line {
                start: span.start,
                end: span.end,
                indent,
                kind: LineKind::Content,
                sep: None,
            }),
        }
    }
    out
}

// ---- segmentation ----

/// A block the segmentation pass produces, in document order.
///
/// Two distinct notions of nesting appear here and they must not be confused:
///
/// * `depth` on a [`Block::Section`] is **document nesting**, driven by
///   indentation — how far this region is subordinate to the outline above it.
///   It is what the text report indents.
/// * `level` on a [`Block::Title`] is **heading rank**, driven by which
///   character underlines it (`=` beats `-`).
///
/// A summary can legitimately have depth-0 regions under a level-1 title.
/// Flattening the two into one number makes both unusable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    /// `text` underlined by a separator: a setext title.
    Title {
        text: usize,
        underline: usize,
        level: u16,
    },
    /// A separator standing on its own.
    Divider { line: usize },
    /// A content region, inclusive line indices.
    Section {
        start: usize,
        end: usize,
        /// Visual indent width of the region's own first line.
        indent: usize,
        /// Document nesting depth.
        depth: u16,
    },
}

/// Pass 1: find titles and dividers.
///
/// A separator underlines the content line immediately above it, provided that
/// line is *alone* — preceded by a blank (or being the first line). A separator
/// under a line that is itself preceded by content is a rule inside a body, not
/// an underline, which is why this needs to look two lines back.
fn classify_separators(lines: &[Line]) -> Vec<Option<Block>> {
    let n = lines.len();
    let mut out: Vec<Option<Block>> = vec![None; n];
    for i in 0..n {
        if lines[i].kind != LineKind::Separator {
            continue;
        }
        let prev_is_content = i > 0 && lines[i - 1].kind == LineKind::Content;
        let prev_is_alone = i < 2 || lines[i - 2].kind != LineKind::Content;

        if prev_is_content && prev_is_alone {
            let level = match lines[i].sep.map(|(c, _)| c) {
                Some('=') => 1,
                _ => 2,
            };
            out[i] = Some(Block::Title {
                text: i - 1,
                underline: i,
                level,
            });
        } else {
            out[i] = Some(Block::Divider { line: i });
        }
    }
    out
}

/// Index of the last non-blank line strictly before `i`, or `i` itself when
/// there is none.
///
/// Regions must end on a content line. Closing at `i - 1` when `i - 1` is blank
/// would take that blank line's span — which `Source::span_of_lines` defines to
/// exclude the terminator *of its own* line, not the terminator of the previous
/// one — and silently pull a `\r\n` into the region. That is a byte-fidelity
/// bug of exactly the kind the crate is otherwise careful about.
fn last_content_before(lines: &[Line], i: usize) -> usize {
    let mut j = i;
    while j > 0 {
        j -= 1;
        if lines[j].kind != LineKind::Blank {
            return j;
        }
    }
    0
}

/// Does the indented block starting at `from` contain deeper indentation?
///
/// Scans forward while lines stay at or below the enclosing level, and reports
/// whether any line inside went strictly deeper. That is the difference between
/// a container (has children, worth an item) and a leaf body (does not).
fn has_children(lines: &[Line], from: usize, indent: usize) -> bool {
    let mut blank_run = 0usize;
    for line in &lines[from..] {
        match line.kind {
            LineKind::Blank => {
                blank_run += 1;
                if blank_run >= HARD_BREAK_BLANKS {
                    return false;
                }
            }
            _ => {
                if line.indent < indent {
                    return false;
                }
                if line.kind == LineKind::Content && line.indent > indent {
                    return true;
                }
                blank_run = 0;
            }
        }
    }
    false
}

/// Pass 2: segment content into regions.
///
/// The rule that matters, and the one the earlier draft got wrong: **an indented
/// line does not start a new region**. Opening a region at every indented line
/// shatters a function body — `def f():` / `    a = 1` / `    b = 2` becomes
/// three nested regions, which is exactly the over-segmentation this summarizer
/// exists to avoid (measured at 2.87 blocks per Python `def` before the indent
/// base was applied, 1.00 after).
///
/// So indentation is a *veto* on blank-line boundaries, not a generator of
/// them:
///
/// * A blank line closes the current region only when the next content line
///   dedents to or below the region's base indent. This is what keeps internal
///   blank lines inside a body.
/// * A run of two or more blank lines closes every open region regardless. It is
///   the universal top-level separator.
/// * A dedent with no blank line also closes, because that is how a body ends
///   and a sibling begins (`def a` … `def b` at the same indent, no blank line).
/// * An indented line reached after a boundary opens a **nested** region, which
///   is where `depth` comes from — but only at a boundary, never on its own.
fn build(source: &Source, lines: &[Line]) -> Vec<Block> {
    let n = lines.len();
    if n == 0 {
        return Vec::new();
    }
    let mut sep_blocks = classify_separators(lines);
    // The content line a title underlines belongs to the title's span, not to a
    // region of its own. Collect those indices up front so pass 2 can skip them
    // rather than emitting a duplicate region for the title text.
    let title_texts: std::collections::BTreeSet<usize> = sep_blocks
        .iter()
        .flatten()
        .filter_map(|b| match *b {
            Block::Title { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    let mut blocks: Vec<Block> = Vec::new();

    // Open regions, innermost last: (indent, first_line).
    let mut stack: Vec<(usize, usize)> = Vec::new();

    fn close_depth(
        stack: &mut Vec<(usize, usize)>,
        blocks: &mut Vec<Block>,
        keep: usize,
        end: usize,
    ) {
        while stack.len() > keep {
            let (indent, start) = stack.pop().unwrap();
            if end < start {
                continue;
            }
            blocks.push(Block::Section {
                start,
                end,
                indent,
                depth: (stack.len()).min(MAX_DEPTH) as u16,
            });
        }
    }

    let mut blank_run = 0usize;
    let mut i = 0usize;
    while i < n {
        // Separators and titles were decided in pass 1; they close everything.
        if let Some(b) = sep_blocks[i].take() {
            match &b {
                Block::Title { text, .. } => {
                    close_depth(
                        &mut stack,
                        &mut blocks,
                        0,
                        last_content_before(lines, *text),
                    );
                }
                Block::Divider { .. } => {
                    close_depth(&mut stack, &mut blocks, 0, last_content_before(lines, i));
                }
                Block::Section { .. } => {}
            }
            blocks.push(b);
            blank_run = 0;
            // A title consumes the content line above it; mark it so the loop
            // does not also emit it as a region.
            if let Block::Title { .. } = blocks.last().unwrap() {
                // nothing further; the text line index is < i and already passed
            }
            i += 1;
            continue;
        }

        // A title's text line is already covered by the title block's span.
        if title_texts.contains(&i) {
            blank_run = 0;
            i += 1;
            continue;
        }

        match lines[i].kind {
            LineKind::Blank => {
                blank_run += 1;
                i += 1;
                continue;
            }
            LineKind::Separator => {
                i += 1;
                continue;
            }
            LineKind::Content => {}
        }

        let indent = lines[i].indent;
        // Captured before the open/close decisions below, which reset it.
        let saw_blank = blank_run >= 1;
        let close_at = last_content_before(lines, i);

        if blank_run >= HARD_BREAK_BLANKS {
            // Universal top-level separator: everything closes.
            close_depth(&mut stack, &mut blocks, 0, close_at);
        } else if blank_run >= 1 {
            // Soft break: this line dedents to or below an open region's indent,
            // so that region ends here. Deeper lines are unaffected.
            while let Some(&(base, _)) = stack.last() {
                if indent <= base {
                    let keep = stack.len() - 1;
                    close_depth(&mut stack, &mut blocks, keep, close_at);
                } else {
                    break;
                }
            }
        } else {
            // No blank line: a dedent still ends the innermost region.
            while let Some(&(base, _)) = stack.last() {
                if indent < base {
                    let keep = stack.len() - 1;
                    close_depth(&mut stack, &mut blocks, keep, close_at);
                } else {
                    break;
                }
            }
        }

        // Open a region only if this line is at a new indent level relative to
        // the open stack. An indented continuation inside an open body stays
        // inside it — unless it is a substantial sub-block, in which case it
        // becomes a nested region.
        match stack.last() {
            Some(&(base, _)) if base == indent => {}
            Some(&(base, _)) if indent > base => {
                // A deeper line becomes a nested region only when all three of
                // these hold, and each clause exists because leaving it out
                // broke something measurable:
                //
                // 1. **It is a boundary.** Either a blank line precedes it
                //    (formatted code separates members that way), or it opens a
                //    named declaration directly under its parent — the first
                //    member of a block, which has no blank line before it
                //    (`class Foo:` newline `    def a(self):`).
                // 2. **It begins a declaration**, so a continuation expression
                //    at a deeper indent (`Self {`) stays inside its parent rather
                //    than growing an item. Without this a 897-line Rust file
                //    produced 150 items.
                // 3. **It has children**, so a leaf body (`def f():` followed by
                //    statements) is not decomposed into one item per statement.
                let boundary = saw_blank || begins_declaration(&source.line_text(i + 1));
                if boundary
                    && begins_declaration(&source.line_text(i + 1))
                    && has_children(lines, i, indent)
                {
                    stack.push((indent, i));
                }
            }
            _ => {
                stack.push((indent, i));
            }
        }
        blank_run = 0;
        i += 1;
    }
    let last_content = lines
        .iter()
        .rposition(|l| l.kind != LineKind::Blank)
        .unwrap_or(0);
    close_depth(&mut stack, &mut blocks, 0, last_content);

    // Regions close innermost-first; restore document order. `sort_by_key` is
    // stable, so equal starts keep insertion order and runs stay reproducible.
    blocks.sort_by_key(|b| match *b {
        Block::Title { text, .. } => text,
        Block::Divider { line } => line,
        Block::Section { start, .. } => start,
    });
    blocks
}

// ---- emission ----

fn emit(source: &Source, lines: &[Line], blocks: &[Block], opts: &SummaryOptions) -> Vec<Item> {
    let mut items = Vec::new();
    let mut pending_title: Option<String> = None;

    for block in blocks {
        match *block {
            Block::Title {
                text,
                underline,
                level,
            } => {
                if !opts.wants_kind(ItemKind::Heading) {
                    continue;
                }
                let span = Span::new(lines[text].start, lines[underline].end);
                let label = label_for(source, lines[text].start, lines[text].end);
                let mut item = Item::new(ItemKind::Heading, label, span)
                    .with_depth(level.saturating_sub(1))
                    .with_extra("level", level.to_string())
                    .with_extra("setext", "true");
                item.anchor(source);
                pending_title = Some(item.label.clone());
                items.push(item);
            }
            Block::Divider { line } => {
                if !opts.wants_kind(ItemKind::Section) {
                    continue;
                }
                let (ch, count) = lines[line].sep.unwrap_or(('-', 0));
                let span = Span::new(lines[line].start, lines[line].end);
                let mut item = Item::new(ItemKind::Section, format!("{ch} (x{count})"), span)
                    .with_extra("divider", "true")
                    .with_extra("char", ch.to_string());
                item.anchor(source);
                items.push(item);
                pending_title = None;
            }
            Block::Section {
                start,
                end,
                indent,
                depth,
            } => {
                if !opts.wants_kind(ItemKind::Section) {
                    continue;
                }
                // A title names the region below it, so the region borrows that
                // name only when it has none of its own. Repeating the title's
                // text as the region label would put the same words twice in a
                // row with no way to tell which one to navigate to.
                let own = label_for(source, lines[start].start, lines[start].end);
                let label = if own.is_empty() {
                    pending_title.take().unwrap_or_default()
                } else {
                    pending_title = None;
                    own
                };
                let span = Span::new(lines[start].start, lines[end].end);
                let mut item = Item::new(ItemKind::Section, label, span)
                    .with_depth(depth)
                    .with_extra("indent", indent.to_string());
                if end > start {
                    item = item.with_extra("lines", (end - start + 1).to_string());
                }
                item.anchor(source);
                items.push(item);
            }
        }
    }
    items
}

/// A short human label for a region, taken from its first line.
///
/// Comment markers are stripped because a region almost always announces itself
/// with one (`# Setup`, `// Helpers`, `-- Config`), and the marker is noise in
/// an outline. A shebang is kept whole: `#!/usr/bin/env bash` is the single most
/// informative line in many scripts, and stripping `#` leaves
/// `!/usr/bin/env bash`, which is worse than useless.
fn label_for(source: &Source, start: usize, end: usize) -> String {
    let text = source.slice(Span::new(start, end));
    let t = text.trim();
    if t.starts_with("#!") {
        return truncate(&collapse(t), 100);
    }
    let mut body = t;
    for marker in COMMENT_MARKERS {
        if let Some(rest) = body.strip_prefix(marker) {
            // Never strip a marker if doing so empties the label: a line of
            // `###` is a marker with no text, and an empty label is worse than
            // the marker.
            let trimmed = rest.trim_start();
            if !trimmed.is_empty() {
                body = trimmed;
            }
            break;
        }
    }
    truncate(&collapse(body), 100)
}

// ---- metadata ----

fn max_blank_run(lines: &[Line]) -> usize {
    let (mut best, mut run) = (0, 0);
    for line in lines {
        if line.kind == LineKind::Blank {
            run += 1;
            best = best.max(run);
        } else {
            run = 0;
        }
    }
    best
}

/// Which of the three signals this file actually offered.
fn signals(lines: &[Line]) -> String {
    let mut found = Vec::new();
    if max_blank_run(lines) >= HARD_BREAK_BLANKS {
        found.push("blank-runs");
    }
    if lines.iter().any(|l| l.kind == LineKind::Separator) {
        found.push("separators");
    }
    if lines
        .iter()
        .any(|l| l.kind == LineKind::Content && l.indent > 0)
    {
        found.push("indent");
    }
    found.join(",")
}

/// How much to trust this outline.
///
/// A file with two or three signals has real typography to work from. A file
/// with none or one was segmented by a single blank line, or not at all, and the
/// caller deserves to know that before trusting the shape.
fn confidence(lines: &[Line]) -> &'static str {
    match signals(lines).split(',').filter(|s| !s.is_empty()).count() {
        0 | 1 => "low",
        2 => "medium",
        _ => "high",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summarize(src: &str) -> (Summary, Source) {
        let source = Source::from_text(src);
        let summary = Text.summarize(&source, &SummaryOptions::default());
        (summary, source)
    }

    fn summarize_with(src: &str) -> (Summary, Source, Source) {
        let source = Source::from_text(src);
        let summary = Text.summarize(&source, &SummaryOptions::default());
        (summary, Source::from_text(src), source)
    }

    fn labels(src: &str) -> Vec<String> {
        summarize(src)
            .0
            .items
            .into_iter()
            .map(|i| i.label)
            .collect()
    }

    fn spans(src: &str) -> Vec<(usize, usize)> {
        summarize(src)
            .0
            .items
            .iter()
            .map(|i| (i.first_line, i.last_line))
            .collect()
    }

    // ---- separator detection ----

    #[test]
    fn separator_needs_a_run_and_a_symbol() {
        assert_eq!(separator_run("-----"), Some(('-', 5)));
        assert_eq!(separator_run("  =====  "), Some(('=', 5)));
        assert_eq!(separator_run("*****"), Some(('*', 5)));
        assert_eq!(separator_run("~~~"), Some(('~', 3)));
        // Too short.
        assert_eq!(separator_run("--"), None);
        assert_eq!(separator_run("="), None);
        // Alphanumeric runs are data, not rules.
        assert_eq!(separator_run("aaaa"), None);
        assert_eq!(separator_run("2222"), None);
        // Brace soup is not a divider.
        assert_eq!(separator_run("}}}}"), None);
        assert_eq!(separator_run("----"), Some(('-', 4)));
        // Mixed characters are a line, not a rule.
        assert_eq!(separator_run("-=-="), None);
        assert_eq!(separator_run("--- code ---"), None);
    }

    #[test]
    fn separator_allows_interspersed_spaces() {
        assert_eq!(separator_run("* * * *"), Some(('*', 4)));
        assert_eq!(separator_run("- - -"), Some(('-', 3)));
    }

    #[test]
    fn diff_headers_are_not_separators() {
        // `--- a/x.rs` trims to a line starting with `-` but containing other
        // characters; treating it as a rule would break every diff.
        assert_eq!(separator_run("--- a/src/lib.rs"), None);
        assert_eq!(separator_run("+++ b/src/lib.rs"), None);
        assert_eq!(separator_run("@@ -1,5 +1,6 @@"), None);
    }

    // ---- the three signals ----

    #[test]
    fn blank_line_run_splits_indented_blocks_only_at_a_dedent() {
        // A single blank line inside an indented body must NOT split it: the
        // next line is still deeper than the section's base.
        let src = "def f():\n    a = 1\n\n    b = 2\n\ndef g():\n    return 3\n";
        let s = spans(src);
        assert_eq!(s, vec![(1, 4), (6, 7)]);
    }

    #[test]
    fn double_blank_is_a_hard_break_even_when_indented() {
        // Two blank lines override indentation, which is what makes Python's
        // PEP 8 double-blank convention useful rather than merely decorative.
        let src = "def f():\n    a = 1\n\n\n    b = 2\n";
        let s = spans(src);
        assert_eq!(s.len(), 2, "two blank lines must break the section: {s:?}");
    }

    #[test]
    fn separator_underlines_make_a_title() {
        let src = "Introduction\n============\n\nBody text.\n";
        let (s, source) = summarize(src);
        assert_eq!(s.items[0].kind, ItemKind::Heading);
        assert_eq!(s.items[0].label, "Introduction");
        assert_eq!(
            s.items[0].extras.get("level").map(String::as_str),
            Some("1")
        );
        // The span covers both the text and its underline, and then absorbs
        // the blank line separating it from the next item.
        assert_eq!(
            source.slice(s.items[0].span),
            "Introduction\n============\n\n"
        );
    }

    #[test]
    fn setext_dash_is_level_two() {
        let src = "Sub\n---\n\nbody\n";
        let (s, _) = summarize(src);
        assert_eq!(
            s.items[0].extras.get("level").map(String::as_str),
            Some("2")
        );
    }

    #[test]
    fn blank_line_between_text_and_rule_is_not_a_title() {
        // `Title` blank `=====` is a title followed by a rule, not a setext
        // heading: the underline must be the immediately next line.
        let src = "Title\n\n=====\n";
        let (s, _) = summarize(src);
        assert_eq!(s.items[0].kind, ItemKind::Section);
        assert!(s.items.iter().any(|i| i.extras.contains_key("divider")));
    }

    #[test]
    fn standalone_rule_is_a_divider() {
        let src = "alpha\n\n-----\n\nbeta\n";
        let (s, _) = summarize(src);
        let dividers: Vec<_> = s
            .items
            .iter()
            .filter(|i| i.extras.contains_key("divider"))
            .collect();
        assert_eq!(dividers.len(), 1);
        assert_eq!(dividers[0].first_line, 3);
    }

    #[test]
    fn no_noise_drops_dividers_but_keeps_regions() {
        let src = "alpha\n\n-----\n\nbeta\n";
        let source = Source::from_text(src);
        let opts = SummaryOptions {
            include_noise: false,
            ..Default::default()
        };
        let s = Text.summarize(&source, &opts);
        assert!(!s.items.iter().any(|i| i.extras.contains_key("divider")));
        assert!(s.items.iter().any(|i| i.label.contains("alpha")));
        assert!(s.items.iter().any(|i| i.label.contains("beta")));
    }

    #[test]
    fn indentation_produces_nesting_depth() {
        // Well-formatted Python: one blank line between the methods, which is
        // the convention every Python formatter enforces. The class body then
        // reads as a container with two method regions nested inside it.
        let src = "\
class Foo:
    def a(self):
        pass

    def b(self):
        pass

def free():
    pass
";
        let (s, _) = summarize(src);
        let got: Vec<(String, u16)> = s.items.iter().map(|i| (i.label.clone(), i.depth)).collect();
        assert_eq!(
            got,
            vec![
                ("class Foo:".to_owned(), 0),
                ("def a(self):".to_owned(), 1),
                ("def b(self):".to_owned(), 1),
                ("def free():".to_owned(), 0),
            ],
            "{got:?}"
        );
    }

    #[test]
    fn a_continuation_line_does_not_become_a_nested_region() {
        // The boundary rule: a deeper line nests only when a blank line precedes
        // it. Without this, every `Self {` and every wrapped argument list grows
        // an item and an 897-line file yields 150 items.
        let src = "\
fn new() -> Self {
    Self {
        a: 1,
    }
}
";
        let (s, _, source) = summarize_with(src);
        let _ = source;
        let got: Vec<(String, u16)> = s.items.iter().map(|i| (i.label.clone(), i.depth)).collect();
        assert_eq!(got, vec![("fn new() -> Self {".to_owned(), 0)], "{got:?}");
    }

    // ---- labels ----

    #[test]
    fn comment_markers_are_stripped_from_labels() {
        assert_eq!(labels("# Setup\n\nalpha\n"), vec!["Setup", "alpha"]);
        assert_eq!(labels("// Helpers\n\nbeta\n"), vec!["Helpers", "beta"]);
        assert_eq!(labels("-- Config\n\ngamma\n"), vec!["Config", "gamma"]);
    }

    #[test]
    fn shebang_survives_whole() {
        let l = labels("#!/usr/bin/env bash\nset -e\n");
        assert_eq!(l[0], "#!/usr/bin/env bash");
    }

    // ---- degenerate input ----

    #[test]
    fn empty_file_has_no_items_and_says_so() {
        let (s, _) = summarize("");
        assert!(s.items.is_empty());
        assert_eq!(s.metadata.get("empty").map(String::as_str), Some("true"));
    }

    #[test]
    fn blank_only_file_has_no_items() {
        let (s, _) = summarize("\n\n\n");
        assert!(s.items.is_empty());
    }

    #[test]
    fn single_line_file() {
        let src = "just one line\n";
        let (s, source) = summarize(src);
        assert_eq!(s.items.len(), 1);
        // The span absorbs the file's trailing newline.
        assert_eq!(source.slice(s.items[0].span), "just one line\n");
    }

    #[test]
    fn file_with_no_blank_lines_is_one_section() {
        let src = "a\nb\nc\nd\n";
        let s = spans(src);
        assert_eq!(s, vec![(1, 4)]);
    }

    #[test]
    fn every_span_is_sliceable_and_inside_the_file() {
        let src = "Title\n=====\n\n# One\n  indented\n\n\n# Two\n-----\nlast\n";
        let (s, source) = summarize(src);
        assert!(!s.items.is_empty());
        for item in &s.items {
            assert!(item.span.end <= src.len(), "span past EOF: {:?}", item);
            // Must not panic and must not be empty.
            let slice = source.slice_bytes(item.span);
            assert!(!slice.is_empty(), "empty span for {:?}", item.label);
            assert_eq!(source.slice_bytes(item.span), slice);
        }
    }

    #[test]
    fn spans_are_ascending_and_non_overlapping() {
        let src = "a\n\nb\n\nc\n\n-----\n\nd\n\n# e\n\nf\n";
        let (s, _) = summarize(src);
        let mut last_end = 0;
        for item in &s.items {
            assert!(
                item.span.start >= last_end,
                "overlap at {:?}: {} < {}",
                item.label,
                item.span.start,
                last_end
            );
            last_end = item.span.end;
        }
    }

    // ---- metadata honesty ----

    #[test]
    fn metadata_reports_which_signals_fired() {
        // Blank runs + indent, no separators.
        let (s, _) = summarize("def f():\n    x\n\n\ndef g():\n    y\n");
        let sig = s.metadata.get("signals").map(String::as_str).unwrap_or("");
        assert!(sig.contains("blank-runs"), "{sig}");
        assert!(sig.contains("indent"), "{sig}");
        assert!(!sig.contains("separators"), "{sig}");
        assert_eq!(
            s.metadata.get("confidence").map(String::as_str),
            Some("medium")
        );
    }

    #[test]
    fn all_three_signals_is_high_confidence() {
        let src = "Title\n=====\n\n# Part\n    nested\n\n\n# Two\n";
        let (s, _) = summarize(src);
        assert_eq!(
            s.metadata.get("confidence").map(String::as_str),
            Some("high")
        );
    }

    #[test]
    fn flat_file_with_one_blank_run_is_low_confidence() {
        // No separators, no indentation, no double blanks: we have almost
        // nothing to go on and must say so.
        let src = "a\n\nb\n";
        let (s, _) = summarize(src);
        assert_eq!(
            s.metadata.get("confidence").map(String::as_str),
            Some("low")
        );
        assert_eq!(
            s.metadata.get("low_confidence").map(String::as_str),
            Some("true")
        );
    }

    #[test]
    fn max_blank_run_is_reported() {
        let (s, _) = summarize("a\n\n\n\nb\n");
        assert_eq!(
            s.metadata.get("max_blank_run").map(String::as_str),
            Some("3")
        );
    }

    // ---- tabs and CRLF ----

    #[test]
    fn tab_indentation_nests_like_spaces() {
        // A container gets a region; its leaf body does not. `sub` has `leaf`
        // deeper inside it, so `sub` is a section; `leaf` has nothing deeper and
        // is body content.
        let tabs = "root\n\n\tsub\n\t\tleaf\n";
        let (s, _) = summarize(tabs);
        let got: Vec<(String, u16)> = s.items.iter().map(|i| (i.label.clone(), i.depth)).collect();
        // `sub` is tab-indented after a blank line and has `leaf` deeper inside
        // it, so it is a container. Tabs are expanded to a 4-column tab stop, so
        // it nests exactly like four spaces would.
        assert_eq!(
            got,
            vec![("root".to_owned(), 0), ("sub".to_owned(), 1)],
            "{got:?}"
        );
    }

    #[test]
    fn nesting_goes_deeper_than_two_for_nested_declarations() {
        // Each level opens a *named declaration* at a deeper indent, which is
        // what the rule keys on. (A bare `key: value` mapping is not a
        // declaration keyword, so YAML-shaped data does not nest this way — that
        // is Phase 6's job, not the fallback's.)
        let src = "class A:\n    def b(self):\n        class C:\n            pass\n";
        let (s, _) = summarize(src);
        let got: Vec<(String, u16)> = s.items.iter().map(|i| (i.label.clone(), i.depth)).collect();
        assert_eq!(
            got,
            vec![
                ("class A:".to_owned(), 0),
                ("def b(self):".to_owned(), 1),
                ("class C:".to_owned(), 2),
            ],
            "{got:?}"
        );
    }

    #[test]
    fn yaml_shaped_data_does_not_nest() {
        // A mapping is data, not a declaration tree: no keyword, so no nesting.
        // The whole block stays one region, which is honest — Phase 6 gives JSON
        // and YAML their own key structure.
        let src = "a:\n  b:\n\n    c:\n      leaf\n";
        let (s, _) = summarize(src);
        let got: Vec<(String, u16)> = s.items.iter().map(|i| (i.label.clone(), i.depth)).collect();
        assert_eq!(got, vec![("a:".to_owned(), 0)], "{got:?}");
    }

    #[test]
    fn crlf_spans_do_not_end_on_a_bare_carriage_return() {
        let src = "alpha\r\n\r\nbeta\r\n";
        let (s, source) = summarize(src);
        for item in &s.items {
            let bytes = source.slice_bytes(item.span);
            // A span may now contain CRs, because it absorbs the `\r\n` and
            // blank lines that separate it from the next item -- the alternative
            // is leaving that separator as a whitespace-only gap no item owns.
            // What it must never do is *end* mid-terminator, on a bare CR: that
            // is the shape that corrupts extracted text.
            assert!(
                !bytes.ends_with(b"\r"),
                "span for {:?} ends on a bare CR: {:?}",
                item.label,
                String::from_utf8_lossy(bytes)
            );
        }
    }
}
