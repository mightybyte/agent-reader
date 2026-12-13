//! Rust source summarizer.
//!
//! ## What it reports
//!
//! Items of a module, recursing into the three constructs that *contain* items a
//! reader navigates by name: `impl` bodies, `trait` bodies and inline `mod`
//! blocks. One item each, labelled with a bare name:
//!
//! | construct | kind | label |
//! | --- | --- | --- |
//! | `use a::b::{c, d};` | `import` | the paths, one merged item per run |
//! | `mod foo;` / `mod foo { … }` | `mod` | `foo` |
//! | `struct Foo<T> { … }` | `struct` | `Foo` |
//! | `enum Foo { … }` | `enum` | `Foo` |
//! | `trait Foo { … }` | `trait` | `Foo` |
//! | `impl Foo { … }` | `impl` | `Foo` |
//! | `impl Bar for Foo { … }` | `impl` | `Bar for Foo` |
//! | `fn foo(…) { … }` | `function` | `foo` |
//! | `type Foo = …;` | `type` | `Foo` |
//! | `const FOO: T = …;` | `const` | `FOO` |
//! | `static FOO: T = …;` | `static` | `FOO` |
//! | `macro_rules! foo { … }` | `macro` | `foo` |
//!
//! Attributes and doc comments are folded into the item that follows them, and
//! `fn`s nest one level inside their `impl` rather than collapsing into one flat
//! region.
//!
//! ## Why the nesting is the whole point
//!
//! Roadmap §3 measured Rust at **32.5%** section-start agreement against 69–80%
//! for C/C++/Go/Java/TypeScript — the worst under-segmentation of any language
//! measured. Every point of that gap is the `impl`-body collapse: two thirds of
//! Rust's column-0 block openers sit *inside* a region rather than at its start,
//! because blank-line segmentation sees one section starting at `impl Foo {` and
//! then nothing until the block ends. A reader of that summary gets `impl
//! Session` and cannot see that `open` and `close` are in there. This
//! summarizer reports them as separate items, in the impl's span, at
//! `depth: 1` — which is what makes `-x open` and `-k function` work on an
//! impl-heavy file at all.
//!
//! ## Why a scanner and not a parser
//!
//! The same reason as the Haskell and TypeScript summarizers. `syn` needs a
//! crate's worth of `cfg` context and refuses a file mid-edit, which is exactly
//! when a summary is most useful. "No parser" is not "no structure" though: the
//! top level of a Rust module *is* a flat sequence of items, each ending at a
//! `;` or at a balanced `{…}`, and that is enough to segment a file exactly.
//! Comments, strings, raw strings and char literals are blanked first
//! ([`Mask::rust`]), so a `}` inside a doc example cannot close an impl.
//!
//! ## The three places it can be wrong, and what stops each
//!
//! * **Angle brackets are not brackets.** `impl<T: Fn() -> bool> Trait for Foo`
//!   has a `>` that closes nothing and a `where` clause before the body. Item
//!   ends are found by counting only `(`, `[` and `{`, so the `>` of
//!   `-> Option<Vec<u8>>` never moves a depth and the body's `{` is always the
//!   first `{` outside a real bracket group.
//! * **An item this summarizer does not report.** `extern "C" { … }`,
//!   `union U { … }` and macro invocations (`thread_local! { … }`) have bodies
//!   that must be *skipped*, not scanned as module structure — otherwise every
//!   `fn` in an FFI block becomes a top-level item. See [`skip_item`].
//! * **A span that stops early.** A trailing `// comment` after `}` belongs to
//!   the item it annotates, so a span runs to the end of its line — but only
//!   when nothing but whitespace or a comment follows on that line. Extending
//!   over real code would make neighbouring items partially overlap.

use crate::item::{Item, ItemKind};
use crate::scan::{collapse, truncate, Mask};
use crate::source::{Source, Span};
use crate::summarize::{Summarize, SummaryOptions};
use crate::Summary;

pub struct Rust;

/// Longest label before truncation, matching the other summarizers.
const LABEL_LIMIT: usize = 120;

/// A declaration before its span is finalised.
struct Decl {
    kind: ItemKind,
    label: String,
    span: Span,
    depth: u16,
    extras: Vec<(&'static str, String)>,
}

impl Summarize for Rust {
    fn name(&self) -> &'static str {
        "rust"
    }

    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary {
        let mask = Mask::rust(source.text());
        let mut decls = collect_region(&mask, 0, source.text().len(), 0);
        decls.sort_by_key(|d| (d.span.start, d.span.end));
        let decls = merge_uses(decls);

        let mut uses = 0usize;
        let mut items: Vec<Item> = Vec::new();
        for decl in decls {
            // `--no-noise` drops the `use` block: imports are setup, not
            // structure, and this is the same contract the Haskell and
            // TypeScript summarizers keep.
            if decl.kind == ItemKind::Import {
                uses += 1;
                if !opts.include_noise {
                    continue;
                }
            }
            if !opts.wants_kind(decl.kind) {
                continue;
            }
            let mut item = Item::new(decl.kind, decl.label, decl.span)
                .with_depth(decl.depth)
                .with_extra("bytes", decl.span.len().to_string());
            for (k, v) in decl.extras {
                item = item.with_extra(k, v);
            }
            // Spans address raw file bytes, but the mask is built from the
            // *decoded* text, which is longer than the file whenever the file is
            // not valid UTF-8: each bad byte becomes a three-byte U+FFFD and
            // every offset after it drifts. A real `.rs` file is UTF-8 by
            // definition, so this only ever fires on corrupt input.
            let len = source.byte_len();
            item.span = Span::new(item.span.start.min(len), item.span.end.min(len));
            item.anchor(source);
            // A span must cover the whole of every line it reports, or
            // `last_line` names a line the span stops short of. On well-formed
            // code a declaration's terminator is already at a line end, so this
            // is a no-op; on a truncated or corrupt file the inferred terminator
            // can land mid-line, and the honest span then runs to that line's
            // end.
            let line_end = source.line_end(item.last_line).min(len);
            if item.span.end < line_end {
                item.span.end = line_end;
            }
            items.push(item);
        }
        // Last, because these are invariants of last resort: they compare the
        // spans that will actually be reported, so they must follow
        // [`Item::anchor`] and the widening above.
        let mut items = drop_partial_overlaps(items, source);
        close_whitespace_gaps(&mut items, source);

        let mut summary = Summary::new(source, self.name(), items)
            .with_metadata("language", "rust")
            .with_metadata("use_groups", uses.to_string());
        if summary.items.is_empty() {
            summary = summary.with_metadata("empty", "true");
        }
        summary
    }
}

/// Extend each item over a whitespace-only gap between it and the item after it.
///
/// [`Item::anchor`] deliberately stops at the start of the next line, so that a
/// nested item's indentation is not absorbed into its parent — two adjacent
/// indented items that both begin at a line start touch, and their indentation
/// belongs to the item that owns the line. Dropping an item breaks that
/// reasoning: the gap that remains is the *dropped* item's leading indentation,
/// which now sits between two survivors and belongs to neither.
///
/// The extension fires only when every byte in the gap is whitespace. That is
/// what makes it safe: absorbing real content would make two items claim the
/// same bytes, whereas absorbing separator whitespace is what
/// [`crate::Source::extend_span_over_trailing_whitespace`] already does for the
/// well-formed case.
fn close_whitespace_gaps(items: &mut [Item], source: &Source) {
    let raw = source.raw_bytes();
    let white = |a: usize, b: usize| -> bool {
        b <= raw.len() && a <= b && raw[a..b].iter().all(|x| x.is_ascii_whitespace())
    };

    // Gaps between two items, judged on span order rather than list order: a
    // parent is listed before its children, so the item after a container in the
    // list is its first child, not its next sibling. Pairing `i` with the item
    // whose span starts closest after `i`'s end is what finds the real gap.
    let starts: Vec<usize> = items.iter().map(|i| i.span.start).collect();
    for item in items.iter_mut() {
        let end = item.span.end;
        let next_start = starts
            .iter()
            .copied()
            .filter(|&s| s >= end)
            .min();
        if let Some(next) = next_start {
            if next > end && white(end, next) {
                item.span.end = next;
            }
        }
    }

    // Parent gaps: an item's span runs past the end of its last child, and the
    // bytes between are whitespace. Closing it keeps a container's span ending
    // where its content does, which is what the sibling rule already achieves
    // for flat regions.
    for i in 0..items.len() {
        let (start, end) = (items[i].span.start, items[i].span.end);
        let mut inner_end = start;
        for other in &items[..i] {
            if start <= other.span.start && other.span.end <= end {
                inner_end = inner_end.max(other.span.end);
            }
        }
        if inner_end > start && inner_end < end && white(inner_end, end) {
            items[i].span.end = inner_end;
        }
    }
}

/// Drop every item whose span *partially* overlaps one already kept.
///
/// Items may nest or be disjoint; a partial overlap is the one arrangement
/// [`crate::Item`] forbids, because it makes the tree unrenderable — a reader
/// cannot be told which item a shared byte belongs to. Well-formed Rust never
/// produces one, and every one this exists for has the same cause: a malformed
/// declaration whose inferred terminator runs past a later item's start, so that
/// later item both begins inside the earlier one and ends outside it.
///
/// A file mid-edit is precisely the input this summarizer exists for, so rather
/// than trust the structure the walk keeps the contract: the later item is
/// dropped, and its bytes stay with the item whose span already covers them.
/// That is a partial summary, which the [`Summarize`] contract says beats an
/// error.
///
/// `items` must be sorted by span start, which is the order the walk emits.
fn drop_partial_overlaps(items: Vec<Item>, source: &Source) -> Vec<Item> {
    let len = source.byte_len();
    let mut out: Vec<Item> = Vec::with_capacity(items.len());
    for cand in items {
        let conflicts = out.iter().any(|kept| {
            let overlaps = cand.span.start < kept.span.end && kept.span.start < cand.span.end;
            if !overlaps {
                return false;
            }
            // Nesting is fine; only a straddle is not.
            let cand_inside = kept.span.start <= cand.span.start && cand.span.end <= kept.span.end;
            let kept_inside = cand.span.start <= kept.span.start && kept.span.end <= cand.span.end;
            !cand_inside && !kept_inside
        });
        if conflicts {
            // The dropped item's own bytes are already inside the span that
            // covered it, but the whitespace *before* it is not: that is the
            // dropped item's leading indentation, which [`Item::anchor`] refuses
            // to absorb because absorbing indentation is how it avoids running
            // into the next item. With the item gone, the indentation sits
            // between two items and belongs to neither, which is the gap this
            // closes.
            if let Some(last) = out.last_mut() {
                if cand.span.start > last.span.end {
                    last.span.end = cand.span.start.min(len);
                }
            }
            continue;
        }
        out.push(cand);
    }
    out
}

// ---- the region walk ----

/// Walk `[start, end)` as a sequence of items and report the declarations among
/// them.
///
/// The module top level and an `impl`/`trait`/`mod` body are the same thing
/// structurally — a flat list of items — so both come through here, a body
/// starting one depth in. A `struct` or `enum` body is *not* descended into: its
/// fields are a field list, not items, and reporting them would cost one item
/// per field on exactly the files where the summary is already longest.
fn collect_region(mask: &Mask, start: usize, end: usize, depth: u16) -> Vec<Decl> {
    let mb = mask.masked().as_bytes();
    let mut out: Vec<Decl> = Vec::new();
    let mut i = start;

    while i < end {
        let p = skip_trivia(mb, i, end);
        if p >= end {
            break;
        }
        // A stray `;` or a `}` left over from a body already consumed.
        if matches!(mb[p], b';' | b'}') {
            i = p + 1;
            continue;
        }

        let head = match item_head(mb, p, end) {
            Scan::Decl(head) => head,
            Scan::Skip(resume) => {
                i = resume.max(p + 1);
                continue;
            }
        };

        // The span starts at the first byte of the item's first line: the
        // attribute or doc-comment line when there is one, the keyword's own
        // line otherwise. See [`leading_trivia_start`].
        let span_start = leading_trivia_start(mb, mask, &head, p);
        let span_end = absorb_trailing(mb, head.end, end);
        let span = Span::new(span_start, span_end.max(span_start));

        // Descend only into the constructs that hold items a reader looks up by
        // name. Everything else — a `fn` body, a struct's field list — stays
        // opaque, which is what keeps a 400-line function one item rather than
        // two hundred.
        if matches!(head.kind, ItemKind::Impl | ItemKind::Trait | ItemKind::Mod) {
            if let Some(open) = head.body {
                if let Some(close) = bracket_end(mb, open, end) {
                    out.extend(collect_region(mask, open + 1, close, depth + 1));
                }
            }
        }

        out.push(Decl {
            kind: head.kind,
            label: head.label,
            span,
            depth,
            extras: head.extras,
        });
        i = head.end.max(p + 1);
    }
    out
}

/// Where an item's span starts, following its attributes and doc comments back.
///
/// An attribute is real code so its offset was recorded while parsing. A doc
/// comment is blanked by the mask, so the masker records every comment span and
/// this walks that list backwards. A comment is folded into the item below it
/// only when all three of these hold, which is what keeps the rule from eating
/// neighbouring items:
///
/// * it owns its line — nothing but spaces before it;
/// * at most one line break separates it from the item, so a licence header
///   above a blank line is not part of the next declaration;
/// * it is an *outer* comment. `//!` and `/*!` document the enclosing module or
///   block, not the item that follows, so they are left alone.
fn leading_trivia_start(mb: &[u8], mask: &Mask, head: &Head, keyword: usize) -> usize {
    let mut start = line_start(mb, head.first_attr.unwrap_or(keyword));
    loop {
        let Some(c) = mask
            .comments()
            .iter()
            .rev()
            .find(|c| c.span.end <= start && c.span.start < start)
        else {
            break;
        };
        if c.inner {
            break;
        }
        let between = &mb[c.span.end..start];
        if !between.iter().all(|b| b.is_ascii_whitespace())
            || between.iter().filter(|b| **b == b'\n').count() > 1
        {
            break;
        }
        // The comment must own its line. `line_start` cannot answer that on its
        // own: it returns its input unchanged when something other than
        // indentation precedes it, which is exactly the trailing-comment case.
        let candidate = line_start(mb, c.span.start);
        if candidate != 0 && mb[candidate - 1] != b'\n' {
            break;
        }
        if !mb[candidate..c.span.start]
            .iter()
            .all(|b| matches!(b, b' ' | b'\t'))
        {
            break;
        }
        start = candidate;
    }
    start
}

/// The head of one item, before its span is finalised.
struct Head {
    kind: ItemKind,
    label: String,
    /// Offset of the `{` that opens the item's body, when it has one.
    body: Option<usize>,
    /// Offset just past the item's last structural byte: the `}` of its body, or
    /// its `;`.
    end: usize,
    /// Offset of the first outer attribute, when the item has any.
    first_attr: Option<usize>,
    extras: Vec<(&'static str, String)>,
}

/// What [`item_head`] found at a position.
enum Scan {
    /// A declaration this summarizer reports.
    Decl(Head),
    /// An item it does not report. Resume the walk here, past its body.
    Skip(usize),
}

/// Skip whitespace and any `#![…]` inner attribute, up to the next token.
///
/// Inner attributes are file- or block-level — `#![allow(dead_code)]` at the top
/// of a module — so they belong to no item and are passed over rather than
/// folded into the first one's span.
fn skip_trivia(mb: &[u8], mut i: usize, end: usize) -> usize {
    loop {
        while i < end && mb[i].is_ascii_whitespace() {
            i += 1;
        }
        if i + 2 < end && mb[i] == b'#' && mb[i + 1] == b'!' && mb[i + 2] == b'[' {
            match bracket_end(mb, i + 2, end) {
                Some(close) => {
                    i = close + 1;
                    continue;
                }
                None => return end,
            }
        }
        return i;
    }
}

/// Parse the item whose attributes and modifiers start at `p`.
fn item_head(mb: &[u8], p: usize, end: usize) -> Scan {
    let mut q = p;
    let mut first_attr: Option<usize> = None;

    // Outer attributes: `#[derive(Debug)]`, `#[serde(rename = "x")]`. Skipped as
    // whole bracket groups, so a `{` inside an attribute's arguments can never
    // be read as a body.
    loop {
        let w = skip_spaces(mb, q, end);
        if w + 1 < end && mb[w] == b'#' && mb[w + 1] == b'[' {
            first_attr.get_or_insert(w);
            match bracket_end(mb, w + 1, end) {
                Some(close) => q = close + 1,
                None => return Scan::Skip(end),
            }
            continue;
        }
        q = w;
        break;
    }

    // Modifiers, in any order. Each is consumed only as a whole word, so
    // `publisher` is not `pub` and `constant` is not `const`.
    loop {
        let word = word_at(mb, q, end);
        let after = q + word.len();
        match word {
            // `pub(crate)`, `pub(super)`, `pub(in path)`.
            b"pub" => {
                let w = skip_spaces(mb, after, end);
                q = if mb.get(w) == Some(&b'(') {
                    match bracket_end(mb, w, end) {
                        Some(close) => close + 1,
                        None => return Scan::Skip(end),
                    }
                } else {
                    after
                };
            }
            // `unsafe impl`, `async fn`, `default fn`, `auto trait`,
            // `extern "C" fn`. The ABI string is blanked, so skipping
            // whitespace walks over it.
            //
            // `extern` is only consumed when a `fn` follows it. `extern "C"
            // { … }` is an FFI *block*, not a modifier on the item below it, and
            // eating the keyword unconditionally leaves its `{` to be read as
            // the next token — which makes every `fn` inside the block a
            // top-level item. See [`extern_fn`].
            b"unsafe" | b"async" | b"default" | b"auto" => q = after,
            b"extern" if extern_fn(mb, after, end) => q = after,
            // `const fn` is a function. Any other `const` is the declaration this
            // item is about, so it must not be consumed here.
            b"const" => match word_at(mb, skip_spaces(mb, after, end), end) {
                b"fn" | b"unsafe" | b"async" | b"extern" => q = after,
                _ => break,
            },
            _ => break,
        }
        q = skip_spaces(mb, q, end);
    }

    let kw = word_at(mb, q, end);
    if kw.is_empty() {
        return Scan::Skip(skip_item(mb, q, end));
    }
    let after_kw = q + kw.len();
    let head = match kw {
        b"use" => {
            let semi = find_semi(mb, after_kw, end);
            let path = collapse(&String::from_utf8_lossy(&mb[after_kw..semi]));
            Some(Head {
                kind: ItemKind::Import,
                label: truncate(&path, LABEL_LIMIT),
                body: None,
                end: (semi + 1).min(end),
                first_attr,
                extras: vec![("path", path)],
            })
        }
        b"mod" => named_item(mb, after_kw, end, ItemKind::Mod, Shape::BlockOrSemi, first_attr),
        b"struct" => named_item(mb, after_kw, end, ItemKind::Struct, Shape::BlockOrSemi, first_attr),
        b"enum" => named_item(mb, after_kw, end, ItemKind::Enum, Shape::BlockOrSemi, first_attr),
        b"trait" => named_item(mb, after_kw, end, ItemKind::Trait, Shape::BlockOrSemi, first_attr),
        b"fn" => named_item(mb, after_kw, end, ItemKind::Function, Shape::BlockOrSemi, first_attr),
        b"type" => named_item(mb, after_kw, end, ItemKind::TypeDecl, Shape::Semi, first_attr),
        b"const" => named_item(mb, after_kw, end, ItemKind::Variable, Shape::Semi, first_attr),
        b"static" => {
            // `static mut FOO: T = …;` — mutability is a word, not a name.
            let w = skip_spaces(mb, after_kw, end);
            let name_at = if word_at(mb, w, end) == b"mut" {
                skip_spaces(mb, w + 3, end)
            } else {
                w
            };
            named_item(mb, name_at, end, ItemKind::Static, Shape::Semi, first_attr)
        }
        b"macro_rules" => {
            // `macro_rules!` — the `!` is not part of the identifier. A bare
            // `macro` (declarative macro 2.0) is not reported.
            let w = skip_spaces(mb, after_kw, end);
            if mb.get(w) != Some(&b'!') {
                return Scan::Skip(skip_item(mb, q, end));
            }
            named_item(mb, w + 1, end, ItemKind::MacroRules, Shape::BlockOrSemi, first_attr)
        }
        b"impl" => Some(impl_item(mb, after_kw, end, first_attr)),
        _ => None,
    };
    match head {
        Some(head) => Scan::Decl(head),
        None => Scan::Skip(skip_item(mb, q, end)),
    }
}

/// Does an `extern` keyword introduce a function rather than an FFI block?
///
/// Distinguishing the two is the difference between summarising a module and
/// summarising the inside of a C header: `extern "C" { fn f(); }` holds items
/// that are not module structure, while `extern "C" fn f() {}` is one item.
/// The ABI string is blanked by the mask, so the test looks past it for `fn`.
fn extern_fn(mb: &[u8], after: usize, end: usize) -> bool {
    // The ABI name is a string literal, which the mask turned into spaces, so
    // skipping whitespace lands on the next real word: `fn` (or `unsafe fn`) in
    // the function form, and `{` in the block form.
    let p = skip_spaces(mb, after, end);
    matches!(word_at(mb, p, end), b"fn" | b"unsafe")
}

/// How an item's text ends.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// A body, or a semicolon for the body-less form: `struct Foo;`,
    /// `fn f();` in a trait, `mod x;`.
    BlockOrSemi,
    /// Always a semicolon: `type Foo = Bar;`, `const X: u8 = { 1 };`. A `{…}`
    /// in the value is a block *expression*, not a body.
    Semi,
}

/// Finish an item whose text is a name followed by the rest of its declaration.
fn named_item(
    mb: &[u8],
    name_at: usize,
    end: usize,
    kind: ItemKind,
    shape: Shape,
    first_attr: Option<usize>,
) -> Option<Head> {
    let (name, after) = take_ident(mb, name_at, end);
    let term = match shape {
        Shape::BlockOrSemi => terminator(mb, after, end),
        Shape::Semi => Term::Semi(find_semi(mb, after, end)),
    };
    let label = if name.is_empty() {
        format!("<{}>", kind.as_str())
    } else {
        name
    };
    Some(Head {
        kind,
        label,
        body: match term {
            Term::Body(open, _) => Some(open),
            Term::Semi(_) => None,
        },
        end: term.end_offset(end),
        first_attr,
        extras: Vec::new(),
    })
}

/// Finish an `impl` item, whose label names the trait and/or the type.
fn impl_item(mb: &[u8], p: usize, end: usize, first_attr: Option<usize>) -> Head {
    let term = terminator(mb, p, end);
    Head {
        kind: ItemKind::Impl,
        label: impl_label(mb, p, term, end),
        body: match term {
            Term::Body(open, _) => Some(open),
            Term::Semi(_) => None,
        },
        end: term.end_offset(end),
        first_attr,
        extras: Vec::new(),
    }
}

/// The label for an `impl`: `Foo` when inherent, `Bar for Foo` when a trait
/// implementation.
///
/// The issue asks for "the trait/type in the label", and both halves matter: on
/// a file with four `impl Display for X` blocks, `Display` alone would be four
/// indistinguishable items, and `X` alone would not say *what* is implemented.
///
/// Generics are kept but their bounds are dropped at the top level, so
/// `impl<'a, T: Display> From<&'a str> for Foo<T>` labels as
/// `From<&'a str> for Foo<T>` rather than as an unreadable parameter list.
fn impl_label(mb: &[u8], p: usize, term: Term, end: usize) -> String {
    let stop = match term {
        Term::Body(open, _) => open,
        Term::Semi(semi) => semi,
    };
    let stop = stop.min(end).max(p);
    let mut j = skip_spaces(mb, p, end).min(stop);
    // A leading generic parameter list is part of the impl header, not of the
    // type: `impl<T> Foo<T>` labels as `Foo<T>`.
    if mb.get(j) == Some(&b'<') {
        j = skip_angles(mb, j, stop);
        j = skip_spaces(mb, j, stop);
    }
    // The trait part ends at a top-level `for`, or at the `where` clause when the
    // impl is inherent.
    let for_at = find_word(mb, j, stop, b"for");
    let where_at = find_word(mb, j, stop, b"where");
    let head_end = for_at.map(|w| w.start).or(where_at.map(|w| w.start)).unwrap_or(stop);
    let head = collapse(&String::from_utf8_lossy(&mb[j..head_end.min(stop)]));
    match for_at {
        Some(f) => {
            // The type part: from after `for` to a top-level `where`.
            let ty_start = f.end;
            let ty_end = where_at
                .filter(|w| w.start > f.start)
                .map(|w| w.start)
                .unwrap_or(stop);
            let ty = collapse(&String::from_utf8_lossy(&mb[ty_start..ty_end.min(stop)]));
            let label = if ty.is_empty() {
                head
            } else {
                format!("{head} for {ty}")
            };
            truncate(&label, LABEL_LIMIT)
        }
        None => {
            if head.is_empty() {
                "<impl>".to_owned()
            } else {
                truncate(&head, LABEL_LIMIT)
            }
        }
    }
}

/// The span of a whole word within `[start, end)`.
#[derive(Clone, Copy)]
struct WordSpan {
    start: usize,
    /// Offset just past the word.
    end: usize,
}

/// Find the first whole-word occurrence of `word` in `[start, end)`, ignoring
/// anything inside a bracket or angle group.
fn find_word(mb: &[u8], start: usize, end: usize, word: &[u8]) -> Option<WordSpan> {
    let mut i = start;
    let mut angles = 0i32;
    while i < end {
        match mb[i] {
            b'(' | b'[' | b'{' => {
                i = bracket_end(mb, i, end).map(|c| c + 1).unwrap_or(end);
                continue;
            }
            b'<' => angles += 1,
            // `->` is an arrow, not a closing angle.
            b'-' if mb.get(i + 1) == Some(&b'>') => {
                i += 2;
                continue;
            }
            b'>' => angles = (angles - 1).max(0),
            _ => {}
        }
        if angles == 0
            && i + word.len() <= end
            && &mb[i..i + word.len()] == word
            && (i == 0 || !is_ident_byte(mb[i - 1]))
            && !mb.get(i + word.len()).is_some_and(|b| is_ident_byte(*b))
        {
            return Some(WordSpan {
                start: i,
                end: i + word.len(),
            });
        }
        i += 1;
    }
    None
}

/// How an item's text terminates.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Term {
    /// A balanced `{…}` body: the offset of the `{`, and of the matching `}`.
    Body(usize, usize),
    /// A `;`.
    Semi(usize),
}

impl Term {
    /// Offset just past the terminator. An unterminated item ends at end of file,
    /// which is the only honest answer for a file mid-edit.
    ///
    /// The `min(end)` is load-bearing rather than defensive: when the terminator
    /// search runs out of text it reports `end` itself as the position, and
    /// adding one to that would put the span one byte past the file.
    fn end_offset(self, end: usize) -> usize {
        match self {
            Term::Body(_, close) => (close + 1).min(end),
            Term::Semi(semi) => (semi + 1).min(end),
        }
    }
}

/// Find the item's terminator from `p`: the first top-level `{…}` body, or the
/// first top-level `;`.
///
/// Parenthesised, bracketed and braced groups are skipped whole, so the `{` of a
/// struct-variant body or of a `where` clause's `Fn()` never counts as the
/// item's own.
fn terminator(mb: &[u8], p: usize, end: usize) -> Term {
    let mut i = p;
    let mut angles = 0i32;
    while i < end {
        match mb[i] {
            b'(' | b'[' => match bracket_end(mb, i, end) {
                Some(close) => {
                    i = close + 1;
                    continue;
                }
                None => return Term::Semi(end),
            },
            // A brace group inside a generic argument list is not the item's
            // body: `impl Cast<T, T::Type> for Projection<Client, F, { ID }>`
            // opens one in the header. Counting angles is what makes the body's
            // `{` the first one *outside* them.
            b'{' if angles > 0 => match bracket_end(mb, i, end) {
                Some(close) => {
                    i = close + 1;
                    continue;
                }
                None => return Term::Semi(end),
            },
            b'{' => {
                return match bracket_end(mb, i, end) {
                    Some(close) => Term::Body(i, close),
                    None => Term::Body(i, end.saturating_sub(1)),
                }
            }
            b'<' if opens_generics(mb, i, p) => {
                angles += 1;
                i += 1;
            }
            // `->` is an arrow, not a closing angle.
            b'-' if mb.get(i + 1) == Some(&b'>') => i += 2,
            b'>' => {
                angles = (angles - 1).max(0);
                i += 1;
            }
            b';' => return Term::Semi(i),
            _ => i += 1,
        }
    }
    Term::Semi(end)
}

/// May the `<` at `i` open a generic argument list rather than compare?
///
/// Within an item's header there is no expression, so a `<` right after a name,
/// a closing `>`, or a `::` turbofish is a parameter list. `x < y` cannot occur
/// there — but the check is still written as an allow-list, because the
/// expensive mistake is treating a comparison's `<` as an opener and running to
/// end of file looking for its `>`.
fn opens_generics(mb: &[u8], i: usize, floor: usize) -> bool {
    let mut j = i;
    while j > floor && matches!(mb[j - 1], b' ' | b'\t' | b'\n' | b'\r') {
        j -= 1;
    }
    match j.checked_sub(1).map(|k| mb[k]) {
        Some(c) => is_ident_byte(c) || c == b'>' || c == b':',
        None => false,
    }
}

/// Offset of the first top-level `;` from `p`, skipping every bracket group.
fn find_semi(mb: &[u8], p: usize, end: usize) -> usize {
    let mut i = p;
    while i < end {
        match mb[i] {
            b'(' | b'[' | b'{' => match bracket_end(mb, i, end) {
                Some(close) => {
                    i = close + 1;
                    continue;
                }
                None => return end,
            },
            b';' => return i,
            _ => i += 1,
        }
    }
    end
}

/// Offset of the bracket closing the one at `open`, counting all three bracket
/// kinds together.
///
/// Mixing the kinds is deliberate: `#[derive(Debug)]` opens with `[` and closes
/// with `]`, `pub(crate)` opens and closes with parens, and a `{` inside an
/// attribute's arguments must not be read as the end of the group it sits in.
fn bracket_end(mb: &[u8], open: usize, end: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut i = open;
    while i < end {
        match mb[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Skip an item this summarizer does not report, returning where to resume.
///
/// The three shapes that reach here all matter:
///
/// * `extern "C" { … }`, `union U { … }`, `trait Alias = A + B;` — a body or a
///   semicolon ends the item.
/// * A macro invocation holds a whole module's worth of items as *tokens*:
///   `thread_local! { static X: u8 = 0; }` and `lazy_static! { … }` are the
///   common ones. Skipping past the delimited group is what stops those
///   `static`s becoming module-level items.
/// * A macro invocation with parens or brackets instead of braces — `foo!(…)`,
///   `bar![…]` — ends at the `;` after its group.
///
/// A group at `p` itself is the invocation's argument list, so it is skipped
/// before any terminator search begins.
fn skip_item(mb: &[u8], p: usize, end: usize) -> usize {
    let mut i = p;
    // `foo!(…)`: the group directly after the `!`.
    if mb.get(i) == Some(&b'!') {
        i = skip_spaces(mb, i + 1, end);
    }
    // Step over an identifier run (`foo`, `some::path`) up to the group.
    while i < end && is_ident_byte(mb[i]) {
        i += 1;
    }
    if matches!(mb.get(i), Some(b'!')) {
        i = skip_spaces(mb, i + 1, end);
        match mb.get(i) {
            Some(&b'{') | Some(&b'(') | Some(&b'[') => {
                return match bracket_end(mb, i, end) {
                    Some(close) => {
                        // A brace-delimited macro invocation has no `;`; a paren
                        // or bracket one does, and eating it costs nothing.
                        if mb.get(close + 1) == Some(&b';') {
                            close + 2
                        } else {
                            close + 1
                        }
                    }
                    None => end,
                };
            }
            _ => {}
        }
    }
    // Otherwise: the item's own body or its `;`.
    terminator(mb, p, end).end_offset(end)
}

// ---- span edges ----

/// Back up to the start of `i`'s line when nothing but spaces or tabs precede
/// it.
///
/// An item's span begins at the first byte of its line, indentation included.
/// The alternative leaves the indentation of a nested item belonging to neither
/// it nor its parent, because [`crate::Item::anchor`] deliberately stops its
/// forward extension at a line start. Nothing is backed over but spaces and tabs,
/// so a span never starts on a previous line.
fn line_start(mb: &[u8], i: usize) -> usize {
    let mut j = i;
    while j > 0 && matches!(mb[j - 1], b' ' | b'\t') {
        j -= 1;
    }
    if j == 0 || mb[j - 1] == b'\n' {
        j
    } else {
        i
    }
}

/// Extend an item's span over the rest of its last line when that line holds
/// nothing but a comment after the item.
///
/// A trailing `// TODO` after `}` is *about* that item, and leaving it outside
/// every span puts a non-whitespace gap between two items. The mask blanked the
/// comment, so "only whitespace follows" is exactly the test. When real code
/// follows, the span stops at the item's own last byte: extending would make two
/// items partially overlap.
fn absorb_trailing(mb: &[u8], from: usize, end: usize) -> usize {
    let mut j = from;
    while j < end && matches!(mb[j], b' ' | b'\t' | b'\r') {
        j += 1;
    }
    if j >= end {
        return end;
    }
    if mb[j] == b'\n' {
        return j;
    }
    from
}

fn skip_spaces(mb: &[u8], mut p: usize, end: usize) -> usize {
    while p < end && mb[p].is_ascii_whitespace() {
        p += 1;
    }
    p
}

/// Read the whole word at `p`, if an identifier starts there.
fn word_at(mb: &[u8], p: usize, end: usize) -> &[u8] {
    if p >= end || !is_ident_start(mb[p]) {
        return b"";
    }
    let mut j = p;
    while j < end && is_ident_byte(mb[j]) {
        j += 1;
    }
    &mb[p..j]
}

/// Take an identifier at `p`, returning it and the offset after it.
fn take_ident(mb: &[u8], p: usize, end: usize) -> (String, usize) {
    let p = skip_spaces(mb, p, end);
    let mut j = p;
    while j < end && is_ident_byte(mb[j]) {
        j += 1;
    }
    (String::from_utf8_lossy(&mb[p..j]).into_owned(), j)
}

/// Offset just past the angle group opening at `open`, ignoring `->`.
///
/// Angle brackets need their own scan because they are not brackets: `>` is also
/// greater-than, and `->` closes nothing. Inside a generic parameter list the
/// grammar is unambiguous enough to count, provided `->` is stepped over.
fn skip_angles(mb: &[u8], open: usize, end: usize) -> usize {
    let mut depth = 0i32;
    let mut i = open;
    while i < end {
        match mb[i] {
            b'<' => depth += 1,
            b'-' if mb.get(i + 1) == Some(&b'>') => {
                i += 2;
                continue;
            }
            b'>' => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            // A `;` or `{` before the list closes means this was a comparison,
            // not a parameter list. Give up rather than run away.
            b';' | b'{' | b'}' => return i,
            _ => {}
        }
        i += 1;
    }
    end
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b >= 0x80
}

// ---- use merging ----

/// Collapse adjacent `use` declarations into one item each, as the Haskell and
/// TypeScript summarizers do for their import sections.
///
/// The argument is the same one: imports are setup, not structure, and one item
/// per `use` line spends a reader's attention — and, with `--max-items`, the item
/// budget — on the least interesting part of the file. Only *adjacent* uses at
/// the same depth merge, so an item between two runs keeps them apart and no
/// merged span swallows something that is not a `use`.
fn merge_uses(decls: Vec<Decl>) -> Vec<Decl> {
    let mut out: Vec<Decl> = Vec::with_capacity(decls.len());
    let mut section: Option<Decl> = None;
    let mut paths: Vec<String> = Vec::new();

    fn flush(section: &mut Option<Decl>, paths: &mut Vec<String>, out: &mut Vec<Decl>) {
        let Some(mut decl) = section.take() else {
            return;
        };
        let paths = std::mem::take(paths);
        decl.label = if paths.is_empty() {
            "<use>".to_owned()
        } else {
            truncate(&paths.join(", "), LABEL_LIMIT)
        };
        decl.extras.push(("use_count", paths.len().to_string()));
        out.push(decl);
    }

    for decl in decls {
        let continues =
            decl.kind == ItemKind::Import && section.as_ref().map(|s| s.depth) == Some(decl.depth);
        if !continues {
            flush(&mut section, &mut paths, &mut out);
        }
        if decl.kind != ItemKind::Import {
            out.push(decl);
            continue;
        }
        paths.push(
            decl.extras
                .iter()
                .find(|(k, _)| *k == "path")
                .map(|(_, v)| v.clone())
                .unwrap_or_default(),
        );
        section = Some(match section.take() {
            Some(mut prev) => {
                prev.span = prev.span.merge(decl.span);
                prev
            }
            None => decl,
        });
    }
    flush(&mut section, &mut paths, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summarize(src: &str) -> Summary {
        let source = Source::from_text(src);
        Rust.summarize(&source, &SummaryOptions::default())
    }

    fn labels(src: &str) -> Vec<(String, String)> {
        summarize(src)
            .items
            .into_iter()
            .map(|i| (i.kind.as_str().to_owned(), i.label))
            .collect()
    }

    fn one(src: &str) -> (String, String) {
        let items = labels(src);
        assert_eq!(items.len(), 1, "expected one item, got {items:?}");
        items.into_iter().next().unwrap()
    }

    #[test]
    fn every_item_kind_is_recognised() {
        let src = "\
use std::fmt;
mod inner;
pub struct S<T> { x: T }
enum E { A, B(u8) }
trait Tr { fn required(&self); }
impl Tr for S<u8> { fn required(&self) {} }
impl S<u8> { fn inherent(&self) {} }
fn free() {}
type Alias = u8;
const N: usize = 4;
static S_: &str = \"x\";
macro_rules! mac { () => {} }
";
        let got = labels(src);
        let kinds: Vec<&str> = got.iter().map(|(k, _)| k.as_str()).collect();
        for kind in [
            "import", "mod", "struct", "enum", "trait", "impl", "function", "type", "const",
            "static", "macro",
        ] {
            assert!(kinds.contains(&kind), "{kind} missing from {kinds:?}");
        }
    }

    #[test]
    fn labels_are_bare_names() {
        let src = "pub struct Session<T> { x: T }\nenum Phase { A }\ntrait Sink {}\nfn run() {}\n";
        assert_eq!(
            labels(src),
            vec![
                ("struct".to_owned(), "Session".to_owned()),
                ("enum".to_owned(), "Phase".to_owned()),
                ("trait".to_owned(), "Sink".to_owned()),
                ("function".to_owned(), "run".to_owned()),
            ]
        );
    }

    #[test]
    fn impl_labels_distinguish_trait_from_inherent() {
        assert_eq!(
            impl_label_of("impl Display for Foo { fn fmt(&self) {} }"),
            "Display for Foo"
        );
        assert_eq!(impl_label_of("impl Foo { fn new() {} }"), "Foo");
        assert_eq!(impl_label_of("impl Foo;"), "Foo");
    }

    #[test]
    fn impl_label_drops_leading_generics_and_keeps_bounds_off_the_label() {
        // The `for` and the type survive; the parameter list and `where` clause
        // do not, because they say nothing a reader typed into `-x`.
        assert_eq!(
            impl_label_of("impl<'a, T: Display> From<&'a str> for Wrapper<T> where T: Clone { }"),
            "From<&'a str> for Wrapper<T>"
        );
        assert_eq!(
            impl_label_of("impl<T: Fn() -> bool> Handler<T> where T: Clone { }"),
            "Handler<T>"
        );
    }

    /// The label of the (single) `impl` item in `src`.
    fn impl_label_of(src: &str) -> String {
        summarize(src)
            .items
            .into_iter()
            .find(|i| i.kind == ItemKind::Impl)
            .unwrap_or_else(|| panic!("no impl item in {src:?}"))
            .label
    }

    #[test]
    fn functions_nest_inside_their_impl() {
        // The acceptance criterion: each `fn` is its own item, one level in.
        let src = "\
impl Session {
    fn new() -> Self { Session {} }
    fn open(&self) {}
    fn close(self) {}
}
";
        let summary = summarize(src);
        let impls: Vec<_> = summary
            .items
            .iter()
            .filter(|i| i.kind == ItemKind::Impl)
            .collect();
        assert_eq!(impls.len(), 1);
        let fns: Vec<_> = summary
            .items
            .iter()
            .filter(|i| i.kind == ItemKind::Function)
            .collect();
        assert_eq!(
            fns.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(),
            vec!["new", "open", "close"],
            "one item per fn, not one flat region per impl block"
        );
        for f in fns {
            assert_eq!(f.depth, 1, "{} must nest one level in", f.label);
            assert!(
                impls[0].span.start <= f.span.start && f.span.end <= impls[0].span.end,
                "{} must lie inside its impl",
                f.label
            );
        }
    }

    #[test]
    fn trait_bodies_are_scanned_so_required_methods_are_items() {
        let summary = summarize("trait Sink {\n    fn write(&self, b: &[u8]) -> usize;\n    fn flush(&mut self);\n}\n");
        let fns: Vec<(&str, u16)> = summary
            .items
            .iter()
            .filter(|i| i.kind == ItemKind::Function)
            .map(|i| (i.label.as_str(), i.depth))
            .collect();
        assert_eq!(fns, vec![("write", 1), ("flush", 1)]);
    }

    #[test]
    fn inline_mod_bodies_are_scanned() {
        let summary = summarize("mod outer {\n    mod inner {\n        fn deep() {}\n    }\n}\n");
        let items: Vec<(&str, u16)> = summary
            .items
            .iter()
            .map(|i| (i.label.as_str(), i.depth))
            .collect();
        assert_eq!(items, vec![("outer", 0), ("inner", 1), ("deep", 2)]);
    }

    #[test]
    fn struct_and_enum_bodies_are_not_descended_into() {
        // Fields and variants are not items a reader navigates by name.
        let summary = summarize("struct S {\n    a: u8,\n    b: u8,\n}\nenum E {\n    A,\n    B,\n}\n");
        assert_eq!(
            summary.items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(),
            vec!["S", "E"]
        );
    }

    #[test]
    fn attributes_and_doc_comments_fold_into_the_following_item() {
        let src = "\
use std::fmt;

/// A session.
///
/// Second paragraph.
#[derive(Debug, Clone)]
#[serde(rename = \"session\")]
pub struct Session {
    x: u8,
}
";
        let summary = summarize(src);
        let item = summary.items.iter().find(|i| i.label == "Session").unwrap();
        assert_eq!(
            item.first_line, 3,
            "the doc comment and attributes are part of it"
        );
        assert_eq!(item.last_line, 10);
        assert_eq!(item.kind, ItemKind::Struct);
    }

    #[test]
    fn a_blank_line_breaks_the_doc_comment_fold() {
        // A licence header is not documentation for the next declaration.
        let src = "// Copyright 2026.\n\nfn real() {}\n";
        let summary = summarize(src);
        let item = summary.items.iter().find(|i| i.label == "real").unwrap();
        assert_eq!(item.first_line, 3);
    }

    #[test]
    fn an_inner_doc_comment_is_not_folded_into_the_next_item() {
        // `//!` documents the module, and folding it would make the first item's
        // extraction return the crate header.
        let src = "//! Crate docs.\n\nfn real() {}\n";
        let summary = summarize(src);
        let item = summary.items.iter().find(|i| i.label == "real").unwrap();
        assert_eq!(item.first_line, 3);
    }

    #[test]
    fn a_trailing_comment_is_not_folded_into_the_next_item() {
        let src = "fn a() {} // note about a\nfn b() {}\n";
        let summary = summarize(src);
        let b = summary.items.iter().find(|i| i.label == "b").unwrap();
        assert_eq!(b.first_line, 2);
        let a = summary.items.iter().find(|i| i.label == "a").unwrap();
        assert_eq!(a.last_line, 1, "the trailing comment belongs to `a`");
    }

    #[test]
    fn unknown_items_are_skipped_not_scanned() {
        // An FFI block's `fn`s are not module items, and a macro invocation's
        // body is tokens, not structure.
        let src = "\
extern \"C\" {
    fn ffi_one();
    static FFI: u8;
}
thread_local! {
    static TLS: u8 = 0;
}
fn real() {}
";
        assert_eq!(
            summary_labels(src),
            vec!["real"],
            "nothing inside an unknown item may become a top-level item"
        );
    }

    #[test]
    fn an_unsafe_extern_block_is_skipped_too() {
        // `unsafe` must not be consumed as a plain modifier here: doing so leaves
        // `extern` to be eaten by the next iteration and the block's `{` to be
        // read as the item below, which turns every FFI `fn` into a top-level
        // item. Found on real code (`getrandom/src/backends/wasi_p1.rs`).
        let src = "unsafe extern \"C\" {\n    fn random_get(arg0: i32) -> i32;\n}\nfn real() {}\n";
        assert_eq!(summary_labels(src), vec!["real"]);
    }

    #[test]
    fn an_extern_fn_is_a_function_not_a_block() {
        // The other side of the same test: `extern "C" fn` *is* an item.
        assert_eq!(
            one("pub unsafe extern \"C\" fn real() {}"),
            ("function".to_owned(), "real".to_owned())
        );
    }

    #[test]
    fn macro_invocations_with_parens_are_skipped() {
        let src = "lazy_static! {\n    static A: u8 = 0;\n}\nprintln!(\"{}\", 1);\nfn real() {}\n";
        assert_eq!(summary_labels(src), vec!["real"]);
    }

    #[test]
    fn const_fn_is_a_function_and_const_is_a_constant() {
        assert_eq!(one("pub const fn f() -> u8 { 1 }"), ("function".to_owned(), "f".to_owned()));
        assert_eq!(one("pub const N: u8 = 1;"), ("const".to_owned(), "N".to_owned()));
    }

    #[test]
    fn a_block_valued_const_still_ends_at_its_semicolon() {
        // A `{…}` in a const's value is a block expression, not a body.
        let summary = summarize("const X: u8 = { 1 };\nfn real() {}\n");
        assert_eq!(
            summary.items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(),
            vec!["X", "real"]
        );
        assert_eq!(summary.items[0].last_line, 1);
    }

    #[test]
    fn static_mut_takes_the_name_not_the_keyword() {
        assert_eq!(one("static mut COUNTER: u8 = 0;"), ("static".to_owned(), "COUNTER".to_owned()));
    }

    #[test]
    fn tuple_and_unit_structs_are_items() {
        assert_eq!(
            summary_labels("struct A;\nstruct B(u8);\nstruct C { x: u8 }\n"),
            vec!["A", "B", "C"]
        );
    }

    #[test]
    fn adjacent_uses_merge_into_one_item() {
        let src = "use std::fmt;\nuse std::io;\n\nfn real() {}\n";
        let summary = summarize(src);
        let uses: Vec<_> = summary
            .items
            .iter()
            .filter(|i| i.kind == ItemKind::Import)
            .collect();
        assert_eq!(uses.len(), 1, "two use lines, one item");
        assert!(uses[0].label.contains("std::fmt"), "{}", uses[0].label);
        assert_eq!(
            uses[0].extras.get("use_count").map(String::as_str),
            Some("2")
        );
    }

    #[test]
    fn no_noise_drops_the_use_block() {
        let quiet = SummaryOptions {
            include_noise: false,
            ..Default::default()
        };
        let source = Source::from_text("use std::fmt;\nfn real() {}\n");
        let summary = Rust.summarize(&source, &quiet);
        assert_eq!(
            summary.items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(),
            vec!["real"]
        );
    }

    #[test]
    fn kind_filter_selects_only_functions() {
        let opts = SummaryOptions {
            kinds: vec![ItemKind::Function],
            ..Default::default()
        };
        let source = Source::from_text("struct S;\nimpl S { fn a() {} }\nfn b() {}\ntrait T { fn c(); }\n");
        let summary = Rust.summarize(&source, &opts);
        assert_eq!(
            summary.items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(),
            vec!["a", "b", "c"]
        );
        assert!(summary.items.iter().all(|i| i.kind == ItemKind::Function));
    }

    #[test]
    fn a_truncated_file_keeps_every_span_inside_the_file() {
        // A file mid-edit has declarations with no terminator, and the mask is
        // built from the *decoded* text, which outruns the raw bytes when the
        // file is not valid UTF-8. Both put spans past end of file before the
        // clamp, so the assertion is that every span still addresses real bytes
        // and no two items straddle each other.
        // The bytes are assembled rather than written as a literal because the
        // interesting ones are not valid UTF-8, which a `&str` cannot express.
        let mut bytes = b"impl Foo {\n    fn a() {\n        let s = \"unterminated\n".to_vec();
        bytes.extend_from_slice(&[0xff, 0xfe]);
        bytes.extend_from_slice(b"\nstruct Bad");
        let source = Source::from_path(&{
            let p = std::env::temp_dir().join(format!("agr-rust-trunc-{}", std::process::id()));
            std::fs::write(&p, &bytes).unwrap();
            p
        })
        .unwrap();
        let summary = Rust.summarize(&source, &SummaryOptions::default());
        let len = bytes.len();
        let _ = std::fs::remove_file(source.path().unwrap());
        for item in &summary.items {
            assert!(
                item.span.end <= len,
                "{}: span {:?} out of range for {len} bytes",
                item.label,
                item.span
            );
            assert!(item.span.start <= item.span.end, "{}", item.label);
        }
        for (i, a) in summary.items.iter().enumerate() {
            for b in summary.items.iter().skip(i + 1) {
                let overlaps = a.span.start < b.span.end && b.span.start < a.span.end;
                if !overlaps {
                    continue;
                }
                let nested = (a.span.start <= b.span.start && b.span.end <= a.span.end)
                    || (b.span.start <= a.span.start && a.span.end <= b.span.end);
                assert!(nested, "{} and {} straddle", a.label, b.label);
            }
        }
    }

    #[test]
    fn a_malformed_item_never_straddles_the_next_one() {
        // `type Ok = ()` with no `;` infers a terminator past the declaration
        // below it, which is the partial overlap the summary must never report.
        let src = "impl X {\n    type Ok = ()\n    fn a(&self) {\n        foo()\n    }\n}\n";
        let summary = summarize(src);
        for (i, a) in summary.items.iter().enumerate() {
            for b in summary.items.iter().skip(i + 1) {
                let overlaps = a.span.start < b.span.end && b.span.start < a.span.end;
                if !overlaps {
                    continue;
                }
                let nested = (a.span.start <= b.span.start && b.span.end <= a.span.end)
                    || (b.span.start <= a.span.start && a.span.end <= b.span.end);
                assert!(
                    nested,
                    "{} {:?} and {} {:?} partially overlap",
                    a.label, a.span, b.label, b.span
                );
            }
        }
    }

    /// Labels of the top-level items, for the skip tests.
    fn summary_labels(src: &str) -> Vec<String> {
        summarize(src).items.iter().map(|i| i.label.clone()).collect()
    }
}
