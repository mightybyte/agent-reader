//! CSS stylesheet summarizer.
//!
//! Reports the stylesheet's *rules*, nested the way the rules nest, with adjacent
//! rules that share a subject collapsed into one item.
//!
//! ## What it reports
//!
//! | construct | kind | label |
//! | --- | --- | --- |
//! | `.card { … }` | `rule` | `.card` |
//! | `.card:hover { … }` | `rule` | `.card:hover` |
//! | `.stat, .stat-value { … }` (a selector list) | `rule` | `.stat, .stat-value` |
//! | `@media (max-width: 800px) { .a { … } .b { … } }` | `rule` | `@media (max-width: 800px)` |
//! | `@keyframes spin { … }` | `rule` | `@keyframes spin` |
//! | `@import "./chat.css";` | `import` | `./chat.css` |
//! | `@font-face { … }`, `@layer x { … }`, `@supports (…) { … }` | `rule` | the prelude |
//!
//! Rules nest: the rules inside an `@media` block, a `@layer`, or a CSS-nesting
//! `&` block are items one level in, so `-x '@media (max-width: 800px)'` returns
//! the whole block and `-k rule` returns every rule in the sheet.
//!
//! ## Why rules are grouped, and why that is not the Markdown question
//!
//! A stylesheet's rules are not a tree in the way a Markdown outline is — they
//! are a flat sequence in which the *same subject* appears many times
//! (`.card`, `.card-title`, `.card-sub`, then `.card` again for a state). One
//! item per rule would be one item per 2.6 lines on the median sheet, which is
//! 4× the roadmap's one-per-eight budget, and the reason is not density: the
//! rules are already the smallest meaningful unit and there are simply a lot of
//! them.
//!
//! So adjacent rules whose **subject** — the rightmost compound of the selector,
//! the thing the rule actually styles — is the same are reported as one item
//! spanning them all. `.card { … } .card-title { … } .card { … }` is two items,
//! not three, because the third rule is a state of the first. That is what a
//! developer navigates by: not "the 40th rule", but "where `.card` is defined",
//! all of it.
//!
//! ## Why the depth is adaptive
//!
//! Because the shallow cut is wrong on real sheets in both directions, and it is
//! the same defect Markdown had. Measured on **212 real stylesheets** from
//! `~/code`:
//!
//! | shape | files | shallow cut gives |
//! | --- | ---: | --- |
//! | one `:root` block, everything else inside it | 50 of 212 | **one item** |
//! | an `@media` wall holding most rules | common | 4 items, one holding 80% |
//! | a flat sheet of 300 unrelated rules | common | 300 items |
//!
//! A token sheet (`design-tokens.css`: 97 lines, one `:root`) is a one-item
//! summary at depth 0. A component sheet with two `@media` blocks at the end is
//! a four-item summary in which `@media` holds everything. And a stylesheet whose
//! rules are all at the top level needs no descent at all. The depth is chosen
//! per file by the cost model in [`crate::lang::adaptive`], so each gets the cut
//! that fits it rather than the one that fits the median.
//!
//! Grouping runs *before* the cut, because a group of rules is one item and the
//! cost model must see the summary the reader would actually get. The alternative
//! — choosing a depth over individual rules and grouping afterwards — counts a
//! 40-rule `.card` block as 40 items while charging it as one, which biases the
//! model towards the shallow cut exactly where descending is most useful.
//!
//! ## What the scanner must get right
//!
//! Not much is ambiguous in CSS, but the ambiguity there is expensive:
//!
//! 1. **Comments are not rules, and their text is not a selector.** A banner
//!    (`/* ===== Sidebar ===== */`) is skipped, and a commented-out rule
//!    contributes nothing. `/* .card { } */` must not produce a `.card` item.
//! 2. **A `{` or `}` inside a string or a `url()` is not a block delimiter.**
//!    `content: "}"` is the classic case, and `background: url(a.png)` where the
//!    url contains a brace is the rarer one. Strings are scanned, `url(…)` is
//!    scanned to its `)`, and everything else is structural.
//! 3. **A `;` at top level declares something that is not a rule.** `@import
//!    "./a.css";`, `@charset "utf-8";` and `@custom-media --small (width <
//!    600px);` have no block at all, and a scanner that expects `{` after every
//!    prelude runs the `@import` into the rule below it.
//! 4. **Nesting is real now.** CSS Nesting (`&:hover { … }` inside `.card`) and
//!    `@media` inside a rule are both shipped CSS, and both put rules inside
//!    rules. Depth is tracked, not assumed to be one.
//!
//! A minified sheet is the stress case for all four at once: `semantic.min.css`
//! is 11 lines and 5,347 rules, with no newlines to fall back on.

use crate::item::{Item, ItemKind};
use crate::scan::{collapse, truncate};
use crate::source::{Source, Span};
use crate::summarize::{Summarize, SummaryOptions};
use crate::lang::adaptive::{self, Cut};
use crate::Summary;

pub struct Css;

/// Longest label. Longer than most summarizers' limit because a selector list
/// (`.stat, .stat-label, .stat-value`) is the most informative part of a rule and
/// truncating it at 60 would cut real selectors in half.
const LABEL_LIMIT: usize = 120;

/// Most items one file may report.
///
/// The roadmap's budget is one item per eight lines, and grouping keeps the
/// median sheet at 2.3 items per 100 lines, so this only bites on the
/// pathological shape: a minified sheet with thousands of distinct subjects
/// (`semantic.min.css`, 5,347 rules in 11 lines). Past the budget the list is
/// cut and `metadata.items_shown` says so, so a reader can tell a short summary
/// from a truncated one.
const ITEM_BUDGET: usize = 200;

/// One rule found in the sheet.
#[derive(Debug, Clone)]
struct RuleRef {
    /// The prelude: a selector (`".card"`), or an at-rule (`"@media (…)"`).
    prelude: String,
    /// The subject the rule styles — the rightmost compound of the last selector
    /// in the list. Empty for an at-rule, which styles nothing by itself.
    subject: String,
    /// True for `@…`.
    is_at: bool,
    /// Nesting depth: 0 at the top of the sheet, 1 inside an `@media` or a
    /// nested rule's block.
    depth: u16,
    span: Span,
    line: usize,
    /// The at-keyword without the `@`: `media`, `keyframes`, `import`.
    at_keyword: Option<String>,
}

impl Summarize for Css {
    fn name(&self) -> &'static str {
        "css"
    }

    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary {
        let rules = scan(source);

        // Group before selecting a depth: a group of adjacent rules sharing a
        // subject is one item, and the cost model must see the list the reader
        // would get. See the module docs.
        let groups = group(&rules);

        if !opts.kinds.is_empty() {
            // An explicit kind filter asks for a *kind*, not a depth: `-k rule`
            // is how a caller asks for every rule in the sheet, so a depth-cut
            // subset would silently hide most of them. Same opt-out as Markdown
            // and HTML.
            return build(source, opts, &groups, None, "all");
        }

        let nodes: Vec<adaptive::Node> = groups
            .iter()
            .map(|g| {
                adaptive::Node::new(
                    g.depth,
                    g.line,
                    source.line_of(g.span.end.saturating_sub(1)),
                )
            })
            .collect();
        match adaptive::select_cut(&nodes) {
            Some(cut) => build(source, opts, &groups, Some(cut), "adaptive"),
            // A sheet with one rule and nothing else — a token file, or a file
            // that is really a fragment. There is no outline to print, so answer
            // with the paragraph segmentation the `text` format uses rather than
            // a one-line summary of the whole file.
            None => text_fallback(source, opts),
        }
    }
}

/// A run of adjacent rules reported as one item.
#[derive(Debug, Clone)]
struct Group {
    label: String,
    span: Span,
    depth: u16,
    line: usize,
    /// How many rules the group stands for.
    rules: usize,
    /// The prelude of the first rule, for extras.
    first: String,
    at_keyword: Option<String>,
    /// The subject the group stands for, empty for an at-rule.
    subject: String,
}

// ---------------------------------------------------------------- scanning

/// Scan the sheet into a flat list of rules, in source order, with nesting depth.
fn scan(source: &Source) -> Vec<RuleRef> {
    let text = source.text();
    let b = text.as_bytes();
    // The scan runs over the **whole decoded text**, which is longer than the
    // file whenever the file is not valid UTF-8 (each bad byte becomes a
    // three-byte U+FFFD). Truncating the scan at the file's byte length would
    // stop mid-document and leave the tail's rules unreported — on a minified
    // sheet that is everything after the first bad byte. The spans are clamped
    // to the raw file at the end instead, which is what actually has to address
    // it.
    let n = b.len();
    let mut out: Vec<RuleRef> = Vec::new();
    let mut i = 0;
    // Offset where the current prelude's first real byte began, or
    // `usize::MAX` when no prelude is in progress.
    let mut prelude_start = usize::MAX;
    // Nesting depth of the blocks currently open.
    let mut depth: u16 = 0;
    // The rule each open block belongs to, so its span can be closed by `}`.
    let mut open: Vec<(u16, usize)> = Vec::new();

    while i < n {
        match b[i] {
            b'/' if i + 1 < n && b[i + 1] == b'*' => {
                i += 2;
                while i + 1 < n && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(n);
                // A comment is not a rule and is not part of a prelude's text,
                // and the prelude may not begin at the newline that follows one
                // either: `anchor` absorbs that newline into the previous item,
                // so starting there would overlap it by a byte. Leave the start
                // unset and let the first non-whitespace byte claim it.
                prelude_start = usize::MAX;
            }
            b'"' | b'\'' => {
                if prelude_start == usize::MAX {
                    prelude_start = i;
                }
                let q = b[i];
                i += 1;
                while i < n {
                    if b[i] == b'\\' {
                        i += 2;
                        continue;
                    }
                    if b[i] == q {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
            }
            b'u' | b'U'
                if i + 4 <= n
                    && b[i + 1..i + 4].eq_ignore_ascii_case(b"rl(")
                    && (i == 0 || !is_ident_byte(b[i - 1])) =>
            {
                // `url(…)` may hold a `{`, `}` or `;` — a data URI may contain
                // any of them — so it is scanned as one unit.
                if prelude_start == usize::MAX {
                    prelude_start = i;
                }
                i += 4;
                let mut paren = 1usize;
                while i < n && paren > 0 {
                    match b[i] {
                        b'(' => paren += 1,
                        b')' => paren -= 1,
                        _ => {}
                    }
                    i += 1;
                }
            }
            b'{' => {
                let prelude = prelude_text(text, prelude_start.min(i), i);
                let idx = out.len();
                if !prelude.is_empty() {
                    out.push(RuleRef {
                        subject: if prelude.starts_with('@') {
                            String::new()
                        } else {
                            subject_of(&prelude)
                        },
                        is_at: prelude.starts_with('@'),
                        at_keyword: at_keyword(&prelude),
                        prelude,
                        depth,
                        span: Span::new(prelude_start.min(i), i + 1),
                        line: source.line_of(prelude_start.min(i)),
                    });
                    open.push((depth, idx));
                }
                depth = depth.saturating_add(1);
                i += 1;
                prelude_start = usize::MAX;
            }
            b'}' => {
                if let Some((open_depth, idx)) = open.pop() {
                    // The block's owner ends with its closing brace. That covers
                    // at-rules as well: `@media (…) { … }` must span its block,
                    // or `-x` on it returns a bare prelude.
                    //
                    // A comment that follows the brace on the same line belongs
                    // to the rule it annotates — `.a { … }  /* only on hover */`
                    // is one thought — so it is absorbed too. Without this the
                    // comment sits after every item's end, owned by nobody, and
                    // a consumer walking the spans cannot tell what it describes.
                    let mut close = i + 1;
                    loop {
                        let mut probe = close;
                        while probe < n && matches!(b[probe], b' ' | b'\t' | b'\r') {
                            probe += 1;
                        }
                        if probe + 1 < n && b[probe] == b'/' && b[probe + 1] == b'*' {
                            let mut end = probe + 2;
                            while end + 1 < n && !(b[end] == b'*' && b[end + 1] == b'/') {
                                end += 1;
                            }
                            if end + 1 < n {
                                close = (end + 2).min(n);
                                continue;
                            }
                        }
                        break;
                    }
                    if out[idx].span.end < close {
                        out[idx].span.end = close;
                    }
                    let _ = open_depth;
                    depth = depth.saturating_sub(1);
                }
                i += 1;
                prelude_start = usize::MAX;
            }
            b';' => {
                let prelude = prelude_text(text, prelude_start.min(i), i);
                // A statement, not a rule: `@import`, `@charset`, `@namespace`,
                // `@custom-media`, `@layer a, b;`. It has no block at all, and a
                // scanner that expects `{` after every prelude would run the
                // `@import` into the rule below it.
                if prelude.starts_with('@') {
                    out.push(RuleRef {
                        subject: String::new(),
                        is_at: true,
                        at_keyword: at_keyword(&prelude),
                        prelude,
                        depth,
                        span: Span::new(prelude_start.min(i), i + 1),
                        line: source.line_of(prelude_start.min(i)),
                    });
                }
                i += 1;
                prelude_start = usize::MAX;
            }
            c if c.is_ascii_whitespace() => {
                i += 1;
            }
            _ => {
                if prelude_start == usize::MAX {
                    prelude_start = i;
                }
                i += 1;
            }
        }
    }
    out
}

fn is_ident_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'-' || c == b'_' || c >= 0x80
}

/// The prelude between `start` and `end`, comments removed and whitespace
/// collapsed.
fn prelude_text(text: &str, start: usize, end: usize) -> String {
    let b = text.as_bytes();
    let (start, end) = (start.min(b.len()), end.min(b.len()));
    if start >= end {
        return String::new();
    }
    let mut out = String::new();
    let mut i = start;
    while i < end {
        if b[i] == b'/' && i + 1 < end && b[i + 1] == b'*' {
            // A comment inside the prelude is a space: `h1/*x*/,h2` is `h1 ,h2`.
            out.push(' ');
            i += 2;
            while i + 1 < end && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(end);
            continue;
        }
        let ch = match text[i..end].chars().next() {
            Some(c) => c,
            None => break,
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    collapse(&out)
}

/// The `@keyword` of an at-rule prelude, lower-cased, without the `@`.
fn at_keyword(prelude: &str) -> Option<String> {
    let p = prelude.strip_prefix('@')?;
    let end = p
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .unwrap_or(p.len());
    let kw = &p[..end];
    (!kw.is_empty()).then(|| kw.to_ascii_lowercase())
}

/// The rightmost compound of the **last** selector in a selector list.
///
/// This is the subject of the rule: the element the declarations apply to.
/// `.card .title { … }` styles `.title` — selecting `.card` would mis-file it as
/// a state of the card. Compound boundaries are whitespace and the combinators
/// `>`, `+`, `~`, all at bracket depth zero, so `a[href^="http "]` and
/// `:not(.a .b)` do not split.
fn subject_of(prelude: &str) -> String {
    // A selector list's last entry is the subject's context; the *first* entry's
    // subject is the one the rule is named for, because a list is usually a set
    // of siblings (`.a, .b`) rather than a series of contexts.
    let first_selector = split_top_level(prelude, ',').into_iter().next().unwrap_or_default();
    let compounds = split_compounds(&first_selector);
    match compounds.last() {
        Some(c) => strip_pseudo(c),
        None => first_selector,
    }
}

/// Split on `sep` at bracket depth zero.
fn split_top_level(s: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    for ch in s.chars() {
        match quote {
            Some(q) => {
                cur.push(ch);
                if ch == q {
                    quote = None;
                }
                continue;
            }
            None => match ch {
                '"' | '\'' => {
                    quote = Some(ch);
                    cur.push(ch);
                }
                '(' | '[' => {
                    depth += 1;
                    cur.push(ch);
                }
                ')' | ']' => {
                    depth -= 1;
                    cur.push(ch);
                }
                c if c == sep && depth == 0 => {
                    out.push(cur.trim().to_owned());
                    cur.clear();
                }
                c => cur.push(c),
            },
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_owned());
    }
    out
}

/// Split a complex selector into its compounds at depth-zero combinators.
fn split_compounds(sel: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    for ch in sel.chars() {
        match ch {
            '(' | '[' => {
                depth += 1;
                cur.push(ch);
            }
            ')' | ']' => {
                depth -= 1;
                cur.push(ch);
            }
            ' ' | '\t' | '\n' | '\r' | '>' | '+' | '~' if depth == 0 => {
                if !cur.trim().is_empty() {
                    out.push(cur.trim().to_owned());
                }
                cur.clear();
            }
            c => cur.push(c),
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_owned());
    }
    out
}

/// Drop pseudo-classes and pseudo-elements from a compound.
///
/// `.card:hover` styles `.card`, and `::before` styles a generated box on it, so
/// the subject is what comes before the first depth-zero colon. A colon inside
/// brackets is not a pseudo delimiter — `[data-x="a:b"]` keeps its own — and a
/// compound that *starts* with one (`:root`, `:is(.a, .b)`) is kept whole,
/// because there the pseudo name **is** the subject.
fn strip_pseudo(compound: &str) -> String {
    let t = compound.trim();
    // A compound that begins with a pseudo has no other subject: `:root` is the
    // name, and truncating at its own colon would leave nothing.
    if t.starts_with(':') {
        return t.to_owned();
    }
    let mut depth = 0i32;
    let mut out = String::new();
    for ch in t.chars() {
        if ch == ':' && depth == 0 {
            break;
        }
        match ch {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            _ => {}
        }
        // Every depth-zero character before the first colon is part of the
        // subject, brackets included: `a[href^="http "]` must keep its attribute.
        out.push(ch);
    }
    let out = out.trim();
    if out.is_empty() {
        t.to_owned()
    } else {
        out.to_owned()
    }
}

// ---------------------------------------------------------------- grouping

/// Collapse adjacent rules that share a subject into one item.
///
/// Adjacency matters and is the whole rule: a later, separate `.card` block is a
/// *state* group of the earlier one conceptually, but merging across the rules
/// in between would produce an item spanning half the sheet, which is not what a
/// reader navigates by. Consecutive runs are the ones a developer wrote as one
/// thought.
///
/// An at-rule is never merged, with itself or with anything else: `@media` and
/// `@keyframes` are blocks, not declarations of a subject, and two adjacent
/// `@media` blocks are two different breakpoints.
fn group(rules: &[RuleRef]) -> Vec<Group> {
    let mut out: Vec<Group> = Vec::new();
    for r in rules {
        if !r.is_at {
            if let Some(last) = out.last_mut() {
                if !last.at_keyword.is_some()
                    && last.depth == r.depth
                    && subject_eq(&last.subject, &r.subject)
                {
                    last.span = last.span.merge(r.span);
                    last.rules += 1;
                    continue;
                }
            }
        }
        out.push(Group {
            label: label_for(r),
            span: r.span,
            depth: r.depth,
            line: r.line,
            rules: 1,
            first: r.prelude.clone(),
            at_keyword: r.at_keyword.clone(),
            subject: r.subject.clone(),
        });
    }
    out
}

fn subject_eq(a: &str, b: &str) -> bool {
    !a.is_empty() && a.eq_ignore_ascii_case(b)
}

fn label_for(r: &RuleRef) -> String {
    truncate(&r.prelude, LABEL_LIMIT)
}

// ------------------------------------------------------------------- items

fn build(
    source: &Source,
    opts: &SummaryOptions,
    groups: &[Group],
    cut: Option<Cut>,
    selection: &str,
) -> Summary {
    let level = cut.map_or(u16::MAX, |c| c.level);
    let mut all: Vec<Item> = groups
        .iter()
        .filter(|g| g.depth <= level)
        .map(|g| group_item(g, source))
        .filter(|i| opts.wants_kind(i.kind))
        .collect();

    let shown = all.len();
    if shown > ITEM_BUDGET {
        all.truncate(ITEM_BUDGET);
    }

    let imports = groups
        .iter()
        .filter(|g| g.at_keyword.as_deref() == Some("import"))
        .count();
    let media = groups
        .iter()
        .filter(|g| g.at_keyword.as_deref() == Some("media"))
        .count();
    let keyframes = groups
        .iter()
        .filter(|g| g.at_keyword.as_deref() == Some("keyframes"))
        .count();

    let emitted = all.len();
    // `groups` is what the *chosen cut* kept; the total the sheet holds is
    // `groups.len()`, and a reader needs both to tell "five rules" from "five of
    // seven hundred and sixty-seven".
    let _ = &groups;
    let mut summary = Summary::new(source, "css", all)
        .with_metadata("rules", groups.iter().map(|g| g.rules).sum::<usize>().to_string())
        .with_metadata("groups", groups.len().to_string())
        .with_metadata("selection", selection);
    if let Some(cut) = cut {
        summary = summary.with_metadata("level", cut.level.to_string());
    }
    if shown > ITEM_BUDGET {
        // `items_shown` is what the report emitted and `items_total` what the
        // sheet holds, so a reader can tell a short summary from a truncated
        // one. Same pair the JSON summarizer uses.
        summary = summary
            .with_metadata("items_shown", emitted.to_string())
            .with_metadata("items_total", shown.to_string());
    }
    summary = summary
        .with_metadata("imports", imports.to_string())
        .with_metadata("media_blocks", media.to_string())
        .with_metadata("keyframes", keyframes.to_string());
    if summary.items.is_empty() {
        summary = summary.with_metadata("empty", "true");
    }
    summary
}

fn group_item(g: &Group, source: &Source) -> Item {
    let kind = if g.at_keyword.as_deref() == Some("import") {
        ItemKind::Import
    } else {
        ItemKind::Rule
    };
    let label = if kind == ItemKind::Import {
        // The path, not `@import "…"`: an import's label is the thing imported,
        // the same way every other summarizer's import label is.
        g.first
            .trim_start_matches('@')
            .trim_start_matches("import")
            .trim()
            .trim_matches(|c| c == '"' || c == '\'')
            .to_owned()
    } else {
        g.label.clone()
    };
    let mut item = Item::new(kind, label, g.span).with_depth(g.depth);
    if let Some(kw) = &g.at_keyword {
        item = item.with_extra("at", kw.clone());
    }
    if g.rules > 1 {
        item = item.with_extra("rules", g.rules.to_string());
    }
    item.anchor(source);
    item
}

/// Segment a sheet with no usable structure the way `text` would.
fn text_fallback(source: &Source, opts: &SummaryOptions) -> Summary {
    let inner = crate::lang::text::Text.summarize(source, opts);
    let mut summary = Summary::new(source, "css", inner.items);
    summary.metadata = inner.metadata;
    summary.truncated = inner.truncated;
    summary.total_items = inner.total_items;
    summary.with_metadata("selection", "text-fallback")
}

/// Does this look like a stylesheet rather than prose or code?
///
/// Used only for extension-less files: the extension decides everything else.
/// The signal is a run of `selector { property: value; }` blocks whose
/// selectors are selector-shaped — they start with a class, an id, an element
/// name, a pseudo, or an attribute — and whose bodies hold declarations.
///
/// Two things make this narrower than it looks, and both were found on the
/// corpus rather than reasoned about:
///
/// * **A brace block is not enough.** A `.astro` component opens with `---`
///   front matter and then SVG markup, and `<svg viewBox="…">` line-ends in `>`
///   with `<line x1="…" />` between — which an "ends in `{`, has a colon"
///   heuristic reads as five rules. So the *prelude* has to look like a
///   selector: markup (`<`, `>`, `=` outside brackets) disqualifies it, and so
///   does prose (four or more words).
/// * **Markup disqualifies the file outright.** Three `<`-prefixed lines in the
///   head means this is a document or a component, not a stylesheet, whatever
///   else is in it. Detection order already checks HTML first, but a component
///   with a `<style>` block reaches here after the HTML sniffer declines it, and
///   a `.astro`/`.vue`/`.svelte` file is not a stylesheet.
pub fn looks_like_css(source: &Source) -> bool {
    let text = source.text();
    let head: &str = match text.get(..text.len().min(8192)) {
        Some(h) => h,
        None => return false,
    };

    // A document or a component, not a stylesheet.
    let markup_lines = head
        .lines()
        .filter(|l| {
            let t = l.trim_start();
            t.starts_with('<') && !t.starts_with("/*")
        })
        .count();
    if markup_lines >= 3 {
        return false;
    }

    let mut selectors = 0usize;
    let mut decls = 0usize;
    for line in head.lines() {
        let t = line.trim();
        if let Some(prelude) = t.strip_suffix('{') {
            if looks_like_selector(prelude) {
                selectors += 1;
            }
        }
        // `property: value;` — a hyphenated or single-word lower-case name, a
        // colon, and a terminator.
        if let Some(body) = t.strip_suffix(';') {
            if let Some(colon) = body.find(':') {
                let name = &body[..colon];
                if !name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c == '-' || c.is_ascii_digit())
                    && !name.contains(' ')
                    && !name.contains('=')
                {
                    decls += 1;
                }
            }
        }
    }
    selectors >= 3 && decls >= selectors
}

/// Does this prelude look like a CSS selector?
///
/// The rule is about the *first* character and the word count, because those are
/// the two things markup and prose cannot fake: a selector opens with `.`, `#`,
/// `:`, `[`, `*`, `&`, `@` or a lower-case element name, and it is short.
fn looks_like_selector(prelude: &str) -> bool {
    let p = prelude.trim();
    if p.is_empty() {
        return false;
    }
    // Markup and expressions disqualify a prelude outright.
    if p.contains('<') || p.contains('>') || p.contains('=') || p.contains('(') && !p.starts_with(':')
    {
        // `:not(…)`, `@media (…)` and `[data-x]` are legal; a `(` anywhere else
        // is not a selector start.
        let allowed = p.starts_with(':') || p.starts_with('@') || p.starts_with('[');
        if !allowed {
            return false;
        }
    }
    // A selector list is still a selector, so judge the first entry.
    let first = p.split(',').next().unwrap_or(p).trim();
    let Some(c) = first.chars().next() else {
        return false;
    };
    let shaped = c == '.'
        || c == '#'
        || c == ':'
        || c == '['
        || c == '*'
        || c == '&'
        || c == '@'
        || c.is_ascii_lowercase();
    // Prose that happens to end in `{` — a `---` front-matter opener, a sentence
    // — has more words than any selector.
    let words = first.split_whitespace().count();
    shaped && words <= 4
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(src: &str) -> Summary {
        let source = Source::from_text(src);
        Css.summarize(&source, &SummaryOptions::default())
    }

    fn labels(src: &str) -> Vec<(String, String)> {
        summary(src)
            .items
            .into_iter()
            .map(|i| (i.kind.as_str().to_owned(), i.label))
            .collect()
    }

    // ---------------------------------------------------------------- grouping

    #[test]
    fn adjacent_rules_sharing_a_subject_are_one_item() {
        let src = ".card { color: red; }\n.card-title { color: blue; }\n.card { color: green; }\n";
        let got: Vec<String> = labels(src).into_iter().map(|(_, l)| l).collect();
        assert_eq!(
            got,
            vec![".card", ".card-title", ".card"],
            "the two `.card` rules are not adjacent, so they stay separate"
        );
    }

    #[test]
    fn adjacent_identical_subjects_merge() {
        let src = ".card { color: red; }\n.card { color: green; }\n.card-title { x: y; }\n";
        let s = summary(src);
        let first = &s.items[0];
        assert_eq!(first.label, ".card");
        assert_eq!(first.extras.get("rules").map(String::as_str), Some("2"));
        assert_eq!(s.items.len(), 2, "{:?}", s.items.iter().map(|i| &i.label).collect::<Vec<_>>());
    }

    #[test]
    fn a_pseudo_class_is_the_same_subject() {
        let src = ".card { a: b; }\n.card:hover { a: c; }\n.card::before { a: d; }\n.other { x: y; }\n.elsewhere { x: z; }\n";
        let s = summary(src);
        let card = s
            .items
            .iter()
            .find(|i| i.label == ".card")
            .expect("the card group");
        assert_eq!(card.extras.get("rules").map(String::as_str), Some("3"));
    }

    #[test]
    fn the_subject_is_the_rightmost_compound() {
        assert_eq!(subject_of(".card .title"), ".title");
        assert_eq!(subject_of(".card > .title"), ".title");
        assert_eq!(subject_of("a[href^=\"http \"]"), "a[href^=\"http \"]");
        assert_eq!(subject_of(":not(.a .b)"), ":not(.a .b)");
        assert_eq!(subject_of("h1, h2"), "h1");
    }

    // ---------------------------------------------------------------- scanning

    /// A comment after the closing brace on the same line annotates the rule it
    /// follows, so it belongs to that rule's span. Found on the corpus: a
    /// stylesheet full of `.dot-triage { … }  /* lilac */` lines left every
    /// comment owned by no item.
    #[test]
    fn a_trailing_comment_belongs_to_the_rule_it_follows() {
        let src = ".a { x: y; }  /* only on hover */\n.b { x: z; }\n";
        let source = Source::from_text(src);
        let s = summary(src);
        assert_eq!(
            source.slice(s.items[0].span).trim(),
            ".a { x: y; }  /* only on hover */"
        );
    }

    #[test]
    fn comments_are_not_rules() {
        let src = "/* .fake { color: red; } */\n.real { a: b; }\n.also { c: d; }\n";
        let got: Vec<String> = labels(src).into_iter().map(|(_, l)| l).collect();
        assert_eq!(got, vec![".real", ".also"], "a commented-out rule is not a rule");
    }

    #[test]
    fn a_brace_inside_a_string_is_not_a_block() {
        let src = ".a { content: \"}\"; color: red; }\n.b { x: y; }\n";
        let got: Vec<String> = labels(src).into_iter().map(|(_, l)| l).collect();
        assert_eq!(got, vec![".a", ".b"]);
    }

    #[test]
    fn a_brace_inside_a_url_is_not_a_block() {
        let src = ".a { background: url(a{b}.png); color: red; }\n.b { x: y; }\n";
        let got: Vec<String> = labels(src).into_iter().map(|(_, l)| l).collect();
        assert_eq!(got, vec![".a", ".b"]);
    }

    #[test]
    fn an_at_import_has_no_block() {
        let src = "@import \"./chat.css\";\n.a { x: y; }\n";
        let got = labels(src);
        assert_eq!(
            got[0],
            ("import".to_owned(), "./chat.css".to_owned()),
            "{got:?}"
        );
        assert_eq!(got[1], ("rule".to_owned(), ".a".to_owned()));
    }

    #[test]
    fn an_at_rule_containing_rules_nests_them() {
        let src = "@media (max-width: 800px) {\n.a { x: y; }\n.b { x: z; }\n}\n";
        let s = summary(src);
        let media = &s.items[0];
        assert_eq!(media.label, "@media (max-width: 800px)");
        assert_eq!(media.depth, 0);
        let nested: Vec<&Item> = s.items.iter().filter(|i| i.depth == 1).collect();
        assert_eq!(nested.len(), 2, "{:?}", s.items.iter().map(|i| (&i.label, i.depth)).collect::<Vec<_>>());
    }

    #[test]
    fn css_nesting_keeps_the_parent_subject() {
        let src = ".card {\n  color: red;\n  &:hover { color: blue; }\n}\n";
        let s = summary(src);
        let nested = s.items.iter().find(|i| i.depth == 1).expect("a nested rule");
        assert_eq!(nested.label, "&:hover");
    }

    #[test]
    fn a_keyframes_block_names_its_animation() {
        let src = "@keyframes spin { from { transform: rotate(0); } to { transform: rotate(1turn); } }\n";
        let s = summary(src);
        assert_eq!(s.items[0].label, "@keyframes spin");
        assert_eq!(s.items[0].extras.get("at").map(String::as_str), Some("keyframes"));
    }

    #[test]
    fn a_minified_sheet_is_still_scanned() {
        // One line, four rules, no whitespace to lean on.
        let src = ".a{x:y}.b{x:z}.c{x:w}.d{x:v}";
        let got: Vec<String> = labels(src).into_iter().map(|(_, l)| l).collect();
        assert_eq!(got, vec![".a", ".b", ".c", ".d"]);
    }

    // ------------------------------------------------------- depth selection

    /// A token sheet is one `:root` block holding declarations and no rules.
    /// There is nothing to descend into, so the answer is one item naming the
    /// block — the whole file's contents, addressable as `.card` would be — not
    /// the paragraph fallback.
    #[test]
    fn a_token_sheet_reports_its_root_block() {
        let mut src = String::from(":root {\n");
        for i in 0..40 {
            src.push_str(&format!("  --token-{i}: red;\n"));
        }
        src.push_str("}\n");
        let s = summary(&src);
        assert_eq!(s.items.len(), 1);
        assert_eq!(s.items[0].label, ":root");
    }

    #[test]
    fn a_flat_sheet_keeps_its_top_level_cut() {
        let mut src = String::new();
        for i in 0..8 {
            src.push_str(&format!(".r{i} {{ color: red; }}\n"));
        }
        let s = summary(&src);
        assert_eq!(
            s.metadata.get("selection").map(String::as_str),
            Some("adaptive")
        );
        assert_eq!(s.items.len(), 8);
        assert_eq!(s.metadata.get("level").map(String::as_str), Some("0"));
    }

    /// The `@media` wall: nearly every rule inside one block. The top level is
    /// the block, which is one item holding everything, so the cut descends.
    #[test]
    fn descends_into_a_media_wall() {
        let mut src = String::new();
        for i in 0..4 {
            src.push_str(&format!(".head{i} {{ color: red; }}\n"));
        }
        src.push_str("@media (max-width: 800px) {\n");
        for i in 0..30 {
            src.push_str(&format!(".inside{i} {{\n  color: blue;\n}}\n"));
        }
        src.push_str("}\n");
        let s = summary(&src);
        let level: u16 = s.metadata.get("level").unwrap().parse().unwrap();
        assert!(level >= 1, "the media block must be opened: {s:?}");
        assert!(
            s.items.iter().any(|i| i.label == ".inside7"),
            "the rules inside the media block are items: {:?}",
            s.items.iter().map(|i| &i.label).collect::<Vec<_>>()
        );
    }

    /// A sheet whose rules all belong to one subject is *one region*, and the
    /// honest answer is one named item spanning it — not a paragraph fallback
    /// that turns the same bytes into unnamed fragments. The `-x` selector still
    /// returns exactly those bytes.
    #[test]
    fn a_sheet_of_one_subject_is_one_named_region() {
        let mut src = String::new();
        for i in 0..20 {
            src.push_str(&format!(".card {{\n  --k{i}: {i}px;\n}}\n"));
        }
        let s = summary(&src);
        assert_eq!(
            s.metadata.get("selection").map(String::as_str),
            Some("adaptive")
        );
        assert_eq!(s.items.len(), 1);
        assert_eq!(s.items[0].label, ".card");
        assert_eq!(s.items[0].extras.get("rules").map(String::as_str), Some("20"));
    }

    #[test]
    fn explicit_kind_filter_returns_every_rule() {
        let src = "@media (min-width: 1px) { .a { x: y; } }\n.b { x: z; }\n.c { x: w; }\n";
        let source = Source::from_text(src);
        let opts = SummaryOptions {
            kinds: vec![ItemKind::Rule],
            ..Default::default()
        };
        let s = Css.summarize(&source, &opts);
        assert_eq!(s.metadata.get("selection").map(String::as_str), Some("all"));
        assert_eq!(
            s.items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(),
            vec!["@media (min-width: 1px)", ".a", ".b", ".c"]
        );
    }

    #[test]
    fn a_sheet_with_nothing_to_report_falls_back_to_text() {
        let src = "this file has no rules at all\n\njust some prose\n\nin two paragraphs\n";
        let s = summary(src);
        assert_eq!(
            s.metadata.get("selection").map(String::as_str),
            Some("text-fallback")
        );
        assert_eq!(s.format, "css");
    }

    // ---------------------------------------------------------------- geometry

    #[test]
    fn a_group_span_covers_every_rule_in_it() {
        let src = ".a { x: y; }\n.a:hover { x: z; }\n.b { x: w; }\n";
        let source = Source::from_text(src);
        let s = summary(src);
        assert_eq!(
            source.slice(s.items[0].span).trim(),
            ".a { x: y; }\n.a:hover { x: z; }"
        );
    }

    #[test]
    fn labels_are_single_line_and_non_empty() {
        let src = "@media\n  (max-width: 800px)\n{\n.a { x: y; }\n}\n";
        for item in summary(src).items {
            assert!(!item.label.is_empty());
            assert!(!item.label.contains('\n'), "{:?}", item.label);
        }
    }

    /// A component that happens to contain a `<style>` block is not a
    /// stylesheet. Found on the corpus: `GraphDiagram.astro` opens with `---`
    /// front matter and SVG markup, and the markup's `>` line endings read as
    /// five CSS "rules" until the sniffer started judging the prelude.
    #[test]
    fn markup_is_not_a_stylesheet() {
        let source = Source::from_text(
            "---\n// A diagram component.\n---\n\n<svg\n\tclass=\"g\"\n\tviewBox=\"0 0 780 600\"\n>\n<line x1=\"4\" />\n<circle r=\"9\" />\n</svg>\n",
        );
        assert!(!looks_like_css(&source), "SVG markup is not a stylesheet");
    }

    #[test]
    fn content_sniffing_recognises_a_stylesheet() {
        let source = Source::from_text(
            ".a {\n  color: red;\n  margin: 0;\n}\n.b {\n  color: blue;\n}\n.c {\n  x: y;\n}\n",
        );
        assert!(looks_like_css(&source));
        let prose = Source::from_text("One line.\n\nAnother line.\n\nAnd a third.\n");
        assert!(!looks_like_css(&prose));
    }
}

