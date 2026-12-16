//! HTML document summarizer.
//!
//! Reports the document's *regions*, at a tree depth chosen per document rather
//! than fixed. See [`select_cut`] for the rule and why a fixed depth is worse
//! here than anywhere else in this crate.
//!
//! ## What it reports
//!
//! | element | kind | label |
//! | --- | --- | --- |
//! | `h1` … `h6` | `heading` | the heading's text |
//! | `main`, `section`, `nav`, `aside`, `header`, `footer`, `article`, `form`, `table`, `ul`, `pre`, … | `element` | `section.card: Your party` |
//! | any element with an `id` | `element` | `div#root` |
//! | `title` | `element` | `title: Seal Harness` |
//!
//! Elements nest, and the summary nests with them: a `section` that holds an
//! `h2` reports both, the heading one level in, so `-x 'section: Balance'`
//! returns the whole region and `-k heading` returns just the headings.
//!
//! ## Why the depth is adaptive, and more so than Markdown
//!
//! [`crate::lang::markdown`] had to learn adaptivity because most Markdown files
//! put everything under one `#`. HTML is the same problem with a harder floor:
//! *every* HTML document is `<html>` wrapping `<head>` and `<body>`, so a cut
//! fixed at the document element is a **one-item summary on 100% of the corpus**
//! by construction — it names the file. A cut fixed one level deeper is a
//! **two-item summary** (`head`, `body`) on the same 100%, and `body` alone
//! spans every line of content in the file. So the depth is chosen per document
//! by the same kind of cost model Markdown uses, and it starts *below* the
//! universal scaffolding: `html`, `head` and `body` are not candidates at all,
//! which is what makes "how far down" a real question rather than a fixed
//! descent through three tags that are always there.
//!
//! The cost model is the Markdown one, and it is the same two questions a reader
//! faces. Each candidate depth partitions the document into items; the **largest
//! accounted region** is what the reader is committed to if they pick the worst
//! item, and the **item count** is what the summary itself costs them to read
//! first. The depth minimising their sum wins, ties going to the shallower cut.
//!
//! One consequence of nesting has to be handled explicitly, and it is the one
//! difference from the Markdown model. Markdown's sections are disjoint — a
//! heading's section runs to the next heading — so "how long is this item" is
//! just its span. HTML's items contain each other, so measuring a parent's whole
//! span would leave `largest` unchanged at every depth (the parent still spans
//! its children) and the model would never descend. So a region is *accounted*
//! the way [`crate::search`] accounts match counts: it runs from the item's
//! start to the **next item's** start, which for a parent is its own opening tag
//! and for a leaf is its whole body. That is the region a reader is actually
//! committed to once the summary lists the children too.
//!
//! ## Tolerance, not parsing
//!
//! The same stance as every other summarizer here: no HTML parser, because a
//! parser needs a document to be well formed and half the files worth
//! summarizing are mid-edit, generated, or templated (`{% if %}` in the middle
//! of an attribute list). A tolerant tag scanner answers for every input.
//!
//! Three things it must get right, and each is a real shape in the corpus:
//!
//! 1. **Raw-text elements.** `<script>` and `<style>` bodies are not markup:
//!    `if (a < b)` is not a tag, and a `<` in a string literal must not open
//!    one. `<textarea>` and `<title>` are the same. Their content is skipped
//!    whole, to the matching end tag.
//! 2. **Optional end tags.** Real HTML omits `</li>`, `</p>`, `</td>` and
//!    `</option>`. Without the implied-close rules a single unclosed `<p>`
//!    swallows the rest of the file, and every span after it is wrong. The
//!    rules are the HTML ones: a `<p>` is closed by any block-level start tag,
//!    an `<li>` by the next `<li>`, a `<td>` by the next `<td>`/`<th>`/`<tr>`.
//! 3. **`>` inside an attribute value.** `<a title="a > b">` is a tag, and a
//!    scanner that ends a tag at the first `>` desynchronises on it.
//!
//! Comments, `<!DOCTYPE …>`, `<![CDATA[…]]>` and `<?…>` are skipped as a unit,
//! so a commented-out block contributes nothing — including, deliberately, the
//! banner comments (`<!-- ===== Hero ===== -->`) which are the one signal this
//! summarizer does not use, because the element tree already carries the
//! structure they were standing in for.

use crate::item::{Item, ItemKind};
use crate::lang::{adaptive, text};
use crate::lang::adaptive::Cut;
use crate::scan::{collapse, truncate};
use crate::source::{Source, Span};
use crate::summarize::{Summarize, SummaryOptions};
use crate::Summary;

pub struct Html;

/// Longest label text taken from an element's contents.
const TEXT_LIMIT: usize = 60;

/// Longest heading text used as a label, matching Markdown's limit.
const LABEL_LIMIT: usize = 120;

/// Most items one file may report, mirroring the JSON summarizer's budget.
///
/// The roadmap's budget is one item per eight lines, and a document can break it
/// by orders of magnitude without a cap — not by being large, but by being
/// *dense*. A generated page of 600 sibling `<section>`s is 603 lines and
/// reports 600 items, and a documentation site's index is the same shape; past
/// the budget the list is cut and `metadata.items_shown` says so, so a reader can
/// tell a short summary from a truncated one. The full count stays in the header
/// and in the metadata.
const ITEM_BUDGET: usize = 200;

/// Elements that are regions in their own right: a reader navigates by these.
///
/// Deliberately not every element. `div` and `span` are excluded because they
/// are the escape hatch of HTML — a `div` says nothing about what it contains —
/// and including them would make the cut a list of layout boxes. An element with
/// an `id` *is* included whatever its tag, because an `id` is a name someone
/// chose, and `<div id="root">` is where a whole application lives.
///
/// `li`, `td`, `tr` and `dd` are excluded for the opposite reason: they are
/// items *of* a list or table, and the list or table is the region.
const REGION_TAGS: &[&str] = &[
    "main",
    "header",
    "footer",
    "nav",
    "aside",
    "section",
    "article",
    "form",
    "table",
    "figure",
    "figcaption",
    "details",
    "dialog",
    "blockquote",
    "pre",
    "hgroup",
    "fieldset",
    "ul",
    "ol",
    "dl",
];

/// Elements with no end tag and no contents.
const VOID_TAGS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// Elements whose contents are text, not markup.
const RAW_TEXT_TAGS: &[&str] = &["script", "style", "textarea", "title"];

/// Start tags that close an open `<p>`.
///
/// The HTML rule is "any element that cannot be a child of a paragraph", which
/// is most block-level elements. Getting this wrong is not cosmetic: `<p>` is
/// the most commonly unclosed tag in the wild, and an unclosed one runs to the
/// end of its parent.
const P_CLOSERS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "details",
    "dialog",
    "div",
    "dl",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "hr",
    "main",
    "menu",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "table",
    "ul",
];

/// One element found in the document.
///
/// An arena node rather than a recursive tree: `children` indexes back into the
/// same `Vec`, so the scanner can build and finalise spans without fighting the
/// borrow checker, and a hostile document cannot recurse the stack.
struct Elem {
    tag: String,
    id: Option<String>,
    /// First class only. A label is a name, and `section.card: Your party` names
    /// the region better than the full class list would.
    class: Option<String>,
    /// Byte offset of the opening `<`.
    start: usize,
    /// Byte offset just past the opening tag's `>`.
    open_end: usize,
    /// Byte offset just past the closing `>`, or the last byte of content for an
    /// element that was never closed.
    end: usize,
    /// Children, in document order. The tree is only ever walked downward —
    /// `first_heading_text` looks for a heading inside a region — so there is no
    /// parent pointer to keep consistent.
    children: Vec<usize>,
}

/// What one pass over the document found.
struct Doc {
    elems: Vec<Elem>,
    /// Element counts worth putting in metadata, because they answer "what kind
    /// of document is this" before a single item is read.
    scripts: usize,
    stylesheets: usize,
    links: usize,
    images: usize,
    forms: usize,
    doctype: bool,
    title: Option<String>,
}

/// A candidate region, with the numbers the cut needs.
#[derive(Debug, Clone)]
struct Cand {
    elem: usize,
    /// Depth in the *candidate* tree: 0 for an element with no candidate
    /// ancestor. The universal scaffolding (`html`, `head`, `body`) is not a
    /// candidate, so level 0 is already "inside `body`".
    level: u16,
    span: Span,
    line: usize,
    end_line: usize,
}

impl Summarize for Html {
    fn name(&self) -> &'static str {
        "html"
    }

    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary {
        let doc = scan(source.text());
        let cands = candidates(&doc, source);

        if !opts.kinds.is_empty() {
            // An explicit kind filter asks for a *kind*, not a depth: `-k
            // heading` is how a caller asks for every heading in the document,
            // and a filter over a depth-selected subset would silently hide most
            // of the ones it names. Same opt-out as Markdown's.
            return outline(&doc, &cands, source, opts, None, "all");
        }

        match adaptive::select_cut(&cut_input(&cands)) {
            Some(cut) => outline(&doc, &cands, source, opts, Some(cut), "adaptive"),
            // Nothing to cut: no candidates at all, which happens on a fragment
            // of bare prose in `<pre>` or a file that only looks like HTML. The
            // paragraph segmentation the `text` format uses is a better answer
            // than an empty summary.
            None => text_fallback(source, opts),
        }
    }
}

// ---------------------------------------------------------------- scanning

/// Scan `text` into an element arena.
///
/// Tolerant by construction: every construct the scanner does not understand is
/// stepped over as text, so a malformed document yields fewer elements rather
/// than an error.
fn scan(text: &str) -> Doc {
    let b = text.as_bytes();
    let n = b.len();
    let mut doc = Doc {
        elems: Vec::new(),
        scripts: 0,
        stylesheets: 0,
        links: 0,
        images: 0,
        forms: 0,
        doctype: false,
        title: None,
    };
    // Open elements, innermost last.
    let mut stack: Vec<usize> = Vec::new();
    let mut i = 0;

    while i < n {
        if b[i] != b'<' {
            i += 1;
            continue;
        }

        // Comments, doctypes, CDATA and processing instructions are skipped as
        // one unit: a commented-out region contributes no structure.
        if b[i..].starts_with(b"<!--") {
            i = find_from(b, i + 4, b"-->").map_or(n, |p| p + 3);
            continue;
        }
        if b[i..].starts_with(b"<![CDATA[") {
            i = find_from(b, i + 9, b"]]>").map_or(n, |p| p + 3);
            continue;
        }
        if b[i..].starts_with(b"<!") || b[i..].starts_with(b"<?") {
            if b[i..].len() > 9 && b[i + 2..i + 9].eq_ignore_ascii_case(b"doctype") {
                doc.doctype = true;
            }
            i = find_from(b, i + 2, b">").map_or(n, |p| p + 1);
            continue;
        }

        // An end tag closes the nearest open element of that name. A stray one
        // (no such element open) is ignored rather than treated as an error.
        if b[i..].starts_with(b"</") {
            let (name, after_name) = tag_name(b, i + 2);
            if name.is_empty() {
                i += 1;
                continue;
            }
            let close = find_from(b, after_name, b">").map_or(n, |p| p + 1);
            if let Some(pos) = stack.iter().rposition(|&e| doc.elems[e].tag == name) {
                for e in stack.drain(pos..) {
                    finalize(&mut doc.elems, e, close);
                }
            }
            i = close;
            continue;
        }

        // A start tag.
        let (name, after_name) = tag_name(b, i + 1);
        if name.is_empty() {
            i += 1;
            continue;
        }
        let Some((close, self_closing)) = tag_end(b, after_name) else {
            // An unterminated `<` near end of file: the rest is text.
            break;
        };

        // Implied closes, before the new element is opened.
        while let Some(&top) = stack.last() {
            let top_tag = doc.elems[top].tag.as_str();
            if implies_close(top_tag, &name) {
                stack.pop();
                finalize(&mut doc.elems, top, i);
            } else {
                break;
            }
        }

        match name.as_str() {
            "script" => doc.scripts += 1,
            "link" => doc.links += 1,
            "img" => doc.images += 1,
            "form" => doc.forms += 1,
            "style" => doc.stylesheets += 1,
            _ => {}
        }

        let parent = stack.last().copied();
        let (id, class) = attributes(b, after_name, close.saturating_sub(1));
        let idx = doc.elems.len();
        doc.elems.push(Elem {
            tag: name.clone(),
            id,
            class,
            start: i,
            open_end: close,
            end: close,
            children: Vec::new(),
        });
        if let Some(p) = parent {
            doc.elems[p].children.push(idx);
        }

        if VOID_TAGS.contains(&name.as_str()) || self_closing {
            i = close;
            continue;
        }

        // A raw-text element's body is not markup: jump to its own end tag.
        if RAW_TEXT_TAGS.contains(&name.as_str()) {
            let body_end = match find_end_tag(b, close, &name) {
                Some(p) => p,
                None => n,
            };
            let content = &text[close.min(n)..body_end.min(n)];
            if name == "title" && doc.title.is_none() {
                let t = collapse(content);
                if !t.is_empty() {
                    doc.title = Some(truncate(&t, LABEL_LIMIT));
                }
            }
            let after = find_from(b, body_end, b">").map_or(n, |p| p + 1);
            doc.elems[idx].end = after;
            i = after;
            continue;
        }

        stack.push(idx);
        i = close;
    }

    // Anything still open runs to the end of the file.
    for e in stack.drain(..) {
        finalize(&mut doc.elems, e, n);
    }
    doc
}

/// Set an element's end offset, never moving it backwards.
fn finalize(elems: &mut [Elem], idx: usize, end: usize) {
    if elems[idx].end < end {
        elems[idx].end = end;
    }
}

/// Read a tag name starting at `from`, lower-cased.
fn tag_name(b: &[u8], from: usize) -> (String, usize) {
    let mut i = from;
    while i < b.len() && (b[i].is_ascii_alphanumeric() || matches!(b[i], b'-' | b':' | b'_')) {
        i += 1;
    }
    (
        String::from_utf8_lossy(&b[from..i]).to_ascii_lowercase(),
        i,
    )
}

/// Find the `>` that ends a tag, respecting quoted attribute values.
///
/// Returns `(offset just past the '>', self_closing)`.
fn tag_end(b: &[u8], mut i: usize) -> Option<(usize, bool)> {
    let mut quote: Option<u8> = None;
    while i < b.len() {
        let c = b[i];
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None => match c {
                b'"' | b'\'' => quote = Some(c),
                b'>' => return Some((i + 1, b.get(i.wrapping_sub(1)) == Some(&b'/'))),
                _ => {}
            },
        }
        i += 1;
    }
    None
}

/// `id` and first `class` of a start tag, from just after its name to its `>`.
fn attributes(b: &[u8], mut i: usize, end: usize) -> (Option<String>, Option<String>) {
    let end = end.min(b.len());
    let (mut id, mut class) = (None, None);
    while i < end {
        while i < end && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let name_start = i;
        while i < end
            && !b[i].is_ascii_whitespace()
            && !matches!(b[i], b'=' | b'/' | b'>' | b'"' | b'\'')
        {
            i += 1;
        }
        let name = &b[name_start..i];
        if name.is_empty() {
            // A byte that starts neither a name nor a value: the `/` of a
            // self-closing tag, or a stray quote. Advancing is not optional —
            // without it `<meta/>` spins here forever.
            i += 1;
            continue;
        }
        while i < end && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut value: Option<&[u8]> = None;
        if i < end && b[i] == b'=' {
            i += 1;
            while i < end && b[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < end && (b[i] == b'"' || b[i] == b'\'') {
                let q = b[i];
                i += 1;
                let vstart = i;
                while i < end && b[i] != q {
                    i += 1;
                }
                value = Some(&b[vstart..i]);
                if i < end {
                    i += 1;
                }
            } else {
                let vstart = i;
                while i < end && !b[i].is_ascii_whitespace() && b[i] != b'>' {
                    i += 1;
                }
                value = Some(&b[vstart..i]);
            }
        }
        let Some(v) = value else { continue };
        if name.eq_ignore_ascii_case(b"id") && id.is_none() {
            let s = collapse(&String::from_utf8_lossy(v));
            if !s.is_empty() {
                id = Some(truncate(&s, TEXT_LIMIT));
            }
        } else if name.eq_ignore_ascii_case(b"class") && class.is_none() {
            let s = String::from_utf8_lossy(v);
            if let Some(first) = s.split_whitespace().next() {
                class = Some(truncate(first, TEXT_LIMIT));
            }
        }
    }
    (id, class)
}

/// Does an open `top` element have to close because `new` started?
fn implies_close(top: &str, new: &str) -> bool {
    match top {
        "p" => P_CLOSERS.contains(&new),
        "li" => new == "li",
        "dt" | "dd" => matches!(new, "dt" | "dd"),
        "option" => matches!(new, "option" | "optgroup"),
        "optgroup" => new == "optgroup",
        "thead" | "tbody" | "tfoot" => matches!(new, "tbody" | "tfoot"),
        "tr" => new == "tr",
        "td" | "th" => matches!(new, "td" | "th" | "tr"),
        _ => false,
    }
}

fn find_from(hay: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if from > hay.len() || needle.is_empty() {
        return None;
    }
    hay[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

/// Offset of `</name` at or after `from`, matched case-insensitively.
fn find_end_tag(b: &[u8], from: usize, name: &str) -> Option<usize> {
    let mut i = from;
    while i + 1 < b.len() {
        if b[i] == b'<' && b[i + 1] == b'/' {
            let (found, _) = tag_name(b, i + 2);
            if found == name {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

// -------------------------------------------------------------- candidates

/// The candidate regions of a document, in document order, with their levels.
fn candidates(doc: &Doc, source: &Source) -> Vec<Cand> {
    // Document order is the arena's own order: elements are pushed as their
    // start tags are met, which is a pre-order walk with no recursion.
    let mut out: Vec<Cand> = Vec::new();
    // Open candidate ancestors, innermost last, as `(end_offset, start_line)`.
    let mut open: Vec<(usize, usize)> = Vec::new();

    for (idx, e) in doc.elems.iter().enumerate() {
        let candidate = is_heading(&e.tag)
            || REGION_TAGS.contains(&e.tag.as_str())
            || e.id.is_some()
            || e.tag == "title";
        if !candidate {
            continue;
        }
        while let Some(&(end, _)) = open.last() {
            if end <= e.start {
                open.pop();
            } else {
                break;
            }
        }
        let level = open.len() as u16;
        // The span starts at the beginning of the line the tag is on, not at its
        // `<`. An element's leading indentation belongs to it — the same rule
        // `Source::extend_span_over_trailing_whitespace` applies at the other end
        // — and starting at the `<` would leave that indentation owned by
        // nothing, which is a whitespace-only gap between two items.
        let tag_line = source.line_of(e.start);
        let span = Span::new(
            source.line_start(tag_line),
            e.end.min(source.byte_len()),
        );
        if span.is_empty() {
            continue;
        }
        // An element opened at the very end of a line — `<div>` with its children
        // on the next — shares its opening line with what follows, and `anchor`
        // will absorb that line's newline. Its children must not then *begin*
        // inside the absorbed stretch, or parent and child overlap partially. So a
        // child whose parent started on this same line is accounted from the next
        // one: a span may end on a shared line, but not begin there.
        let child_of_same_line_parent = open
            .last()
            .is_some_and(|&(_, parent_line)| parent_line == tag_line);
        let anchor_line = if child_of_same_line_parent {
            tag_line + 1
        } else {
            tag_line
        };
        let line = anchor_line.max(tag_line);
        let end_line = source.line_of(span.end.saturating_sub(1)).max(line);
        out.push(Cand {
            elem: idx,
            level,
            span,
            line,
            end_line,
        });
        open.push((e.end, tag_line));
    }
    out
}

fn is_heading(tag: &str) -> bool {
    matches!(tag, "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
}

fn heading_level(tag: &str) -> Option<u8> {
    match tag {
        "h1" => Some(1),
        "h2" => Some(2),
        "h3" => Some(3),
        "h4" => Some(4),
        "h5" => Some(5),
        "h6" => Some(6),
        _ => None,
    }
}

// ------------------------------------------------------------------- cuts

/// The node sequence the shared cut model needs.
///
/// See [`crate::lang::adaptive`] for the model, and the module docs here for why
/// HTML needs the *accounted* region rather than an item's own span: elements
/// contain each other, so a parent's span covers its children at every depth and
/// measuring it whole would leave the cost model with nothing to descend
/// towards.
fn cut_input(cands: &[Cand]) -> Vec<adaptive::Node> {
    cands
        .iter()
        .map(|c| adaptive::Node::new(c.level, c.line, c.end_line))
        .collect()
}

// ------------------------------------------------------------------- items

/// Build the summary for a chosen depth, or the whole tree for `None`.
fn outline(
    doc: &Doc,
    cands: &[Cand],
    source: &Source,
    opts: &SummaryOptions,
    cut: Option<Cut>,
    selection: &str,
) -> Summary {
    let level = cut.map_or(u16::MAX, |c| c.level);
    let text = source.text();
    let mut items: Vec<Item> = cands
        .iter()
        .filter(|c| c.level <= level)
        .map(|c| element_item(doc, c, text, source))
        .filter(|i| opts.wants_kind(i.kind))
        .collect();

    let total = items.len();
    if total > ITEM_BUDGET {
        items.truncate(ITEM_BUDGET);
    }

    let headings = cands
        .iter()
        .filter(|c| is_heading(&doc.elems[c.elem].tag))
        .count();
    let emitted = items.len();
    let mut summary = Summary::new(source, "html", items)
        .with_metadata("elements", doc.elems.len().to_string())
        .with_metadata("selection", selection);
    if let Some(cut) = cut {
        summary = summary.with_metadata("level", cut.level.to_string());
    }
    if let Some(title) = &doc.title {
        summary = summary.with_metadata("title", title.clone());
    }
    if total > ITEM_BUDGET {
        // What the report emitted, and how many regions the document has.
        summary = summary
            .with_metadata("items_shown", emitted.to_string())
            .with_metadata("items_total", total.to_string());
    }
    if summary.items.is_empty() {
        summary = summary.with_metadata("empty", "true");
    }
    summary
        .with_metadata("doctype", doc.doctype.to_string())
        .with_metadata("scripts", doc.scripts.to_string())
        .with_metadata("stylesheets", doc.stylesheets.to_string())
        .with_metadata("forms", doc.forms.to_string())
        .with_metadata("links", doc.links.to_string())
        .with_metadata("images", doc.images.to_string())
        .with_metadata("heading_count", headings.to_string())
}

fn element_item(doc: &Doc, cand: &Cand, text: &str, source: &Source) -> Item {
    let e = &doc.elems[cand.elem];

    if let Some(level) = heading_level(&e.tag) {
        let t = plain_text(text, e.open_end, e.end);
        let label = if t.is_empty() {
            selector(e)
        } else {
            truncate(&t, LABEL_LIMIT)
        };
        let mut item = Item::new(ItemKind::Heading, label, cand.span)
            .with_extra("level", level.to_string())
            .with_extra("tag", e.tag.clone())
            .with_depth(cand.level);
        if let Some(id) = &e.id {
            item = item.with_extra("id", id.clone());
        }
        item.anchor(source);
        return item;
    }

    // A region is named by the first heading it contains, which is what the
    // document itself says the region is about. Only when it holds no heading
    // does its own text serve, and then briefly: `div#root` says more about an
    // empty mount point than the fifty words of markup inside it would.
    let base = selector(e);
    let heading = first_heading_text(doc, cand.elem, text);
    let label = match heading {
        Some(t) => truncate(&format!("{base}: {t}"), LABEL_LIMIT),
        None => match plain_text(text, e.open_end, e.end) {
            t if t.is_empty() => base,
            t => truncate(&format!("{base}: {t}"), TEXT_LIMIT + base.len() + 2),
        },
    };

    let mut item = Item::new(ItemKind::Element, label, cand.span)
        .with_extra("tag", e.tag.clone())
        .with_depth(cand.level);
    if let Some(id) = &e.id {
        item = item.with_extra("id", id.clone());
    }
    item.anchor(source);
    item
}

/// The text of the first heading inside `root`, if it has one.
///
/// Search is pre-order and stops at the first hit, which for a `<section>` is
/// its own `<h2>` rather than a heading in some nested sidebar.
fn first_heading_text(doc: &Doc, root: usize, text: &str) -> Option<String> {
    let mut stack = vec![root];
    while let Some(idx) = stack.pop() {
        let e = &doc.elems[idx];
        if heading_level(&e.tag).is_some() {
            let t = plain_text(text, e.open_end, e.end);
            if !t.is_empty() {
                return Some(t);
            }
        }
        // Push in reverse so the leftmost child is visited first.
        for &c in e.children.iter().rev() {
            stack.push(c);
        }
    }
    None
}

/// `tag#id.class` — how the element would be selected in CSS, which is the name
/// a reader already knows it by.
fn selector(e: &Elem) -> String {
    let mut out = e.tag.clone();
    if let Some(id) = &e.id {
        out.push('#');
        out.push_str(id);
    } else if let Some(class) = &e.class {
        out.push('.');
        out.push_str(class);
    }
    out
}

/// The visible text of `[from, to)`, tags stripped and whitespace collapsed.
///
/// Not a full HTML text extraction — no table layout, no `alt` text — because
/// this exists to name a region in one line, not to render it. Nested
/// `<script>`/`<style>` bodies are skipped: their contents are not prose and
/// would otherwise supply a label like `function init() {`.
fn plain_text(text: &str, from: usize, to: usize) -> String {
    let b = text.as_bytes();
    let n = b.len();
    let start = from.min(n);
    let end = to.min(n);
    let mut out = String::new();
    let mut i = start;

    while i < end {
        if b[i] == b'<' {
            if b[i..].starts_with(b"<!--") {
                i = find_from(b, i + 4, b"-->").map_or(end, |p| p + 3).min(end);
                continue;
            }
            let (name, after) = if b[i..].starts_with(b"</") {
                tag_name(b, i + 2)
            } else {
                tag_name(b, i + 1)
            };
            let close = find_from(b, after, b">").map_or(end, |p| p + 1).min(end);
            if RAW_TEXT_TAGS.contains(&name.as_str()) && !b[i..].starts_with(b"</") {
                // Skip the body whole, up to the matching end tag.
                i = find_end_tag(b, close, &name)
                    .map(|p| find_from(b, p, b">").map_or(end, |q| q + 1).min(end))
                    .unwrap_or(end);
                out.push(' ');
                continue;
            }
            // A tag boundary separates words: `<h2>A</h2><p>B</p>` is "A B", not
            // "AB". `collapse` squeezes the duplicates this introduces.
            out.push(' ');
            i = close;
            continue;
        }
        // Copy UTF-8 whole: `text` is a `&str`, but byte offsets need not land
        // on boundaries when a span came from a lossy decode, so advance by
        // character.
        let ch = match text[i..].chars().next() {
            Some(c) => c,
            None => break,
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    collapse(&out)
}

/// Segment a document with no usable structure the way `text` would.
///
/// The format string stays `html`, because that is what the file is and what
/// `-t html` asked for; `selection=text-fallback` says which summarizer actually
/// produced the items.
fn text_fallback(source: &Source, opts: &SummaryOptions) -> Summary {
    let inner = text::Text.summarize(source, opts);
    let mut summary = Summary::new(source, "html", inner.items);
    summary.metadata = inner.metadata;
    summary.truncated = inner.truncated;
    summary.total_items = inner.total_items;
    summary.with_metadata("selection", "text-fallback")
}

/// Does this look like an HTML document rather than Markdown, code or prose?
///
/// Used only for extension-less files: the extension decides everything else.
/// Deliberately narrow — a document element, a doctype, or a head/body pair in
/// the first few KiB — because the cost of claiming a non-HTML file is a summary
/// of tags that are not there.
pub fn looks_like_html(head: &str) -> bool {
    let lower = head.to_ascii_lowercase();
    lower.contains("<!doctype html")
        || lower.contains("<html")
        || (lower.contains("<body") && lower.contains("<head"))
        || (lower.contains("<div") && lower.contains("</div>"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(src: &str) -> Summary {
        let source = Source::from_text(src);
        Html.summarize(&source, &SummaryOptions::default())
    }

    fn labels(src: &str) -> Vec<(String, String)> {
        summary(src)
            .items
            .into_iter()
            .map(|i| (i.kind.as_str().to_owned(), i.label))
            .collect()
    }

    // ---------------------------------------------------------------- scanning

    #[test]
    fn finds_elements_and_their_spans() {
        let src = "<body>\n<section>\n<h2>A</h2>\n</section>\n</body>\n";
        let doc = scan(src);
        let tags: Vec<&str> = doc.elems.iter().map(|e| e.tag.as_str()).collect();
        assert_eq!(tags, vec!["body", "section", "h2"]);
        let section = &doc.elems[1];
        assert_eq!(&src[section.start..section.end], "<section>\n<h2>A</h2>\n</section>");
    }

    #[test]
    fn raw_text_elements_are_not_markup() {
        let src = "<body>\n<script>\nif (a < b) { x = '<div>'; }\n</script>\n<p>hi</p>\n</body>";
        let doc = scan(src);
        let tags: Vec<&str> = doc.elems.iter().map(|e| e.tag.as_str()).collect();
        assert_eq!(
            tags,
            vec!["body", "script", "p"],
            "a `<div>` inside a script string is not an element"
        );
        assert_eq!(doc.scripts, 1);
    }

    #[test]
    fn unclosed_p_is_closed_by_the_next_block() {
        let src = "<body>\n<p>one\n<section>x</section>\n</body>";
        let doc = scan(src);
        let p = doc.elems.iter().find(|e| e.tag == "p").unwrap();
        assert_eq!(
            &src[p.start..p.end],
            "<p>one\n",
            "an unclosed `<p>` must not swallow the section below it"
        );
    }

    #[test]
    fn unclosed_li_is_closed_by_the_next_li() {
        let src = "<ul>\n<li>a\n<li>b\n</ul>";
        let doc = scan(src);
        let lis: Vec<&Elem> = doc.elems.iter().filter(|e| e.tag == "li").collect();
        assert_eq!(lis.len(), 2);
        assert_eq!(&src[lis[0].start..lis[0].end], "<li>a\n");
    }

    #[test]
    fn gt_inside_an_attribute_does_not_end_the_tag() {
        let src = "<body><a title=\"a > b\"><section>x</section></a></body>";
        let doc = scan(src);
        assert!(
            doc.elems.iter().any(|e| e.tag == "section"),
            "the `>` in the title attribute is not the end of the `<a>` tag: {:?}",
            doc.elems.iter().map(|e| &e.tag).collect::<Vec<_>>()
        );
    }

    #[test]
    fn comments_and_doctype_are_skipped() {
        let src = "<!DOCTYPE html>\n<!-- <section>not real</section> -->\n<body><main>x</main></body>";
        let doc = scan(src);
        let tags: Vec<&str> = doc.elems.iter().map(|e| e.tag.as_str()).collect();
        assert_eq!(tags, vec!["body", "main"]);
        assert!(doc.doctype);
    }

    /// A self-closing tag with no attributes must not hang the scanner.
    ///
    /// Regression: `attributes` read a name, found none, and advanced by
    /// nothing, so `<meta/>` — the first tag of every hand-written HTML file —
    /// looped forever. Found on `forma/docs/showcase.html`, which is four lines
    /// of `head` and a `<meta charset="utf-8"/>`.
    #[test]
    fn a_self_closing_tag_with_no_attributes_terminates() {
        for src in [
            "<meta/>\n",
            "<img/>\n",
            "<br/>\n",
            "<meta charset=\"utf-8\"/>\n",
            "<link rel=x/>\n<br>\n",
        ] {
            let doc = scan(src);
            assert!(
                doc.elems.iter().all(|e| e.tag != "meta" || e.end <= src.len()),
                "{src:?}"
            );
        }
    }

    #[test]
    fn void_elements_do_not_nest() {
        let src = "<body><hr><img src=x><p>after</p></body>";
        let doc = scan(src);
        let p = doc.elems.iter().find(|e| e.tag == "p").unwrap();
        assert_eq!(p.children.len(), 0, "`<p>` is a sibling of `<hr>`, not a child");
    }

    #[test]
    fn attributes_are_read_for_id_and_first_class() {
        let src = r#"<body><div id="root" class="app shell">x</div></body>"#;
        let doc = scan(src);
        let div = doc.elems.iter().find(|e| e.tag == "div").unwrap();
        assert_eq!(div.id.as_deref(), Some("root"));
        assert_eq!(div.class.as_deref(), Some("app"));
    }

    // ------------------------------------------------------- depth selection

    /// The defect the adaptive rule exists to remove: every HTML document is
    /// `html > head + body`, so a cut at the document element is a one-item
    /// summary on every file, and a cut one level deeper is `head` + `body`.
    #[test]
    fn descends_below_the_universal_scaffolding() {
        let mut src = String::from("<html><head><title>T</title></head><body>\n");
        for i in 0..6 {
            src.push_str(&format!(
                "<section>\n<h2>Part {i}</h2>\n{}\n</section>\n",
                "<p>prose</p>\n".repeat(8)
            ));
        }
        src.push_str("</body></html>\n");
        let got = labels(&src);
        assert!(
            got.iter().any(|(_, l)| l.contains("Part 3")),
            "the cut must reach the sections, not stop at `body`: {got:?}"
        );
        assert!(
            !got.iter().any(|(_, l)| l == "html" || l == "body"),
            "`html` and `body` are scaffolding, never items: {got:?}"
        );
    }

    /// A page whose regions are already small keeps its shallow cut: descending
    /// into every `ul`/`pre` a page has would cost more items than it saves.
    #[test]
    fn stops_descending_when_regions_are_already_small() {
        let mut src = String::from("<body>\n");
        for i in 0..5 {
            src.push_str(&format!("<section><h2>S{i}</h2><p>one line</p></section>\n"));
        }
        src.push_str("</body>\n");
        let got = labels(&src);
        assert!(
            !got.iter().any(|(_, l)| l.starts_with("h2")),
            "one-line sections are navigable already: {got:?}"
        );
        assert_eq!(
            summary(&src).metadata.get("level").map(String::as_str),
            Some("0")
        );
    }

    /// The mirror case: one huge region among small ones is worth descending
    /// into even though the region count is comfortable.
    #[test]
    fn descends_into_one_oversized_region() {
        let mut src = String::from("<body>\n");
        for i in 0..4 {
            src.push_str(&format!("<section><h2>Filler{i}</h2><p>x</p></section>\n"));
        }
        src.push_str("<main>\n");
        for i in 0..30 {
            src.push_str(&format!(
                "<article>\n<h3>Piece {i}</h3>\n{}\n</article>\n",
                "<p>line</p>\n".repeat(6)
            ));
        }
        src.push_str("</main>\n</body>\n");
        let got = labels(&src);
        assert!(
            got.iter().any(|(_, l)| l.contains("Piece 7")),
            "a 240-line region must be broken up: {got:?}"
        );
    }

    #[test]
    fn a_document_with_no_structure_falls_back_to_text() {
        let src = "just some prose\n\nin a file that is\n\nnot really html at all\n";
        let s = summary(src);
        assert_eq!(
            s.metadata.get("selection").map(String::as_str),
            Some("text-fallback")
        );
        assert_eq!(s.format, "html", "the format is what the file is");
        assert!(s.items.len() >= 2, "{s:?}");
    }

    /// A dense document is capped, and says so: 600 sibling sections are 600
    /// items, which is 100x the roadmap's one-per-eight-lines budget and a worse
    /// answer than a truncated list that admits it is truncated.
    #[test]
    fn a_dense_document_is_capped_and_says_so() {
        let mut src = String::from("<body>\n");
        for i in 0..600 {
            src.push_str(&format!("<section><h2>S{i}</h2><p>x</p></section>\n"));
        }
        src.push_str("</body>\n");
        let s = summary(&src);
        assert_eq!(s.items.len(), ITEM_BUDGET);
        assert_eq!(
            s.metadata.get("items_shown").map(String::as_str),
            Some("200"),
            "the emitted count is reported too"
        );
        assert_eq!(
            s.metadata.get("items_total").map(String::as_str),
            Some("600"),
            "the full count is reported even though the list of 200 is cut"
        );
    }

    #[test]
    fn explicit_kind_filter_returns_the_whole_tree() {
        let src = "<body><section><h2>A</h2><ul><li>x</li></ul></section><section><h2>B</h2></section></body>";
        let source = Source::from_text(src);
        let opts = SummaryOptions {
            kinds: vec![ItemKind::Heading],
            ..Default::default()
        };
        let s = Html.summarize(&source, &opts);
        assert_eq!(
            s.metadata.get("selection").map(String::as_str),
            Some("all")
        );
        assert_eq!(
            s.items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(),
            vec!["A", "B"]
        );
    }

    // ------------------------------------------------------------ the items

    #[test]
    fn a_region_is_labelled_by_the_heading_it_contains() {
        let src = "<body><section class=\"card\"><h2>Your party</h2><p>text</p></section></body>";
        let got = labels(src);
        assert!(
            got.contains(&("element".to_owned(), "section.card: Your party".to_owned())),
            "{got:?}"
        );
        assert!(got.contains(&("heading".to_owned(), "Your party".to_owned())), "{got:?}");
    }

    #[test]
    fn an_id_names_an_element_that_has_no_text() {
        let src = "<body><div id=\"root\"></div><section>x</section></body>";
        let got = labels(src);
        assert!(got.contains(&("element".to_owned(), "div#root".to_owned())), "{got:?}");
    }

    #[test]
    fn the_title_is_reported_and_in_metadata() {
        let src = "<html><head><title>Seal Harness</title></head><body><section>x</section></body></html>";
        let s = summary(src);
        assert_eq!(
            s.metadata.get("title").map(String::as_str),
            Some("Seal Harness")
        );
        assert!(
            s.items.iter().any(|i| i.label == "title: Seal Harness"),
            "{:?}",
            s.items.iter().map(|i| &i.label).collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_heading_with_inline_markup_keeps_its_text() {
        let src = "<body><section><h1><span>FORMA</span> v0.4.5</h1></section></body>";
        let s = summary(src);
        let h1 = s.items.iter().find(|i| i.kind == ItemKind::Heading).unwrap();
        assert_eq!(h1.label, "FORMA v0.4.5");
    }

    #[test]
    fn a_script_body_is_not_prose_for_a_label() {
        let src = "<body>\n<section>\n<script>function init() {}</script>\n<p>Real</p>\n</section>\n<section>\n<h2>Two</h2>\n</section>\n</body>";
        let got = labels(src);
        assert!(
            !got.iter().any(|(_, l)| l.contains("function init")),
            "{got:?}"
        );
    }

    #[test]
    fn labels_are_single_line_and_non_empty() {
        let src = "<body><section>\n<h2>\n  Multi\n  line\n</h2>\n<p>x</p>\n</section></body>";
        let s = summary(src);
        for item in &s.items {
            assert!(!item.label.is_empty(), "{:?}", item);
            assert!(!item.label.contains('\n'), "{:?}", item.label);
            assert!(!item.label.contains('\t'), "{:?}", item.label);
        }
    }

    // ---------------------------------------------------------------- geometry

    #[test]
    fn cuts_account_a_parent_as_its_own_opening_tag() {
        let src = "<body>\n<main>\n<h2>A</h2>\n<h2>B</h2>\n</main>\n</body>\n";
        let source = Source::from_text(src);
        let doc = scan(src);
        let cands = candidates(&doc, &source);
        let cs = adaptive::cuts(&cut_input(&cands));
        // Level 0 keeps `main` only, which accounts for its whole extent: lines
        // 2 through 5.
        assert_eq!(cs[0].items, 1);
        assert_eq!(cs[0].largest, 4);
        // Level 1 adds the two headings, and every region is now one line: each
        // node accounts only from its own start to the next one's, so the parent
        // is no longer charged for the body its children cover.
        assert_eq!(cs[1].items, 3);
        assert_eq!(cs[1].largest, 1);
        assert!(
            cs[1].largest < cs[0].largest,
            "descending must shrink the worst region: {} vs {}",
            cs[1].largest,
            cs[0].largest
        );
    }

    #[test]
    fn cost_trades_largest_region_against_item_count() {
        let small = Cut {
            level: 0,
            items: 4,
            largest: 10,
        };
        let deep = Cut {
            level: 1,
            items: 12,
            largest: 3,
        };
        assert_eq!(small.cost(), 14.0);
        assert_eq!(deep.cost(), 15.0);
        assert!(small.cost() < deep.cost());
    }

    #[test]
    fn spans_nest_and_never_partially_overlap() {
        let src = "<body>\n<section>\n<h2>A</h2>\n<div>\n<ul>\n<li>x</li>\n</ul>\n</div>\n</section>\n</body>\n";
        let s = summary(src);
        for (i, a) in s.items.iter().enumerate() {
            for b in s.items.iter().skip(i + 1) {
                let overlaps = a.span.start < b.span.end && b.span.start < a.span.end;
                if overlaps {
                    let a_in_b = a.span.start <= b.span.start && b.span.end <= a.span.end;
                    let b_in_a = b.span.start <= a.span.start && a.span.end <= b.span.end;
                    assert!(a_in_b || b_in_a, "{} and {} partially overlap", a.label, b.label);
                }
            }
        }
    }

    #[test]
    fn content_sniffing_recognises_a_document() {
        assert!(looks_like_html("<!doctype html>\n<html><body>x</body></html>"));
        assert!(looks_like_html("<div class='a'>x</div>"));
        assert!(!looks_like_html("# A Markdown file\n\nwith prose\n"));
        assert!(!looks_like_html("def main():\n    return a < b\n"));
    }
}

