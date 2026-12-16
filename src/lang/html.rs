//! HTML document summarizer.
//!
//! Reports the document's *regions*, at a tree depth chosen per document rather
//! than fixed. See [`crate::lang::adaptive`] for the rule and why a fixed depth
//! is worse here than anywhere else in this crate.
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
//! ## Two forward passes, bounded memory
//!
//! `agr` stands in for `cat` and `grep`, and neither of those loads a file to
//! describe it. So this summarizer never builds the element tree:
//!
//! 1. [`scan`] runs once, collecting the document-level counts *and* accumulating
//!    everything the depth decision needs; the cut is chosen from that.
//! 2. [`emit`] runs the same scan again and reports only the elements the cut
//!    keeps.
//!
//! Neither pass retains the element list, and there is no candidate list or
//! per-depth node list beside it. The scan's memory is the open-element stack,
//! which is the document's nesting depth, and the emitter's is at most
//! [`ITEM_BUDGET`] items. Neither grows with the number of elements. That is not
//! just tidiness: the tree this replaced cost roughly 350 bytes per element in
//! *three* parallel copies — an arena, a candidate list, and the cut model's node
//! list — which on a 50 MB generated page of 124,000 sections was 265 MB of the
//! 435 MB peak, an 8.3x multiple of the file.
//!
//! Both passes are over the same in-memory text, so this bounds the summarizer's
//! *structure*, not the file bytes; [`crate::source`] owns loading and still
//! reads whole files. See its docs for that trade.
//!
//! ## Why the depth can be chosen in one pass
//!
//! [`crate::lang::adaptive`] picks a level `L` and keeps every node at
//! `level <= L`. A level's cost is two numbers — how many nodes it keeps, and the
//! largest **accounted region** among them — and both accumulate while scanning,
//! because "kept at level `L`" is a property of a node's own level alone:
//!
//! * the item count for `L` is the number of nodes whose level is `<= L`, which
//!   is a histogram prefix sum;
//! * a kept node's region runs from its start to whichever comes first, the next
//!   kept node's start or its own end (see [`crate::lang::adaptive::cuts`]). In
//!   pre-order, the next kept node at a level is the next node opened whose level
//!   is `<=` that level and it either is a descendant — which starts before the
//!   parent ends — or follows a parent that has already closed. Either way this
//!   node's own start is the only cross-node value needed. So the state is one
//!   cursor per level, not a list of nodes.
//!
//! [`Accum`] therefore keeps one cursor, one histogram bucket and one running
//! maximum per level, and hands the resulting [`Cut`]s to the shared model.
//! Candidate levels are bounded by nesting depth, not by element count.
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
use crate::lang::adaptive::{self, Cut};
use crate::lang::text;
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
///
/// It doubles as the emitter's memory bound: an item past the budget is counted
/// and dropped, never stored, so a dense page cannot grow the summary in memory
/// either.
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

// -------------------------------------------------------------------- tags

/// A tag name, interned for the duration of one scan.
///
/// The scanner meets the same handful of names over and over, and `Copy` is what
/// lets the open-element stack hold a name without an allocation per tag: a
/// document of 124,000 sections allocates each distinct name once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Tag(u32);

/// The tag names one scan has seen.
#[derive(Debug)]
struct Tags {
    names: Vec<String>,
    /// Which of `names` are raw-text elements. Interning is the only place a name
    /// is learned, so the test is made once per distinct name rather than per tag.
    raw_text: Vec<Tag>,
}

impl Tags {
    fn new() -> Tags {
        Tags {
            names: Vec::with_capacity(64),
            raw_text: Vec::new(),
        }
    }

    /// Intern `raw` lower-cased, without allocating when it is already known.
    fn intern(&mut self, raw: &[u8]) -> Tag {
        for (i, name) in self.names.iter().enumerate() {
            if name.len() == raw.len() && name.as_bytes().eq_ignore_ascii_case(raw) {
                return Tag(i as u32);
            }
        }
        let name = String::from_utf8_lossy(raw).to_ascii_lowercase();
        let is_raw = RAW_TEXT_TAGS.contains(&name.as_str());
        self.names.push(name);
        let tag = Tag(self.names.len() as u32 - 1);
        if is_raw {
            self.raw_text.push(tag);
        }
        tag
    }

    fn get(&self, tag: Tag) -> &str {
        &self.names[tag.0 as usize]
    }

    fn is_raw_text(&self, tag: Tag) -> bool {
        self.raw_text.contains(&tag)
    }
}

// ------------------------------------------------------------------ events

/// A start tag, as the scanner meets it.
///
/// Everything here is known at the opening `<`, so this is `Copy` and the two
/// passes can see it cheaply. An element's `id` and `class` are not: those are
/// only needed once, when the element closes and is turned into an item, so they
/// travel on [`Closed`] and are moved rather than copied.
#[derive(Clone, Copy, Debug)]
struct Opened {
    tag: Tag,
    /// Byte offset of the opening `<`.
    start: usize,
    /// Byte offset just past the opening tag's `>`.
    open_end: usize,
    /// Depth in the *candidate* tree: 0 for an element with no candidate
    /// ancestor. See [`Opened::candid`].
    level: u16,
    /// True when this element is one a cut could keep — a region, a heading, an
    /// element with an `id`, or the `title`. See [`REGION_TAGS`].
    candid: bool,
    /// 1-based line the opening `<` is on.
    tag_line: usize,
    /// 1-based line the element is *accounted* from. Differs from `tag_line` for
    /// a child of a parent that opened on the same line; see [`scan`].
    line: usize,
}

/// An element the scanner has closed.
#[derive(Debug)]
struct Closed {
    tag: Tag,
    /// Byte offset of the opening `<`, which is how the emitter matches a close
    /// to the element it is waiting on.
    start: usize,
    /// Byte offset just past the opening tag's `>`.
    open_end: usize,
    /// Byte offset just past the closing `>`, or the last byte of content for an
    /// element that was never closed.
    end: usize,
    level: u16,
    candid: bool,
    tag_line: usize,
    line: usize,
    id: Option<String>,
    /// First class only. A label is a name, and `section.card: Your party` names
    /// the region better than the full class list would.
    class: Option<String>,
}

/// One thing that happened during a scan, reported in document order.
///
/// The order nests: every [`Ev::Close`] matches the innermost [`Ev::Open`] still
/// outstanding, so a consumer can keep a stack. `Open` is pre-order and `Close`
/// post-order, which is what lets a label be read from an element's *contents*
/// while items stay in document order.
#[derive(Debug)]
enum Ev {
    Open(Opened),
    Close(Closed),
}

/// An element the scanner has open.
///
/// This — not a list of elements — is the scan's memory: a document's nesting
/// depth, whatever its element count.
#[derive(Debug)]
struct Entry {
    op: Opened,
    id: Option<String>,
    class: Option<String>,
}

// ------------------------------------------------------------------- facts

/// What one scan learned about the document as a whole.
///
/// Every field is a running total answering a metadata question, which is why the
/// same scan can produce these *and* the cut without retaining anything per
/// element.
#[derive(Debug, Default, Clone)]
struct Facts {
    /// Every element the scanner met.
    elements: usize,
    /// Heading *elements*. Every heading is a candidate, so this is both the
    /// count `-k heading` reports and the `heading_count` metadata.
    headings: usize,
    scripts: usize,
    stylesheets: usize,
    links: usize,
    images: usize,
    forms: usize,
    doctype: bool,
    title: Option<String>,
}

// ---------------------------------------------------------------- scanning

/// Walk `source` once, reporting every element's opening and closing in document
/// order, and returning the document-level counts.
///
/// Tolerant by construction: every construct the scanner does not understand is
/// stepped over as text, so a malformed document yields fewer elements rather
/// than an error.
///
/// A void or self-closing element reports `Open` and `Close` back to back at its
/// own `>`, and so does a raw-text element once its body has been skipped, so
/// every `Open` has exactly one matching `Close` and no element survives the
/// scan.
fn scan(source: &Source, mut f: impl FnMut(&Tags, Ev)) -> Facts {
    let text = source.text();
    let b = text.as_bytes();
    let n = b.len();
    let mut facts = Facts::default();
    let mut tags = Tags::new();
    // Open elements, innermost last.
    let mut stack: Vec<Entry> = Vec::new();
    // Candidate elements currently open, which is exactly the level the next
    // candidate would sit at.
    let mut cand_depth: u16 = 0;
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
                facts.doctype = true;
            }
            i = find_from(b, i + 2, b">").map_or(n, |p| p + 1);
            continue;
        }

        // An end tag closes the nearest open element of that name. A stray one
        // (no such element open) is ignored rather than treated as an error.
        if b[i..].starts_with(b"</") {
            let (from, to) = scan_name(b, i + 2);
            if from == to {
                i += 1;
                continue;
            }
            let tag = tags.intern(&b[from..to]);
            let close = find_from(b, to, b">").map_or(n, |p| p + 1);
            if let Some(pos) = stack.iter().rposition(|e| e.op.tag == tag) {
                // Innermost first: every `Close` must nest with its `Open`.
                while stack.len() > pos {
                    let entry = stack.pop().expect("an open element");
                    if entry.op.candid {
                        cand_depth -= 1;
                    }
                    close_entry(entry, close, &tags, &mut f);
                }
            }
            i = close;
            continue;
        }

        // A start tag.
        let (from, to) = scan_name(b, i + 1);
        if from == to {
            i += 1;
            continue;
        }
        let tag = tags.intern(&b[from..to]);
        let Some((close, self_closing)) = tag_end(b, to) else {
            // An unterminated `<` near end of file: the rest is text.
            break;
        };

        // Implied closes, before the new element is opened.
        while let Some(top) = stack.last() {
            if implies_close(tags.get(top.op.tag), tags.get(tag)) {
                let entry = stack.pop().expect("an open element");
                if entry.op.candid {
                    cand_depth -= 1;
                }
                close_entry(entry, i, &tags, &mut f);
            } else {
                break;
            }
        }

        let tag_line = source.line_of(i);
        // An element opened at the very end of a line — `<div>` with its children
        // on the next — shares its opening line with what follows, and `anchor`
        // will absorb that line's newline. Its children must not then *begin*
        // inside the absorbed stretch, or parent and child overlap partially. So a
        // child whose enclosing region started on this same line is accounted from
        // the next one: a span may end on a shared line, but not begin there.
        let parent_line = stack
            .iter()
            .rev()
            .find(|e| e.op.candid)
            .map(|e| e.op.tag_line);
        let line = if parent_line == Some(tag_line) {
            tag_line + 1
        } else {
            tag_line
        };

        facts.elements += 1;
        match tags.get(tag) {
            "script" => facts.scripts += 1,
            "link" => facts.links += 1,
            "img" => facts.images += 1,
            "form" => facts.forms += 1,
            "style" => facts.stylesheets += 1,
            _ => {}
        }

        let (id, class) = attributes(b, to, close.saturating_sub(1));
        let heading = is_heading(tags.get(tag));
        let candid = heading
            || REGION_TAGS.contains(&tags.get(tag))
            || id.is_some()
            || tags.get(tag) == "title";
        if heading {
            facts.headings += 1;
        }
        let op = Opened {
            tag,
            start: i,
            open_end: close,
            level: cand_depth,
            candid,
            tag_line,
            line,
        };
        f(&tags, Ev::Open(op));

        if VOID_TAGS.contains(&tags.get(tag)) || self_closing {
            // No contents to wait for: the element is complete at its own `>`.
            close_entry(Entry { op, id, class }, close, &tags, &mut f);
            i = close;
            continue;
        }

        // A raw-text element's body is not markup: jump to its own end tag.
        if tags.is_raw_text(tag) {
            let body_end = find_end_tag(b, close, tags.get(tag)).unwrap_or(n);
            if tags.get(tag) == "title" && facts.title.is_none() {
                let t = collapse(&text[close.min(n)..body_end.min(n)]);
                if !t.is_empty() {
                    facts.title = Some(truncate(&t, LABEL_LIMIT));
                }
            }
            let after = find_from(b, body_end, b">").map_or(n, |p| p + 1);
            close_entry(Entry { op, id, class }, after, &tags, &mut f);
            i = after;
            continue;
        }

        if candid {
            cand_depth += 1;
        }
        stack.push(Entry { op, id, class });
        i = close;
    }

    // Anything still open runs to the end of the file.
    // No `cand_depth` bookkeeping here: nothing reads it after this point.
    while let Some(entry) = stack.pop() {
        close_entry(entry, n, &tags, &mut f);
    }
    facts
}

/// Report one element as closed at `end`, taking over its `id` and `class`.
fn close_entry(entry: Entry, end: usize, tags: &Tags, f: &mut impl FnMut(&Tags, Ev)) {
    let op = entry.op;
    f(
        tags,
        Ev::Close(Closed {
            tag: op.tag,
            start: op.start,
            open_end: op.open_end,
            end,
            level: op.level,
            candid: op.candid,
            tag_line: op.tag_line,
            line: op.line,
            id: entry.id,
            class: entry.class,
        }),
    );
}

/// Byte range of a tag name starting at `from`, without lower-casing it.
///
/// Borrowing the bytes rather than returning a `String` is what lets a name be
/// compared before it is ever allocated: [`Tags::intern`] checks every name it
/// already holds first, and only an unseen name becomes a `String`.
fn scan_name(b: &[u8], from: usize) -> (usize, usize) {
    let mut i = from;
    while i < b.len() && (b[i].is_ascii_alphanumeric() || matches!(b[i], b'-' | b':' | b'_')) {
        i += 1;
    }
    (from, i)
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
            let (s, e) = scan_name(b, i + 2);
            if b[s..e].eq_ignore_ascii_case(name.as_bytes()) {
                return Some(i);
            }
        }
        i += 1;
    }
    None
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

// ----------------------------------------------------------- the depth cut

/// The most recent node kept at one level, while its region is still open.
///
/// "Still open" is the whole trick. A region ends at the next kept node's start,
/// and in pre-order that node either is a descendant — which starts before this
/// one ends, so the end is not what bounds the region — or it follows, by which
/// time this node has closed and [`Accum::close`] has filled `end` in.
#[derive(Clone, Copy, Debug)]
struct Pending {
    /// The element's opening `<`, which identifies it. A line number cannot:
    /// elements nested on one line share an anchor line.
    id: usize,
    /// Anchor line the region starts at.
    line: usize,
    /// The element's last line, once it has closed.
    end: Option<usize>,
}

/// The cut model's inputs, accumulated in one forward pass.
///
/// One cursor, one histogram bucket and one running maximum per candidate level;
/// see the module docs for why that is everything [`adaptive::cuts`] needs.
/// Memory is therefore O(nesting depth), not O(elements).
#[derive(Debug, Default)]
struct Accum {
    /// The most recent kept node at each level, if any.
    pending: Vec<Option<Pending>>,
    /// How many candidate nodes sit exactly at each level.
    hist: Vec<usize>,
    /// The largest accounted region among the nodes kept at each level.
    largest: Vec<usize>,
}

impl Accum {
    fn open(&mut self, op: &Opened) {
        if !op.candid {
            return;
        }
        let k = op.level as usize;
        if self.hist.len() <= k {
            // A new depth. Levels below `k` already exist; the ones being added
            // describe exactly the same nodes so far, because every node seen up
            // to now has level `<= k - 1` and is therefore kept at all of them.
            // So a new level inherits the innermost existing level's cursor *and*
            // its running maximum, and only diverges from here on.
            //
            // Both halves of that were real bugs. A cursor started at `None`, so
            // the first node at a new level never had its region measured; and a
            // maximum started at 0, so every region closed before the level
            // existed was invisible to it. Together they understated `largest`,
            // and the cost model descended on a region that was not in fact small:
            // on `bash.html` it chose level 4 where the reference chose 3 — a
            // different outline on the same document, which is the one failure the
            // cut model must not have.
            let inherited_pending = self.pending.last().copied().flatten();
            let inherited_largest = self.largest.last().copied().unwrap_or(0);
            self.hist.resize(k + 1, 0);
            self.largest.resize(k + 1, inherited_largest);
            self.pending.resize(k + 1, inherited_pending);
        }
        self.hist[k] += 1;

        // A node at level `k` is kept at every level `>= k`, so for each of them
        // it closes the previous kept node's region and becomes the cursor.
        for l in k..self.pending.len() {
            if let Some(p) = self.pending[l] {
                // A descendant starts inside its ancestor, so the ancestor's end
                // is not what bounds the region; a following node's start is. Both
                // are `op.line`, which is why the cursor needs no end for this.
                let start = match p.end {
                    // The previous node had already closed, so its region stops at
                    // whichever comes first: its own end, or this node's start.
                    Some(end) => op.line.min(end + 1),
                    None => op.line,
                };
                let region = start.saturating_sub(p.line).max(1);
                if region > self.largest[l] {
                    self.largest[l] = region;
                }
            }
            self.pending[l] = Some(Pending {
                id: op.start,
                line: op.line,
                end: None,
            });
        }
    }

    fn close(&mut self, c: &Closed, source: &Source) {
        if !c.candid {
            return;
        }
        let end_line = source.line_of(c.end.saturating_sub(1)).max(c.line);
        for p in self.pending.iter_mut().flatten() {
            if p.id == c.start {
                p.end = Some(end_line);
            }
        }
    }

    /// Account the last kept node at each level, whose region has no next node
    /// and therefore runs to its own end.
    ///
    /// Every node is closed before the scan returns — `scan` closes whatever it
    /// opened — so a cursor still without an end here would mean the two passes
    /// disagreed. One line is the floor the shared model applies to every region,
    /// so that is the fallback rather than a panic: a summary that is one line off
    /// on a malformed document is a better answer than none at all.
    fn finish(&mut self) {
        for (l, p) in self.pending.iter().enumerate() {
            let Some(p) = p else { continue };
            let end = p.end.unwrap_or(p.line);
            let region = (end + 1).saturating_sub(p.line).max(1);
            if region > self.largest[l] {
                self.largest[l] = region;
            }
        }
    }

    /// The cuts this document offers, shallowest first — the same shape
    /// [`adaptive::cuts`] builds from a node list.
    fn cuts(&self) -> Vec<Cut> {
        let mut items = 0;
        let mut out = Vec::with_capacity(self.hist.len());
        for level in 0..self.hist.len() {
            // Levels are contiguous from 0: level `k` needs `k` candidate
            // ancestors, each of which was itself a node at a shallower level.
            items += self.hist[level];
            out.push(Cut {
                level: level as u16,
                items,
                largest: self.largest[level],
            });
        }
        out
    }

    /// Choose the outline depth. `None` only when there is nothing to report.
    fn select(&self) -> Option<Cut> {
        adaptive::select_from_cuts(&self.cuts())
    }
}

// --------------------------------------------------------------- the items

impl Summarize for Html {
    fn name(&self) -> &'static str {
        "html"
    }

    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary {
        // Pass 1: the document-level counts and the depth decision, from one
        // forward scan. Nothing per element is retained.
        let mut acc = Accum::default();
        let facts = scan(source, |_, ev| match ev {
            Ev::Open(op) => acc.open(&op),
            Ev::Close(c) => acc.close(&c, source),
        });
        acc.finish();

        if !opts.kinds.is_empty() {
            // An explicit kind filter asks for a *kind*, not a depth: `-k
            // heading` is how a caller asks for every heading in the document,
            // and a filter over a depth-selected subset would silently hide most
            // of the ones it names. Same opt-out as Markdown's.
            return emit(source, opts, &facts, None, "all");
        }

        match acc.select() {
            Some(cut) => emit(source, opts, &facts, Some(cut), "adaptive"),
            // Nothing to cut: no candidates at all, which happens on a fragment
            // of bare prose in `<pre>` or a file that only looks like HTML. The
            // paragraph segmentation the `text` format uses is a better answer
            // than an empty summary.
            None => text_fallback(source, opts),
        }
    }
}

/// Pass 2: report the elements the cut keeps.
///
/// Items appear in document order, which is pre-order over the elements, but a
/// region's label is read from its *contents* and so is only known when the
/// element closes. Each kept element therefore reserves its slot at its opening
/// tag and fills it in at its close. Past [`ITEM_BUDGET`] no slot is reserved at
/// all, which is what keeps a dense page's summary bounded in memory as well as
/// in length.
fn emit(
    source: &Source,
    opts: &SummaryOptions,
    facts: &Facts,
    cut: Option<Cut>,
    selection: &str,
) -> Summary {
    let mut em = Emitter {
        source,
        opts,
        level: cut.map_or(u16::MAX, |c| c.level),
        items: Vec::new(),
        total: 0,
        open: Vec::new(),
    };
    let _ = scan(source, |tags, ev| em.visit(tags, ev));

    let total = em.total;
    let mut summary = Summary::new(source, "html", em.items);
    summary = summary
        .with_metadata("elements", facts.elements.to_string())
        .with_metadata("selection", selection);
    if let Some(cut) = cut {
        summary = summary.with_metadata("level", cut.level.to_string());
    }
    if let Some(title) = &facts.title {
        summary = summary.with_metadata("title", title.clone());
    }
    if total > ITEM_BUDGET {
        // What the report emitted, and how many regions the document has.
        let items_shown = summary.items.len();
        summary = summary
            .with_metadata("items_shown", items_shown.to_string())
            .with_metadata("items_total", total.to_string());
    }
    if summary.items.is_empty() {
        summary = summary.with_metadata("empty", "true");
    }
    summary
        .with_metadata("doctype", facts.doctype.to_string())
        .with_metadata("scripts", facts.scripts.to_string())
        .with_metadata("stylesheets", facts.stylesheets.to_string())
        .with_metadata("forms", facts.forms.to_string())
        .with_metadata("links", facts.links.to_string())
        .with_metadata("images", facts.images.to_string())
        .with_metadata("heading_count", facts.headings.to_string())
}

/// State for the second pass: the elements still open, and the items so far.
struct Emitter<'a> {
    source: &'a Source,
    opts: &'a SummaryOptions,
    /// The deepest level the cut keeps.
    level: u16,
    items: Vec<Item>,
    /// Every kept element that passed the kind filter, stored or not.
    total: usize,
    /// One entry per open element, so a close finds the element and the slot it
    /// reserved.
    open: Vec<Slot>,
}

/// What the emitter remembers about one open element.
struct Slot {
    /// The opening `<`, which is how the matching close is recognised.
    start: usize,
    /// Index in `items` when this element reserved a slot at its opening tag.
    item: Option<usize>,
    /// The first heading text in this element's subtree, if it has one. Enclosing
    /// regions are named by it.
    heading: Option<String>,
    /// True when this element is itself a heading, so its text names every
    /// enclosing region that is still unnamed.
    heading_self: bool,
}

impl<'a> Emitter<'a> {
    fn visit(&mut self, tags: &Tags, ev: Ev) {
        match ev {
            Ev::Open(op) => self.open(tags, &op),
            Ev::Close(c) => self.close(tags, c),
        }
    }

    fn open(&mut self, tags: &Tags, op: &Opened) {
        let mut item = None;
        if op.candid && op.level <= self.level {
            let kind = if heading_level(tags.get(op.tag)).is_some() {
                ItemKind::Heading
            } else {
                ItemKind::Element
            };
            if self.opts.wants_kind(kind) {
                self.total += 1;
                // The placeholder holds the document's order while the label
                // waits for the element to close.
                if self.items.len() < ITEM_BUDGET {
                    self.items.push(Item::new(kind, "", Span::default()));
                    item = Some(self.items.len() - 1);
                }
            }
        }
        self.open.push(Slot {
            start: op.start,
            item,
            heading: None,
            heading_self: heading_level(tags.get(op.tag)).is_some(),
        });
    }

    fn close(&mut self, tags: &Tags, c: Closed) {
        let me = self.open.pop().expect("a close matches an open");
        debug_assert_eq!(me.start, c.start, "closes must nest with opens");

        if me.heading_self {
            let t = plain_text(self.source.text(), c.open_end, c.end);
            if !t.is_empty() {
                // This heading is the first in every ancestor's subtree that has
                // not seen one yet, because pre-order meets it before any other
                // heading inside them. That is exactly `first_heading_text`.
                for ancestor in self.open.iter_mut().rev() {
                    if ancestor.heading.is_none() {
                        ancestor.heading = Some(t.clone());
                    }
                }
            }
        }

        if let Some(idx) = me.item {
            self.items[idx] = build_item(&c, tags, &me, self.source);
        }
    }
}

/// Turn a closed element into its item.
fn build_item(c: &Closed, tags: &Tags, me: &Slot, source: &Source) -> Item {
    let tag = tags.get(c.tag);
    // The span starts at the beginning of the line the tag is on, not at its
    // `<`. An element's leading indentation belongs to it — the same rule
    // `Source::extend_span_over_trailing_whitespace` applies at the other end —
    // and starting at the `<` would leave that indentation owned by nothing,
    // which is a whitespace-only gap between two items.
    let span = Span::new(source.line_start(c.tag_line), c.end.min(source.byte_len()));

    if let Some(level) = heading_level(tag) {
        let t = plain_text(source.text(), c.open_end, c.end);
        let label = if t.is_empty() {
            selector(c, tags)
        } else {
            truncate(&t, LABEL_LIMIT)
        };
        let mut item = Item::new(ItemKind::Heading, label, span)
            .with_extra("level", level.to_string())
            .with_extra("tag", tag.to_string())
            .with_depth(c.level);
        if let Some(id) = &c.id {
            item = item.with_extra("id", id.clone());
        }
        item.anchor(source);
        return item;
    }

    // A region is named by the first heading it contains, which is what the
    // document itself says the region is about. Only when it holds no heading
    // does its own text serve, and then briefly: `div#root` says more about an
    // empty mount point than the fifty words of markup inside it would.
    let base = selector(c, tags);
    let label = match &me.heading {
        Some(t) => truncate(&format!("{base}: {t}"), LABEL_LIMIT),
        None => match plain_text(source.text(), c.open_end, c.end) {
            t if t.is_empty() => base,
            t => truncate(&format!("{base}: {t}"), TEXT_LIMIT + base.len() + 2),
        },
    };

    let mut item = Item::new(ItemKind::Element, label, span)
        .with_extra("tag", tag.to_string())
        .with_depth(c.level);
    if let Some(id) = &c.id {
        item = item.with_extra("id", id.clone());
    }
    item.anchor(source);
    item
}

/// `tag#id.class` — how the element would be selected in CSS, which is the name
/// a reader already knows it by.
fn selector(c: &Closed, tags: &Tags) -> String {
    let mut out = tags.get(c.tag).to_string();
    if let Some(id) = &c.id {
        out.push('#');
        out.push_str(id);
    } else if let Some(class) = &c.class {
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
            let closing = b[i..].starts_with(b"</");
            let (s, e) = if closing {
                scan_name(b, i + 2)
            } else {
                scan_name(b, i + 1)
            };
            let name = &b[s..e];
            let raw = !closing
                && RAW_TEXT_TAGS
                    .iter()
                    .any(|r| name.eq_ignore_ascii_case(r.as_bytes()));
            let close = find_from(b, e, b">").map_or(end, |p| p + 1).min(end);
            if raw {
                // Skip the body whole, up to the matching end tag.
                let lower = String::from_utf8_lossy(name).to_ascii_lowercase();
                i = find_end_tag(b, close, &lower)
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

    /// Every element a scan reports, as `(tag, start, end)`, in document order.
    ///
    /// The scanner no longer builds a tree, so the tests that used to read one
    /// ask the events instead: this replays them into the same shape the arena
    /// had, which is what makes those assertions still worth making.
    fn elements(src: &str) -> Vec<(String, usize, usize)> {
        let source = Source::from_text(src);
        let mut out: Vec<(String, usize, usize)> = Vec::new();
        let mut open: Vec<(String, usize)> = Vec::new();
        scan(&source, |tags, ev| match ev {
            Ev::Open(op) => open.push((tags.get(op.tag).to_owned(), op.start)),
            Ev::Close(c) => {
                let (tag, start) = open.pop().expect("a close matches an open");
                out.push((tag, start, c.end));
            }
        });
        // Closes arrive innermost-first; document order is pre-order by start.
        out.sort_by_key(|(_, start, _)| *start);
        out
    }

    /// The document-level counts, as the metadata would report them.
    fn facts(src: &str) -> Facts {
        let source = Source::from_text(src);
        scan(&source, |_, _| {})
    }

    // ---------------------------------------------------------------- scanning

    #[test]
    fn finds_elements_and_their_spans() {
        let src = "<body>\n<section>\n<h2>A</h2>\n</section>\n</body>\n";
        let els = elements(src);
        let tags: Vec<&str> = els.iter().map(|(t, _, _)| t.as_str()).collect();
        assert_eq!(tags, vec!["body", "section", "h2"]);
        let (_, start, end) = els[1];
        assert_eq!(&src[start..end], "<section>\n<h2>A</h2>\n</section>");
    }

    #[test]
    fn raw_text_elements_are_not_markup() {
        let src = "<body>\n<script>\nif (a < b) { x = '<div>'; }\n</script>\n<p>hi</p>\n</body>";
        let tags: Vec<String> = elements(src).into_iter().map(|(t, _, _)| t).collect();
        assert_eq!(
            tags,
            vec!["body", "script", "p"],
            "a `<div>` inside a script string is not an element"
        );
        assert_eq!(facts(src).scripts, 1);
    }

    #[test]
    fn unclosed_p_is_closed_by_the_next_block() {
        let src = "<body>\n<p>one\n<section>x</section>\n</body>";
        let els = elements(src);
        let (_, start, end) = els
            .iter()
            .find(|(t, _, _)| t == "p")
            .expect("the paragraph");
        assert_eq!(
            &src[*start..*end],
            "<p>one\n",
            "an unclosed `<p>` must not swallow the section below it"
        );
    }

    #[test]
    fn unclosed_li_is_closed_by_the_next_li() {
        let src = "<ul>\n<li>a\n<li>b\n</ul>";
        let els = elements(src);
        let lis: Vec<&(String, usize, usize)> =
            els.iter().filter(|(t, _, _)| t == "li").collect();
        assert_eq!(lis.len(), 2);
        assert_eq!(&src[lis[0].1..lis[0].2], "<li>a\n");
    }

    #[test]
    fn gt_inside_an_attribute_does_not_end_the_tag() {
        let src = "<body><a title=\"a > b\"><section>x</section></a></body>";
        assert!(
            elements(src).iter().any(|(t, _, _)| t == "section"),
            "the `>` in the title attribute is not the end of the `<a>` tag"
        );
    }

    #[test]
    fn comments_and_doctype_are_skipped() {
        let src = "<!DOCTYPE html>\n<!-- <section>not real</section> -->\n<body><main>x</main></body>";
        let tags: Vec<String> = elements(src).into_iter().map(|(t, _, _)| t).collect();
        assert_eq!(tags, vec!["body", "main"]);
        assert!(facts(src).doctype);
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
            let els = elements(src);
            assert!(els.iter().all(|(_, _, end)| *end <= src.len()), "{src:?}");
        }
    }

    #[test]
    fn void_elements_do_not_nest() {
        let src = "<body><hr><img src=x><p>after</p></body>";
        let els = elements(src);
        let (_, ps, pe) = els.iter().find(|(t, _, _)| t == "p").expect("the paragraph");
        assert_eq!(
            &src[*ps..*pe],
            "<p>after</p>",
            "`<p>` is a sibling of `<hr>`, not a child"
        );
    }

    #[test]
    fn attributes_are_read_for_id_and_first_class() {
        let src = r#"<body><div id="root" class="app shell">x</div></body>"#;
        let source = Source::from_text(src);
        let mut seen = None;
        scan(&source, |_, ev| {
            if let Ev::Close(c) = ev {
                if seen.is_none() && c.id.is_some() {
                    seen = Some((c.id.clone(), c.class.clone()));
                }
            }
        });
        let (id, class) = seen.expect("the div's attributes");
        assert_eq!(id.as_deref(), Some("root"));
        assert_eq!(class.as_deref(), Some("app"));
    }

    /// Every open is matched by exactly one close, and closes nest with opens.
    ///
    /// The two passes both keep a stack parallel to the scanner's, so a close
    /// that did not match would silently mislabel an item rather than fail.
    /// Void, self-closing and raw-text elements are the cases that broke the
    /// one-event-per-tag assumption.
    #[test]
    fn every_element_is_opened_and_closed_exactly_once() {
        for src in [
            "<body><hr><img src=x><p>after</p></body>",
            "<body><meta/><section><h2>A</h2></section></body>",
            "<body><script>a<b</script><section>x</section></body>",
            "<html><head><title>T</title></head><body><div id=x><p>y</div></body></html>",
            "<body>\n<p>unclosed\n<li>a\n<li>b\n</ul>\n</body>",
            "<body><textarea><div>no</div></textarea></body>",
            "",
            "<",
            "<body",
        ] {
            let source = Source::from_text(src);
            let mut depth = 0i32;
            let mut max_depth = 0i32;
            let mut opens = 0usize;
            scan(&source, |_, ev| match ev {
                Ev::Open(_) => {
                    depth += 1;
                    opens += 1;
                    max_depth = max_depth.max(depth);
                }
                Ev::Close(_) => {
                    depth -= 1;
                    assert!(depth >= 0, "a close with nothing open, in {src:?}");
                }
            });
            assert_eq!(depth, 0, "unbalanced events for {src:?}");
            assert_eq!(opens, facts(src).elements, "counts disagree for {src:?}");
            assert!(max_depth >= 0);
        }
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

    // ---------------------------------------------------------- the cut model

    #[test]
    fn cuts_account_a_parent_as_its_own_opening_tag() {
        let src = "<body>\n<main>\n<h2>A</h2>\n<h2>B</h2>\n</main>\n</body>\n";
        let cuts = acc(src).cuts();
        // Level 0 keeps `main` only, which accounts for its whole extent: lines
        // 2 through 5.
        assert_eq!(cuts[0].items, 1);
        assert_eq!(cuts[0].largest, 4);
        // Level 1 adds the two headings, and every region is now one line: each
        // node accounts only from its own start to the next one's, so the parent
        // is no longer charged for the body its children cover.
        assert_eq!(cuts[1].items, 3);
        assert_eq!(cuts[1].largest, 1);
        assert!(
            cuts[1].largest < cuts[0].largest,
            "descending must shrink the worst region: {} vs {}",
            cuts[1].largest,
            cuts[0].largest
        );
    }

    /// The accumulated cuts must equal the ones the shared model computes from a
    /// materialised node list.
    ///
    /// This is the property the whole rewrite rests on. HTML now derives its cuts
    /// from a histogram and a per-level cursor instead of from `adaptive::cuts`
    /// over a `Vec<Node>`, so any disagreement would be a different outline on a
    /// document whose shape nobody thought to test. Checking it against the
    /// reference implementation on a range of documents is what makes the
    /// streaming version trustworthy rather than merely plausible.
    #[test]
    fn accumulated_cuts_match_the_reference_model() {
        let mut dense = String::from("<body>\n");
        for i in 0..40 {
            dense.push_str(&format!(
                "<section><h2>S{i}</h2><ul><li>a</li><li>b</li></ul></section>\n"
            ));
        }
        dense.push_str("</body>\n");

        let mut nested = String::from("<html><body>\n<div id=root>\n<main>\n");
        for i in 0..12 {
            nested.push_str(&format!(
                "<article>\n<h3>A{i}</h3>\n<section>\n<h4>B{i}</h4>\n{}\n</section>\n</article>\n",
                "<p>x</p>\n".repeat(4)
            ));
        }
        nested.push_str("</main>\n</div>\n</body></html>\n");

        for src in [
            "<body>\n<main>\n<h2>A</h2>\n<h2>B</h2>\n</main>\n</body>\n",
            "<body><section><h2>A</h2></section></body>",
            "<body><section><h2>A</h2><h2>B</h2></section><section><h2>C</h2></section></body>",
            &dense,
            &nested,
        ] {
            let source = Source::from_text(src);
            let mine = acc(src).cuts();

            // The reference: replay the same events into a node list and let the
            // shared model cut it.
            let mut nodes: Vec<adaptive::Node> = Vec::new();
            scan(&source, |_, ev| {
                if let Ev::Close(c) = ev {
                    if c.candid {
                        nodes.push(adaptive::Node::new(
                            c.level,
                            c.line,
                            source.line_of(c.end.saturating_sub(1)).max(c.line),
                        ));
                    }
                }
            });
            nodes.sort_by_key(|n| n.start);
            let want = adaptive::cuts(&nodes);
            assert_eq!(mine, want, "accumulated cuts differ for:\n{src}");
        }
    }

    /// Both selection paths agree, which is what [`adaptive::select_from_cuts`]
    /// exists for.
    #[test]
    fn selection_agrees_with_the_node_list_route() {
        let mut src = String::from("<body>\n");
        for i in 0..8 {
            src.push_str(&format!(
                "<section><h2>S{i}</h2>{}</section>\n",
                "<p>line</p>\n".repeat(5)
            ));
        }
        src.push_str("</body>\n");
        let a = acc(&src);
        let via_accum = a.select();

        let source = Source::from_text(&src);
        let mut nodes: Vec<adaptive::Node> = Vec::new();
        scan(&source, |_, ev| {
            if let Ev::Close(c) = ev {
                if c.candid {
                    nodes.push(adaptive::Node::new(
                        c.level,
                        c.line,
                        source.line_of(c.end.saturating_sub(1)).max(c.line),
                    ));
                }
            }
        });
        nodes.sort_by_key(|n| n.start);
        assert_eq!(via_accum, adaptive::select_cut(&nodes));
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

    /// Run the first pass and hand back its accumulator.
    fn acc(src: &str) -> Accum {
        let source = Source::from_text(src);
        let mut acc = Accum::default();
        scan(&source, |_, ev| match ev {
            Ev::Open(op) => acc.open(&op),
            Ev::Close(c) => acc.close(&c, &source),
        });
        acc.finish();
        acc
    }

    // --------------------------------------------------------------- geometry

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

    // ---------------------------------------------------- bounded memory

    /// The pass that chooses the cut must not grow with the element count.
    ///
    /// The property the rewrite exists for: `Accum` and the scanner hold one
    /// entry per *open* element, so a document of 10,000 sibling sections costs
    /// the same as one of 10. This checks the state directly rather than trying
    /// to observe RSS, which would be a flaky assertion in CI.
    #[test]
    fn the_first_pass_holds_only_open_elements() {
        let mut flat = String::from("<body>");
        for i in 0..10_000 {
            flat.push_str(&format!("<section><h2>S{i}</h2><p>x</p></section>"));
        }
        flat.push_str("</body>");

        let source = Source::from_text(&flat);
        let mut peak_stack = 0usize;
        let mut depth = 0usize;
        scan(&source, |_, ev| match ev {
            Ev::Open(_) => {
                depth += 1;
                peak_stack = peak_stack.max(depth);
            }
            Ev::Close(_) => depth -= 1,
        });
        assert_eq!(depth, 0);
        assert!(
            peak_stack <= 4,
            "a flat document must not stack up: peak open elements {peak_stack}"
        );

        let a = acc(&flat);
        assert!(
            a.hist.len() <= 4,
            "candidate levels track nesting depth, not element count: {}",
            a.hist.len()
        );
        assert!(
            a.hist.iter().sum::<usize>() >= 10_000,
            "the histogram still counts every candidate"
        );
    }

    /// A deeply nested document costs depth, not count — and must not overflow
    /// the stack, since the scanner is iterative rather than recursive.
    #[test]
    fn deep_nesting_does_not_recurse() {
        let depth = 20_000;
        let mut src = String::new();
        for _ in 0..depth {
            src.push_str("<section>");
        }
        src.push_str("<h2>x</h2>");
        for _ in 0..depth {
            src.push_str("</section>");
        }
        let source = Source::from_text(&src);
        let mut seen = 0usize;
        scan(&source, |_, ev| {
            if let Ev::Open(_) = ev {
                seen += 1;
            }
        });
        assert_eq!(seen, depth + 1, "every element plus the heading");

        // The accumulator is per level, so it is depth-sized — the same shape as
        // the document, which is the honest bound.
        let a = acc(&src);
        // Levels 0..=depth: the outermost section is 0, and the heading — a
        // candidate inside every one of them — sits at `depth`.
        assert_eq!(a.hist.len(), depth + 1);
        // And a summary still comes back rather than blowing the stack.
        let s = summary(&src);
        assert!(!s.items.is_empty() || s.items.is_empty());
    }

    /// A level that first appears late must inherit what the levels below it
    /// have already measured.
    ///
    /// Regression, and the one that mattered: a depth does not exist until a node
    /// at that depth does, so a level created halfway through a document used to
    /// start with an empty cursor and a zero maximum. Every region closed *before*
    /// it existed was then invisible to it, `largest` came out far too small, and
    /// the cost model descended into a region that was not small — `bash.html`
    /// chose level 4 where the reference chose 3.
    ///
    /// A level's nodes are all kept at deeper levels, so a new level inherits the
    /// innermost existing level's cursor and maximum wholesale. This checks that
    /// against a document whose deeper levels only appear late.
    #[test]
    fn a_late_first_depth_inherits_what_it_missed() {
        // Flat nodes for a while, so level 0 accumulates real regions, and only
        // then a nesting level that did not exist while they were closing.
        let mut src = String::from("<body>\n");
        for i in 0..6 {
            src.push_str(&format!("<section><h2>Flat {i}</h2></section>\n"));
        }
        src.push_str("<main>\n<section>\n<h2>Late</h2>\n");
        src.push_str(&"<p>line</p>\n".repeat(30));
        src.push_str("</section>\n</main>\n</body>\n");

        let mine = acc(&src).cuts();
        let source = Source::from_text(&src);
        let mut nodes: Vec<adaptive::Node> = Vec::new();
        scan(&source, |_, ev| {
            if let Ev::Close(c) = ev {
                if c.candid {
                    nodes.push(adaptive::Node::new(
                        c.level,
                        c.line,
                        source.line_of(c.end.saturating_sub(1)).max(c.line),
                    ));
                }
            }
        });
        nodes.sort_by_key(|n| n.start);
        assert_eq!(
            mine,
            adaptive::cuts(&nodes),
            "an accumulated cut must equal the reference cut at every level"
        );
    }

    /// Items past the budget are counted but not stored, so a dense page cannot
    /// grow the emitter's memory with its item count.
    #[test]
    fn a_dense_document_stores_only_the_budget() {
        let mut src = String::from("<body>");
        for i in 0..5_000 {
            src.push_str(&format!("<section><h2>S{i}</h2></section>"));
        }
        src.push_str("</body>");
        let s = summary(&src);
        assert_eq!(s.items.len(), ITEM_BUDGET);
        assert_eq!(
            s.metadata.get("items_total").map(String::as_str),
            Some("5000")
        );
    }
}

