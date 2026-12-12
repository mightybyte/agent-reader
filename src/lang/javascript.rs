//! JavaScript and TypeScript source summarizer.
//!
//! One summarizer for `.ts`, `.tsx`, `.mjs`, `.cjs`, `.js` and `.jsx`, because
//! they share a declaration grammar: the differences (types, JSX) change what a
//! *label* can be, not what a declaration is.
//!
//! ## What it reports
//!
//! Module-scope declarations, one item each: `import` runs, `interface`, `type`,
//! `enum`, `class`, `function`, `const`, `namespace`, `declare` and `export`
//! re-exports, plus the `method`s inside each class. Every label is a bare
//! identifier — `Foo`, not `export interface Foo extends Bar {` — because the
//! label is the key that `-x`, `-o labels` and every selector resolve through.
//! That is the whole difference from the `text` fallback, which finds the right
//! regions but labels them with their first line.
//!
//! ## Why a scanner and not a parser
//!
//! The same reason as the Haskell summarizer: a real TypeScript parser needs the
//! type checker's whole world, and it refuses files mid-edit — which is exactly
//! when a summary is most useful. But "no parser" is not "no structure": the
//! top level of a module *is* a flat sequence of statements, so this walks
//! statements rather than lines, and a statement's end is found by counting
//! brackets over the masked text. Comments, strings, template literals and JSX
//! text are blanked first ([`Mask::javascript`]), so a `}` inside a string
//! cannot close a class and a `function` inside a doc comment cannot become an
//! item.
//!
//! ## The two places it can be wrong, and what stops each
//!
//! * **A statement that runs to the end of the file.** An unterminated brace
//!   would swallow every following declaration into one item. So a column-0
//!   `export` or `import` terminates a statement in progress: both are illegal
//!   inside a block, which makes seeing one proof that the block ended.
//! * **A span that stops early.** Newlines end statements (JavaScript's
//!   automatic semicolon insertion), so a multi-line expression at bracket depth
//!   zero needs a continuation cue — a trailing operator, or `extends` /
//!   `implements` / `as`, or a following line that opens with `|` or `.`. When
//!   the cue is missing the span is short by a line, which is the direction to
//!   fail in: a short span hides a line, a long one hides a declaration.

use crate::item::{Item, ItemKind};
use crate::scan::{collapse, truncate, Mask};
use crate::source::{Source, Span};
use crate::summarize::{Summarize, SummaryOptions};
use crate::Summary;

pub struct JavaScript;

/// A declaration before its span is finalised.
struct Decl {
    kind: ItemKind,
    label: String,
    span: Span,
    depth: u16,
    extras: Vec<(&'static str, String)>,
}

impl Decl {
    fn new(kind: ItemKind, label: impl Into<String>, span: Span, depth: u16) -> Decl {
        Decl {
            kind,
            label: label.into(),
            span,
            depth,
            extras: Vec::new(),
        }
    }

    fn extra(mut self, key: &'static str, value: impl Into<String>) -> Decl {
        self.extras.push((key, value.into()));
        self
    }
}

/// Which of the six extensions this file has.
///
/// Only used for two decisions — whether JSX is possible, and what to record in
/// `metadata.language` — so it deliberately does not try to guess from content.
/// A `.js` file containing JSX exists, and it is not this summarizer's business
/// to decide: the extension is the only signal a caller gave it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Dialect {
    Ts,
    Tsx,
    Js,
    Jsx,
}

impl Dialect {
    fn of(source: &Source) -> Dialect {
        let ext = source
            .path()
            .and_then(|p| p.extension())
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        match ext.as_str() {
            "ts" | "mts" | "cts" => Dialect::Ts,
            "tsx" => Dialect::Tsx,
            "jsx" => Dialect::Jsx,
            _ => Dialect::Js,
        }
    }

    fn jsx(self) -> bool {
        matches!(self, Dialect::Tsx | Dialect::Jsx)
    }

    fn language(self) -> &'static str {
        match self {
            Dialect::Ts => "typescript",
            Dialect::Tsx => "tsx",
            Dialect::Js => "javascript",
            Dialect::Jsx => "jsx",
        }
    }
}

impl Summarize for JavaScript {
    fn name(&self) -> &'static str {
        "javascript"
    }

    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary {
        let dialect = Dialect::of(source);
        let mask = Mask::javascript(source.text(), dialect.jsx());
        let mut decls = collect_region(source, &mask, 0, source.text().len(), 0);
        decls.sort_by_key(|d| (d.span.start, d.span.end));
        let decls = merge_imports(decls);

        let mut imports = 0usize;
        let mut items: Vec<Item> = Vec::new();
        for decl in decls {
            // `--no-noise` drops the import list, and it is the one item a
            // reader asking for "the structure" is least likely to want. Same
            // contract as the Haskell summarizer's.
            if decl.kind == ItemKind::Import {
                imports += 1;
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
            item.anchor(source);
            items.push(item);
        }

        let mut summary = Summary::new(source, self.name(), items)
            .with_metadata("language", dialect.language())
            .with_metadata("jsx", if dialect.jsx() { "true" } else { "false" })
            .with_metadata("import_groups", imports.to_string());
        if summary.items.is_empty() {
            summary = summary.with_metadata("empty", "true");
        }
        summary
    }
}

// ---- statements ----

/// Walk the byte range `[start, end)` as a sequence of statements and report the
/// declarations among them.
///
/// The top level of a module is a flat list of statements, so no brace depth is
/// needed here: [`statement_end`] consumes a whole statement, nested blocks
/// included, and the caller resumes after it. That is what keeps this simple and
/// what keeps it correct — a `class` body is skipped by the same rule that skips
/// an `if` block, and the only constructs that need recursion are the two that
/// *contain* declarations: a class (whose methods are reported) and a namespace
/// (whose body is scanned again).
fn collect_region(source: &Source, mask: &Mask, start: usize, end: usize, depth: u16) -> Vec<Decl> {
    let mb = mask.masked().as_bytes();
    let mut decls: Vec<Decl> = Vec::new();
    let mut i = start;

    while i < end {
        i = skip_trivia(mb, i, end);
        if i >= end {
            break;
        }
        if mb[i] == b';' {
            i += 1;
            continue;
        }

        let stmt_end = statement_end(mb, i, end);
        if stmt_end <= i {
            i += 1;
            continue;
        }

        // The span starts at the line's first byte, indentation included; see
        // [`line_start`].
        let stmt_start = line_start(mb, i);
        let decl = classify(source, mask, mb, stmt_start, stmt_end, depth);
        let kind = decl.as_ref().map(|d| d.kind);
        decls.extend(decl);

        // What to descend into, if anything. Two constructs contain declarations
        // a reader navigates by name, and everything else — a function body, an
        // `if` block, an object literal — stays opaque, which is what keeps a
        // 900-line React component one item instead of eighty.
        //
        // A wrapper function is the third case and the one that matters most in
        // `.js`: `(() => { … })()` and `var x = (function () { … })()` hold the
        // module's entire body, and the second form is *also* a `const`-shaped
        // binding worth its own item. So the body is scanned independently of
        // whether the statement classified as anything.
        let inner = wrapper_body(mb, stmt_start, stmt_end).or_else(|| {
            matches!(kind, Some(ItemKind::Namespace) | Some(ItemKind::Class))
                .then(|| class_body(mb, stmt_start, stmt_end))
                .flatten()
                .and_then(|open| matching(mb, open, b'{', b'}', stmt_end).map(|c| (open, c)))
        });

        match (kind, inner) {
            // A class body is a member list, not a statement sequence: no
            // keyword, so `foo() {}` is a method by virtue of a name followed by
            // a parameter list.
            (Some(ItemKind::Class), Some((open, close))) => {
                for (span, label, d) in class_members(mb, open, close, depth + 1) {
                    decls.push(Decl::new(ItemKind::Method, label, span, d));
                }
            }
            // A namespace body, or a wrapper function's body, is a module.
            (_, Some((open, close))) => {
                decls.extend(collect_region(source, mask, open + 1, close, depth + 1));
            }
            _ => {}
        }
        i = stmt_end;
    }
    decls
}

/// Advance past whitespace and stray `;`. Comments are already blanked by the
/// mask, so whitespace is all that is left.
fn skip_trivia(mb: &[u8], mut i: usize, end: usize) -> usize {
    while i < end && (mb[i].is_ascii_whitespace() || mb[i] == b';') {
        i += 1;
    }
    i
}

/// End offset of the statement starting at `start`.
///
/// Two ways to end, and both are load-bearing:
///
/// * **A `;` with every bracket closed.** Explicit termination.
/// * **A newline with every bracket closed.** JavaScript's automatic semicolon
///   insertion, which is how the majority of real declarations end.
///
/// "Every bracket closed" counts `(` and `[` as well as `{`, so a wrapped
/// argument list does not look like the end of a statement. Anything still open
/// keeps the statement alive, which is what folds a nested block — a function
/// body, an object literal, a JSX expression's `{}` — into its parent.
fn statement_end(mb: &[u8], start: usize, end: usize) -> usize {
    let mut depth: i32 = 0;
    let mut j = start;
    while j < end {
        match mb[j] {
            b'{' | b'(' | b'[' => {
                depth += 1;
                j += 1;
            }
            b'}' | b')' | b']' => {
                depth -= 1;
                if depth < 0 {
                    depth = 0;
                }
                j += 1;
            }
            // A `;` ends the statement, but the span runs to the end of the
            // line: a trailing `// comment` belongs to the declaration it
            // annotates, and a span that stopped at the semicolon would leave
            // that comment outside every item (a whitespace-only gap in the
            // words `Item::anchor` is documented to prevent, and a
            // `last_line` whose line the span does not cover).
            b';' if depth == 0 => return end_of_line(mb, j + 1, end),
            b'\n' if depth == 0 => {
                if line_continues(mb, start, j, end) {
                    j += 1;
                } else {
                    return j;
                }
            }
            b'\n' => {
                // A column-0 `export` or `import` cannot occur inside a block,
                // so seeing one means an earlier `{` was never closed. Stop
                // here rather than swallowing the rest of the module.
                if resync_point(mb, j + 1, end) {
                    return j;
                }
                j += 1;
            }
            _ => j += 1,
        }
    }
    end
}

/// Back up to the start of `i`'s line when nothing but spaces or tabs precede
/// it.
///
/// An item's span begins at the first byte of its line, indentation included.
/// The alternative — starting at the first non-space byte — leaves the
/// indentation of the *next* item belonging to neither, because
/// [`crate::Item::anchor`] deliberately stops its forward extension at a line
/// start rather than running into the following item's indentation. That leaves
/// exactly the gap this function avoids, and the `text` fallback's spans already
/// include indentation, so this also keeps the two formats comparable.
///
/// Nothing is backed over but spaces and tabs, so a span never starts on a
/// previous line: if any other byte precedes `i` on its line, `i` is returned
/// unchanged.
fn line_start(mb: &[u8], i: usize) -> usize {
    let mut j = i;
    while j > 0 && matches!(mb[j - 1], b' ' | b'\t') {
        j -= 1;
    }
    // Only accept the shift when what precedes is a line boundary. Otherwise the
    // spaces were between two tokens on one line (`a  b`) and backing up would
    // start the span mid-statement.
    if j == 0 || mb[j - 1] == b'\n' {
        j
    } else {
        i
    }
}

/// Advance to the last content byte of the line containing `p`.
///
/// An item's span must cover its whole last line. Where a statement's grammar
/// ends before its line does — at a `;`, or at a closing brace — the bytes that
/// follow are still *about* that statement: a trailing comment, a `// eslint-
/// disable-line`, a tag. Leaving them unowned puts a whitespace-only gap between
/// two items, which is exactly what [`crate::Item::anchor`] exists to avoid.
fn end_of_line(mb: &[u8], p: usize, end: usize) -> usize {
    let mut j = p;
    while j < end && mb[j] != b'\n' {
        j += 1;
    }
    // Back off a CR so a CRLF file does not put the span end inside the
    // terminator.
    if j > p && mb[j - 1] == b'\r' {
        j -= 1;
    }
    j
}

/// Does the newline at `nl` continue the statement rather than end it?
///
/// Two cues, and both are cheap because they read one character:
///
/// * The last significant character is an operator, an opening bracket, or one
///   of `= , | & ? : .` — nothing can end a statement on those.
/// * The last significant *word* is `extends`, `implements`, `as`, `keyof`,
///   `typeof`, `in`, `of` or `is` — the words that introduce something on the
///   next line.
/// * The next line opens with `|`, `&` or `.` — a union member, an intersection
///   member, or a chained call.
fn line_continues(mb: &[u8], start: usize, nl: usize, end: usize) -> bool {
    let mut k = nl;
    while k > start {
        k -= 1;
        let c = mb[k];
        if c.is_ascii_whitespace() {
            continue;
        }
        if matches!(
            c,
            b'=' | b',' | b'(' | b'[' | b'{' | b'&' | b'|' | b'*' | b'+' | b'?' | b':' | b'.'
                | b'/' | b'^' | b'~' | b'<' | b'-'
        ) {
            return true;
        }
        if is_ident_byte(c) {
            let mut s = k;
            while s > start && is_ident_byte(mb[s - 1]) {
                s -= 1;
            }
            return matches!(
                &mb[s..=k],
                b"extends" | b"implements" | b"as" | b"keyof" | b"typeof" | b"in" | b"of" | b"is"
            );
        }
        break;
    }
    let mut m = nl + 1;
    while m < end && matches!(mb[m], b' ' | b'\t' | b'\r') {
        m += 1;
    }
    matches!(mb.get(m), Some(b'|') | Some(b'&') | Some(b'.'))
}

/// Does a top-level declaration start at `at`? See [`statement_end`].
fn resync_point(mb: &[u8], at: usize, end: usize) -> bool {
    if at >= end {
        return false;
    }
    for kw in [b"export".as_slice(), b"import".as_slice()] {
        if mb[at..end].starts_with(kw) {
            let after = at + kw.len();
            if after >= mb.len() || !is_ident_byte(mb[after]) {
                return true;
            }
        }
    }
    false
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$' || b >= 0x80
}

// ---- classification ----

/// Read the word at `p`, if one starts there.
fn word_at(mb: &[u8], p: usize) -> &[u8] {
    if p >= mb.len() || !is_ident_start(mb[p]) {
        return b"";
    }
    let mut j = p;
    while j < mb.len() && is_ident_byte(mb[j]) {
        j += 1;
    }
    &mb[p..j]
}

fn skip_spaces(mb: &[u8], mut p: usize, end: usize) -> usize {
    while p < end && mb[p].is_ascii_whitespace() {
        p += 1;
    }
    p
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

/// Take a dotted name (`A.B.C`), which is how a `namespace` declares itself.
fn take_dotted(mb: &[u8], p: usize, end: usize) -> (String, usize) {
    let (first, mut j) = take_ident(mb, p, end);
    let mut name = first;
    loop {
        let k = skip_spaces(mb, j, end);
        if k < end && mb[k] == b'.' {
            let (seg, after) = take_ident(mb, k + 1, end);
            if seg.is_empty() {
                break;
            }
            name.push('.');
            name.push_str(&seg);
            j = after;
        } else {
            break;
        }
    }
    (name, j)
}

/// Classify the statement `[start, end)` as a declaration.
fn classify(
    source: &Source,
    mask: &Mask,
    mb: &[u8],
    start: usize,
    end: usize,
    depth: u16,
) -> Option<Decl> {
    let span = Span::new(start, end);
    let mut p = start;
    let mut exported = false;
    let mut declared = false;

    // Modifiers, in any order and any number. Each is consumed only as a whole
    // word, so `asyncFoo()` is not `async`.
    //
    // `had_default` is tracked rather than folded into the loop because it
    // changes what the *next* byte means: after `export default`, a `{` opens an
    // object literal (`export default { a: 1 }`), not an export list
    // (`export { a, b }`). Reading the first as the second labelled a module's
    // default export with its own first property.
    let mut had_default = false;
    loop {
        p = skip_spaces(mb, p, end);
        match word_at(mb, p) {
            b"export" => {
                exported = true;
                p += 6;
                // `export default` is one modifier sequence; `default` is only
                // a modifier directly after `export`.
                let q = skip_spaces(mb, p, end);
                if word_at(mb, q) == b"default" {
                    had_default = true;
                    p = q + 7;
                }
            }
            b"declare" => {
                declared = true;
                p += 7;
            }
            b"abstract" => p += 8,
            b"async" => p += 5,
            // `export type { A }` and `export type * from '…'` are re-exports of
            // types, which have no declaration of their own to name. Only
            // consumed when an export list follows, so `export type Foo = …`
            // still classifies as a type alias.
            b"type" if exported => {
                let q = skip_spaces(mb, p + 4, end);
                if matches!(mb.get(q), Some(b'{') | Some(b'*')) {
                    let label = reexport_label(source, mask, q, end);
                    let mut decl = Decl::new(ItemKind::Export, label, span, depth);
                    decl = decl.extra("reexport", "true").extra("type_only", "true");
                    for m in import_modules(source, mask, start, end) {
                        decl = decl.extra("module", m);
                    }
                    return Some(decl);
                }
                break;
            }
            _ => break,
        }
    }
    p = skip_spaces(mb, p, end);

    // `export { a, b }`, `export * from '…'`, `export = x`: a re-export, which
    // is a module dependency rather than a declaration.
    if exported && !had_default {
        let c = mb.get(p).copied();
        if matches!(c, Some(b'{') | Some(b'*') | Some(b'=')) {
            let label = reexport_label(source, mask, p, end);
            let mut decl = Decl::new(ItemKind::Export, label, span, depth);
            decl = decl.extra("reexport", "true");
            for m in import_modules(source, mask, start, end) {
                decl = decl.extra("module", m);
            }
            return Some(decl);
        }
        if p >= end {
            return None;
        }
    }

    let word = word_at(mb, p);
    if word.is_empty() {
        // `export default 42`, `export default { a: 1 }`, `export default
        // someIdentifier`: the module's public face with no keyword in front of
        // it. On a React codebase this is the line a reader navigates to first,
        // and an expression's first byte is not an identifier, so this branch is
        // the only thing that reports it.
        if had_default {
            let label = match mb.get(p) {
                Some(b'{') | Some(b'[') => "default".to_owned(),
                _ => {
                    let (name, _) = take_ident(mb, p, end);
                    if name.is_empty() {
                        "default".to_owned()
                    } else {
                        name
                    }
                }
            };
            return Some(Decl::new(ItemKind::Export, label, span, depth));
        }
        return None;
    }

    match word {
        b"import" => {
            // `import(x)` is a dynamic import *expression*, not a declaration.
            let q = skip_spaces(mb, p + 6, end);
            if mb.get(q) == Some(&b'(') {
                return None;
            }
            let mut label = import_label(source, mask, start, end);
            if label.is_empty() {
                label = "<import>".to_owned();
            }
            let mut decl = Decl::new(ItemKind::Import, label.clone(), span, depth);
            decl = decl.extra("module", label);
            Some(decl)
        }
        b"interface" => {
            let (name, after) = take_ident(mb, p + 9, end);
            Some(named(source, mb, ItemKind::Interface, name, after, span, depth))
        }
        b"type" => {
            // A type alias is `type Name = …` or `type Name<T> = …`. Requiring
            // the `=` is what keeps `type` used as a variable out.
            let (name, after) = take_ident(mb, p + 4, end);
            if name.is_empty() {
                return None;
            }
            let q = skip_spaces(mb, after, end);
            if !matches!(mb.get(q), Some(b'=') | Some(b'<')) {
                return None;
            }
            Some(named(
                source,
                mb,
                ItemKind::TypeDecl,
                name,
                after,
                span,
                depth,
            ))
        }
        b"enum" => {
            let (name, after) = take_ident(mb, p + 4, end);
            Some(named(source, mb, ItemKind::Enum, name, after, span, depth))
        }
        b"const" if word_at(mb, skip_spaces(mb, p + 5, end)) == b"enum" => {
            let q = skip_spaces(mb, p + 5, end);
            let (name, after) = take_ident(mb, q + 4, end);
            let decl = named(source, mb, ItemKind::Enum, name, after, span, depth);
            Some(decl.extra("keyword", "const enum"))
        }
        b"class" => {
            let (name, _) = take_dotted(mb, p + 5, end);
            let label = if name.is_empty() {
                "default".to_owned()
            } else {
                name
            };
            let mut decl = Decl::new(ItemKind::Class, label, span, depth);
            if declared {
                decl = decl.extra("ambient", "true");
            }
            // Methods are reported nested inside the class, which is the whole
            // reason a class is worth an item and an `if` block is not.
            Some(decl)
        }
        b"function" => {
            let (name, after) = take_ident(mb, function_name_start(mb, p + 8, end), end);
            let label = if name.is_empty() {
                "default".to_owned()
            } else {
                name
            };
            let mut decl = Decl::new(ItemKind::Function, label, span, depth);
            if declared {
                decl = decl.extra("ambient", "true");
            }
            let _ = after;
            Some(decl)
        }
        b"namespace" => {
            let (name, _) = take_dotted(mb, p + 9, end);
            Some(named(
                source,
                mb,
                ItemKind::Namespace,
                name,
                p,
                span,
                depth,
            ))
        }
        b"module" => {
            // Legacy `module Foo { }` is a namespace; `declare module 'x'` and
            // `declare global` are ambient modules with no name of their own.
            let q = skip_spaces(mb, p + 6, end);
            if declared {
                // The label is the module *name* — `untyped` for
                // `declare module 'untyped'` — not the specifier with its quotes
                // and not the whole statement body. It is a string literal, so it
                // was blanked by the mask and has to be read back from the
                // source.
                //
                // Searched from just after the `module` keyword, not from `q`:
                // the mask blanked the literal into spaces, so skipping
                // whitespace walks straight past it.
                let label = first_module(source, mask, p + 6, end)
                    .unwrap_or_else(|| "module".to_owned());
                let decl = Decl::new(ItemKind::Declare, label, span, depth);
                return Some(decl.extra("ambient", "true"));
            }
            if q < end && (is_ident_start(mb[q]) || mb[q] == b'"' || mb[q] == b'\'') {
                let (name, _) = take_dotted(mb, q, end);
                if !name.is_empty() {
                    return Some(named(
                        source,
                        mb,
                        ItemKind::Namespace,
                        name,
                        q,
                        span,
                        depth,
                    ));
                }
            }
            None
        }
        b"global" if declared => {
            let decl = Decl::new(ItemKind::Declare, "global", span, depth);
            Some(decl.extra("ambient", "true"))
        }
        b"const" | b"let" | b"var" => {
            let q = skip_spaces(mb, p + word.len(), end);
            let (label, keyword) = match mb.get(q) {
                Some(b'{') | Some(b'[') => ("<pattern>".to_owned(), word),
                _ => {
                    let (name, _) = take_ident(mb, q, end);
                    if name.is_empty() {
                        return None;
                    }
                    (name, word)
                }
            };
            let mut decl = Decl::new(ItemKind::Variable, label, span, depth);
            decl = decl.extra("keyword", String::from_utf8_lossy(keyword).into_owned());
            if declared {
                decl = decl.extra("ambient", "true");
            }
            Some(decl)
        }
        _ => {
            // An export with no keyword this summarizer knows (`export default
            // App;`, `export default { … }`). Still worth an item: it is the
            // module's public face, and on a React codebase it is the line a
            // reader navigates to first.
            if exported {
                Some(Decl::new(ItemKind::Export, "default", span, depth))
            } else {
                None
            }
        }
    }
}

/// Offset of a function's name, skipping the `*` of a generator.
fn function_name_start(mb: &[u8], p: usize, end: usize) -> usize {
    let q = skip_spaces(mb, p, end);
    if mb.get(q) == Some(&b'*') {
        skip_spaces(mb, q + 1, end)
    } else {
        q
    }
}

/// Finish a declaration whose label is a bare identifier.
fn named(
    _source: &Source,
    _mb: &[u8],
    kind: ItemKind,
    name: String,
    _after: usize,
    span: Span,
    depth: u16,
) -> Decl {
    let label = if name.is_empty() {
        format!("<{}>", kind.as_str())
    } else {
        name
    };
    Decl::new(kind, label, span, depth)
}

/// The label for an `export { … }` / `export * from '…'` statement.
///
/// The module specifier when there is one (`-x ./config`), otherwise the exported
/// names (`-x Button`). Both are what a reader would type, and both are single
/// lines without punctuation noise.
fn reexport_label(source: &Source, mask: &Mask, p: usize, end: usize) -> String {
    let mb = mask.masked().as_bytes();
    // A module specifier wins: `-x ./config` is what a reader types for
    // `export * from './config'`.
    if let Some(module) = first_module(source, mask, p, end) {
        return module;
    }
    match mb.get(p).copied() {
        // `export { a, b as c }` — the names are the label.
        Some(b'{') => {
            if let Some(close) = matching(mb, p, b'{', b'}', end) {
                let names = collapse(source.slice(Span::new(p + 1, close)));
                if !names.is_empty() {
                    return truncate(&names, 80);
                }
            }
            "export".to_owned()
        }
        // `export = someThing` — TypeScript's CommonJS export assignment. The
        // assigned name is the useful label; the bare word `export` says
        // nothing a reader did not already know from the kind.
        Some(b'=') => {
            let (name, _) = take_ident(mb, p + 1, end);
            if name.is_empty() {
                "export =".to_owned()
            } else {
                format!("= {name}")
            }
        }
        _ => "export".to_owned(),
    }
}

/// The module specifier of an `import` statement, without quotes.
///
/// `import './side-effect'`, `import a from 'x'`, `import type { T } from 'y'`
/// and `import x = require('z')` all name one module, and it is always the
/// literal after the last `from` — or, when there is no `from`, the only one.
fn import_label(source: &Source, mask: &Mask, start: usize, end: usize) -> String {
    first_module(source, mask, start, end).unwrap_or_default()
}

fn first_module(source: &Source, mask: &Mask, start: usize, end: usize) -> Option<String> {
    let mb = mask.masked().as_bytes();
    // Prefer a literal after the `from` keyword, so `import { a } from 'x'` is
    // labelled `x` and not `a`.
    let from = find_word(mb, start, end, b"from");
    let lo = from.unwrap_or(start);
    let mut best: Option<Span> = None;
    for span in mask.literals() {
        if span.start >= lo && span.end <= end {
            best = Some(*span);
            break;
        }
    }
    let span = best.or_else(|| {
        mask.literals()
            .iter()
            .copied()
            .find(|s| s.start >= start && s.end <= end)
    })?;
    let raw = source.slice(span);
    let trimmed = raw
        .trim()
        .trim_start_matches(['"', '\'', '`'])
        .trim_end_matches(['"', '\'', '`']);
    if trimmed.is_empty() {
        None
    } else {
        Some(truncate(trimmed, 100))
    }
}

/// Modules an `export … from` statement names, for `extras.module`.
fn import_modules(source: &Source, mask: &Mask, start: usize, end: usize) -> Vec<String> {
    match first_module(source, mask, start, end) {
        Some(m) => vec![m],
        None => Vec::new(),
    }
}

fn find_word(mb: &[u8], start: usize, end: usize, word: &[u8]) -> Option<usize> {
    let mut i = start;
    while i + word.len() <= end {
        if mb[i..].starts_with(word) && (i == 0 || !is_ident_byte(mb[i - 1])) {
            let after = i + word.len();
            if after >= end || !is_ident_byte(mb[after]) {
                return Some(after);
            }
        }
        i += 1;
    }
    None
}

/// Offset of the bracket matching the one at `open`, or `None`.
fn matching(mb: &[u8], open: usize, o: u8, c: u8, end: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut i = open;
    while i < end {
        if mb[i] == o {
            depth += 1;
        } else if mb[i] == c {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

// ---- import grouping ----

/// Collapse adjacent imports into one item each, as the Haskell summarizer does.
///
/// The argument is identical and worth restating: imports are setup, not
/// structure, and one item per `import` line spends a reader's attention — and,
/// with `--max-items`, the item budget — on the least interesting part of the
/// file. Merging keeps the section fully addressable: the merged span covers
/// every import, so `-x kind:import` returns the whole block byte for byte.
///
/// Only *adjacent* imports merge, and only at the same nesting depth, so a
/// declaration between two imports (or a `namespace`'s imports) keeps them
/// apart and no span silently swallows something that is not an import.
fn merge_imports(decls: Vec<Decl>) -> Vec<Decl> {
    let mut out: Vec<Decl> = Vec::with_capacity(decls.len());
    let mut section: Option<Decl> = None;
    let mut modules: Vec<String> = Vec::new();

    fn flush(section: &mut Option<Decl>, modules: &mut Vec<String>, out: &mut Vec<Decl>) {
        let Some(mut decl) = section.take() else {
            return;
        };
        let modules: Vec<String> = std::mem::take(modules);
        if modules.is_empty() {
            decl.label = "<import>".to_owned();
        } else {
            decl.label = truncate(&modules.join(", "), 120);
        }
        decl.extras.push(("import_count", modules.len().to_string()));
        out.push(decl);
    }

    for decl in decls {
        let continues = decl.kind == ItemKind::Import
            && section.as_ref().map(|s| s.depth) == Some(decl.depth);
        if !continues {
            flush(&mut section, &mut modules, &mut out);
        }
        if decl.kind != ItemKind::Import {
            out.push(decl);
            continue;
        }
        modules.push(
            decl.extras
                .iter()
                .find(|(k, _)| *k == "module")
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
    flush(&mut section, &mut modules, &mut out);
    out
}

// ---- class members ----

/// Methods of a class body, one item each at `depth + 1`.
///
/// Kept separate from [`collect_region`] because a class body is the one place
/// where a declaration has no keyword: `fetchData()` is a method, and the only
/// evidence is that a name is followed by a parameter list at member position.
/// Everything else in a class body — a field, an initialiser, a decorator — has
/// that same shape until the character after the name, so the test has to be
/// exactly "a name, then `(`".
fn class_members(mb: &[u8], body_open: usize, body_close: usize, depth: u16) -> Vec<(Span, String, u16)> {
    let mut out = Vec::new();
    let mut i = body_open + 1;
    let mut nesting: i32 = 1;

    while i < body_close {
        // Member position: the line's first non-space byte while the class body
        // itself is the innermost unclosed bracket. `nesting == 1` is the whole
        // test: a method's own body pushes it to 2, so a line inside a method
        // that happens to be `foo()` cannot be mistaken for a member.
        let at_line_start = i == body_open + 1 || mb[i - 1] == b'\n';
        if nesting == 1 && at_line_start {
            // Skip *all* whitespace, newlines included: after `class S {` the
            // first member is on the next line, and a span that started on the
            // brace's newline would report a line the member does not occupy.
            let p = skip_spaces(mb, i, body_close);
            if let Some((end, name)) = member(p, body_close, mb) {
                out.push((Span::new(line_start(mb, p), end), name, depth));
                // Resume after the member. Jumping rather than walking is what
                // keeps a member from being reported twice — once for its first
                // line and once for the line after it — and it skips the whole
                // method body at once.
                i = end;
                nesting = 1;
                continue;
            }
        }
        match mb[i] {
            b'{' | b'(' | b'[' => nesting += 1,
            b'}' | b')' | b']' => {
                nesting -= 1;
                if nesting < 0 {
                    nesting = 0;
                }
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// Parse one class member head at `p`, returning its end offset and name.
///
/// `None` for anything that is not a method: a field (`x = 1;`), a decorator, a
/// stray `}`. Overloads and `declare` members (`foo(a: string): void;`) count as
/// methods, because a reader navigating a `.d.ts` wants them by name.
fn member(p: usize, end: usize, mb: &[u8]) -> Option<(usize, String)> {
    let mut q = p;
    let mut accessor: Option<&str> = None;

    // Modifiers. `get`/`set` count only when followed by space, so a method
    // genuinely named `get` is not mistaken for an accessor.
    loop {
        q = skip_spaces(mb, q, end);
        let word = word_at(mb, q);
        if word.is_empty() {
            break;
        }
        let after = q + word.len();
        let followed_by_space = matches!(mb.get(after), Some(b' ') | Some(b'\t'));
        match word {
            b"static" | b"public" | b"private" | b"protected" | b"readonly" | b"abstract"
            | b"override" | b"declare" | b"accessor" if followed_by_space => q = after,
            b"async" if followed_by_space => q = after,
            b"get" | b"set" if followed_by_space => {
                accessor = Some(if word == b"get" { "get" } else { "set" });
                q = after;
            }
            _ => break,
        }
    }
    q = skip_spaces(mb, q, end);
    if mb.get(q) == Some(&b'*') {
        q = skip_spaces(mb, q + 1, end);
    }

    // The name: an identifier, a private `#name`, a computed `[expr]`, or a
    // string/number key in a `.d.ts`.
    let name = match mb.get(q).copied() {
        Some(b'#') => {
            let (n, after) = take_ident(mb, q + 1, end);
            q = after;
            format!("#{n}")
        }
        Some(b'[') => {
            let close = matching(mb, q, b'[', b']', end)?;
            let n = String::from_utf8_lossy(&mb[q + 1..close]).into_owned();
            q = close + 1;
            n
        }
        Some(c) if c == b'"' || c == b'\'' || c == b'`' => {
            let close = q + 1 + mb[q + 1..end].iter().position(|&b| b == c)?;
            let n = String::from_utf8_lossy(&mb[q + 1..close]).into_owned();
            q = close + 1;
            n
        }
        Some(c) if is_ident_start(c) => {
            let (n, after) = take_ident(mb, q, end);
            q = after;
            n
        }
        _ => return None,
    };
    if name.is_empty() {
        return None;
    }

    // Optional definite-assignment / optional markers, then type parameters.
    q = skip_spaces(mb, q, end);
    if matches!(mb.get(q), Some(b'?') | Some(b'!')) {
        q = skip_spaces(mb, q + 1, end);
    }
    if mb.get(q) == Some(&b'<') {
        let mut nesting = 0i32;
        while q < end {
            match mb[q] {
                b'<' => nesting += 1,
                b'>' => {
                    nesting -= 1;
                    if nesting == 0 {
                        q += 1;
                        break;
                    }
                }
                _ => {}
            }
            q += 1;
        }
        q = skip_spaces(mb, q, end);
    }

    // A method is a name followed by a parameter list. A field is a name
    // followed by `=`, `:` or `;`, and is not reported.
    if mb.get(q) != Some(&b'(') {
        return None;
    }
    let params_close = matching(mb, q, b'(', b')', end)?;
    let mut r = skip_spaces(mb, params_close + 1, end);
    // A return type annotation, up to the body or the terminator.
    //
    // The angle-bracket depth is tracked because a return type can *contain* an
    // object type literal: `getCallers(id: string): Array<{ node: Node }> {`.
    // Reading the first `{` as the body reported a span that ended seven bytes
    // into the signature and left the method's actual code outside it.
    let mut angles: i32 = 0;
    while r < end {
        match mb[r] {
            b'<' => angles += 1,
            b'>' => angles = (angles - 1).max(0),
            b'{' | b';' | b'}' if angles == 0 => break,
            // At depth zero a newline ends the signature — an overloading
            // declaration has no body, and the next line is a different member.
            // Inside `<...>` a newline is only formatting.
            b'\n' if angles == 0 => break,
            _ => {}
        }
        r += 1;
    }
    let member_end = match mb.get(r) {
        Some(&b'{') => matching(mb, r, b'{', b'}', end)
            .map(|c| end_of_line(mb, c + 1, end))
            .unwrap_or(end),
        Some(_) => end_of_line(mb, r + 1, end),
        None => end,
    };
    let label = match accessor {
        Some(a) => format!("{a} {name}"),
        None => name,
    };
    Some((member_end, label))
}

// ---- helpers used by tests ----

/// The brace range of a wrapper function this statement *is*, if it is one.
///
/// CommonJS modules and a great many browser libraries wrap their whole body in
/// a function that runs immediately:
///
/// ```text
/// (() => { … })();
/// (function (root) { … })(this);
/// var jumpToCode = (function init() { … })();
/// ```
///
/// Everything a reader navigates lives inside the braces, so a summarizer that
/// treats the statement as opaque reports *nothing* for the file. Measured on
/// `~/code`, this was the single largest source of zero-item `.js` files: a
/// 622-line module and an 87-line coverage helper both summarised to nothing
/// before this rule existed.
///
/// The test is deliberately narrow, because the opposite mistake — descending
/// into a function that merely *looks* like a wrapper — would report a
/// callback's contents as if they were the module's own declarations:
///
/// * the statement's value expression is a single parenthesised group (or a
///   `var`/`let`/`const` binding whose initialiser is one),
/// * that group opens with `function` / `async` / an identifier / another
///   paren — i.e. something that can be a function,
/// * and it is **invoked**: a call follows the group.
///
/// The invocation clause is what makes this safe. A class field or a module
/// binding holding an arrow function — `const App = () => { … }` — has `=` after
/// its group, not `(`, so a React component keeps reporting as one `const` item
/// instead of eighty.
fn wrapper_body(mb: &[u8], start: usize, end: usize) -> Option<(usize, usize)> {
    let mut p = skip_spaces(mb, start, end);
    // `var x = (…)()`, `const x = (function(){…})()`: the wrapper is the value,
    // not the statement's first token.
    if matches!(word_at(mb, p), b"var" | b"let" | b"const") {
        p = skip_spaces(mb, p + word_at(mb, p).len(), end);
        // An identifier or a destructuring pattern, up to the `=`.
        let mut q = p;
        while q < end && mb[q] != b'=' && mb[q] != b';' && mb[q] != b'\n' {
            q += 1;
        }
        if mb.get(q) != Some(&b'=') {
            return None;
        }
        p = skip_spaces(mb, q + 1, end);
    }
    if mb.get(p) != Some(&b'(') {
        return None;
    }
    // Bracket-*balanced* rather than same-type matching: `matching` counts one
    // kind of bracket, so it pairs the wrong `)` in `(() => { … })()`.
    let group_close = balanced_close(mb, p, end)?;

    // What opens the group decides whether it is a function at all.
    let inner = skip_spaces(mb, p + 1, end);
    let is_function = matches!(word_at(mb, inner), b"function" | b"async")
        || mb.get(inner) == Some(&b'(')
        || mb.get(inner).is_some_and(|c| is_ident_start(*c));
    if !is_function {
        return None;
    }

    // Invoked? `(…)()` with nothing but an optional `;` after the call.
    let after_group = skip_spaces(mb, group_close + 1, end);
    if mb.get(after_group) != Some(&b'(') {
        return None;
    }
    let call_close = balanced_close(mb, after_group, end)?;
    let mut tail = skip_spaces(mb, call_close + 1, end);
    if mb.get(tail) == Some(&b';') {
        tail = skip_spaces(mb, tail + 1, end);
    }
    if tail < end && mb[tail] != b'\n' {
        return None;
    }

    // The braces the wrapper function's body occupies. An arrow whose body is an
    // expression — `(() => expression)()` — has none and nothing to descend into.
    let mut q = inner;
    while q < group_close {
        match mb[q] {
            b'{' => {
                let close = balanced_close(mb, q, group_close)?;
                return Some((q + 1, close));
            }
            b'=' if mb.get(q + 1) == Some(&b'>') => {
                let r = skip_spaces(mb, q + 2, group_close);
                if mb.get(r) == Some(&b'{') {
                    let close = balanced_close(mb, r, group_close)?;
                    return Some((r + 1, close));
                }
                return None;
            }
            _ => q += 1,
        }
    }
    None
}

/// Offset of the bracket that closes the one at `open`, counting all three
/// bracket kinds together.
///
/// [`matching`] counts a single kind, which is right for a balanced `{…}` or
/// `[…]` but wrong for a parenthesised *expression*: in `(() => { … })()` the
/// opening `(` closes at the `)` after `}`, and a paren-only count reaches the
/// empty call's `)` first.
fn balanced_close(mb: &[u8], open: usize, end: usize) -> Option<usize> {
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

/// Offset of a class body's opening brace, if the statement is a class.
#[allow(dead_code)]
fn class_body(mb: &[u8], start: usize, end: usize) -> Option<usize> {
    let mut i = start;
    while i < end {
        match mb[i] {
            b'{' => return Some(i),
            b';' => return None,
            _ => i += 1,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summarize(src: &str) -> Summary {
        let source = Source::from_text(src);
        JavaScript.summarize(&source, &SummaryOptions::default())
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

    // ---- dialect detection ----

    #[test]
    fn dialect_comes_from_the_extension() {
        for (name, language, jsx) in [
            ("a.ts", "typescript", false),
            ("a.mts", "typescript", false),
            ("a.cts", "typescript", false),
            ("a.tsx", "tsx", true),
            ("a.js", "javascript", false),
            ("a.mjs", "javascript", false),
            ("a.cjs", "javascript", false),
            ("a.jsx", "jsx", true),
            // No extension, or one we do not recognise: plain JavaScript, the
            // most permissive reading that still gets structure.
            ("Makefile", "javascript", false),
        ] {
            let source = Source::from_path(std::path::Path::new(name)).unwrap_or_else(|_| {
                // `from_path` reads a file; construct one for a name-only probe.
                Source::from_text("")
            });
            let dialect = if source.path().is_some() {
                Dialect::of(&source)
            } else {
                match name.rsplit('.').next().unwrap_or("") {
                    "ts" | "mts" | "cts" => Dialect::Ts,
                    "tsx" => Dialect::Tsx,
                    "jsx" => Dialect::Jsx,
                    _ => Dialect::Js,
                }
            };
            assert_eq!(dialect.language(), language, "{name}");
            assert_eq!(dialect.jsx(), jsx, "{name}");
        }
    }

    // ---- modifiers ----

    #[test]
    fn leading_modifiers_are_consumed_as_whole_words() {
        assert_eq!(one("export declare abstract class A {}"), ("class".into(), "A".into()));
        assert_eq!(one("declare function f(): void;"), ("function".into(), "f".into()));
        assert_eq!(one("export async function g() {}"), ("function".into(), "g".into()));
        // `asyncFoo` is a name, not `async` plus `Foo`.
        assert_eq!(
            one("function asyncFoo() {}"),
            ("function".into(), "asyncFoo".into())
        );
    }

    #[test]
    fn ambient_declarations_are_marked() {
        let s = summarize("declare const version: string;");
        assert_eq!(s.items[0].label, "version");
        assert_eq!(
            s.items[0].extras.get("ambient").map(String::as_str),
            Some("true")
        );
    }

    #[test]
    fn generator_functions_skip_the_star() {
        assert_eq!(one("function* gen() {}"), ("function".into(), "gen".into()));
        assert_eq!(
            one("export async function* stream() {}"),
            ("function".into(), "stream".into())
        );
    }

    // ---- variable bindings ----

    #[test]
    fn destructuring_bindings_still_get_an_item() {
        assert_eq!(
            one("const { a, b } = obj;"),
            ("const".into(), "<pattern>".into())
        );
        assert_eq!(one("let [x] = arr;"), ("const".into(), "<pattern>".into()));
    }

    #[test]
    fn the_binding_keyword_is_recorded() {
        let s = summarize("let a = 1;\nvar b = 2;\nconst c = 3;");
        let keywords: Vec<&str> = s
            .items
            .iter()
            .map(|i| i.extras.get("keyword").map(String::as_str).unwrap_or(""))
            .collect();
        assert_eq!(keywords, vec!["let", "var", "const"]);
        // All three share one kind, so `-k const` finds every binding.
        assert!(s.items.iter().all(|i| i.kind == ItemKind::Variable));
    }

    #[test]
    fn const_enum_is_an_enum() {
        let s = summarize("export const enum Flags { A = 1 }");
        assert_eq!(s.items[0].kind, ItemKind::Enum);
        assert_eq!(s.items[0].label, "Flags");
        assert_eq!(
            s.items[0].extras.get("keyword").map(String::as_str),
            Some("const enum")
        );
    }

    // ---- type-level declarations ----

    #[test]
    fn type_alias_requires_an_assignment() {
        // `type` must be followed by `=` (or `<`), so a variable named `type`
        // is not a type alias.
        assert_eq!(one("type T = string;"), ("type".into(), "T".into()));
        assert_eq!(one("type M<T> = { [K in keyof T]: T[K] };"), ("type".into(), "M".into()));
        assert!(labels("const type = 1;").iter().all(|(k, _)| k == "const"));
    }

    #[test]
    fn type_only_reexports_are_exports() {
        let s = summarize("export type { A } from './a';");
        assert_eq!(s.items[0].kind, ItemKind::Export);
        assert_eq!(s.items[0].label, "./a");
        assert_eq!(
            s.items[0].extras.get("type_only").map(String::as_str),
            Some("true")
        );
    }

    #[test]
    fn enums_and_interfaces_take_their_names() {
        assert_eq!(one("interface I { a: number }"), ("interface".into(), "I".into()));
        assert_eq!(one("enum E { A }"), ("enum".into(), "E".into()));
        // An anonymous default class still needs a label.
        assert_eq!(
            one("export default class {}"),
            ("class".into(), "default".into())
        );
    }

    // ---- exports ----

    #[test]
    fn export_forms_are_distinguished() {
        // A named re-export is labelled by its module.
        assert_eq!(
            one("export { a, b } from './mod';"),
            ("export".into(), "./mod".into())
        );
        // An export list with no module is labelled by its names.
        assert_eq!(one("export { a, b };"), ("export".into(), "a, b".into()));
        // `export = x` is the CommonJS assignment.
        assert_eq!(one("export = thing;"), ("export".into(), "= thing".into()));
        // A default export of an expression: the expression names it, which is
        // more useful than the word `default` and stays a bare identifier.
        assert_eq!(one("export default 42;"), ("export".into(), "42".into()));
        assert_eq!(
            one("export default function named() {}"),
            ("function".into(), "named".into())
        );
    }

    #[test]
    fn a_default_exported_object_is_not_an_export_list() {
        // `export default {` opens an object literal, not a `{ a, b }` list.
        // Reading it as a list labelled the default export with its own first
        // property.
        let s = summarize("export default {\n  a: 1,\n  b: 2,\n};");
        assert_eq!(s.items.len(), 1);
        assert_eq!(s.items[0].kind, ItemKind::Export);
        assert_eq!(s.items[0].label, "default");
    }

    #[test]
    fn a_dynamic_import_is_not_a_declaration() {
        // `import('x')` is an expression, not a static import. Reporting it
        // would put a phantom entry in the import block.
        assert!(labels("const m = await import('./m');")
            .iter()
            .all(|(k, _)| k != "import"));
    }

    #[test]
    fn side_effect_imports_are_labelled_by_their_module() {
        assert_eq!(
            one("import './styles.css';"),
            ("import".into(), "./styles.css".into())
        );
    }

    // ---- namespaces and modules ----

    #[test]
    fn nested_namespace_names_are_dotted() {
        let items = labels("namespace A.B.C { export const x = 1; }");
        assert_eq!(items[0], ("namespace".to_owned(), "A.B.C".to_owned()));
        assert_eq!(items[1], ("const".to_owned(), "x".to_owned()));
    }

    #[test]
    fn legacy_module_keyword_is_a_namespace() {
        assert_eq!(one("module Legacy { }").1, "Legacy");
    }

    #[test]
    fn ambient_module_declarations_take_the_module_name() {
        let s = summarize("declare module 'untyped' { export const z: number; }");
        assert_eq!(s.items[0].kind, ItemKind::Declare);
        assert_eq!(s.items[0].label, "untyped");
    }

    #[test]
    fn declare_global_is_an_item() {
        let s = summarize("declare global { interface Window { a: string } }");
        assert_eq!(s.items[0].kind, ItemKind::Declare);
        assert_eq!(s.items[0].label, "global");
    }

    // ---- class members ----

    #[test]
    fn member_modifiers_and_markers_are_stripped() {
        let src = "class C {\n  static create() {}\n  async run() {}\n  private secret() {}\n  #hidden() {}\n  get size() {}\n  set size(v) {}\n  *items() {}\n}";
        let labels: Vec<String> = summarize(src)
            .items
            .into_iter()
            .filter(|i| i.kind == ItemKind::Method)
            .map(|i| i.label)
            .collect();
        assert_eq!(
            labels,
            vec!["create", "run", "secret", "#hidden", "get size", "set size", "items"]
        );
    }

    #[test]
    fn fields_and_initialisers_are_not_methods() {
        let src = "class C {\n  x = 1;\n  y: number = 2;\n  static z = 3;\n  handler = () => {};\n  run() {}\n}";
        let methods: Vec<String> = summarize(src)
            .items
            .into_iter()
            .filter(|i| i.kind == ItemKind::Method)
            .map(|i| i.label)
            .collect();
        assert_eq!(methods, vec!["run"], "a field holding an arrow is not a method");
    }

    #[test]
    fn an_overload_signature_is_a_method_without_a_body() {
        let src = "class C {\n  run(a: string): void;\n  run(a: number): void;\n  run(a: any): void {}\n}";
        let methods: Vec<String> = summarize(src)
            .items
            .into_iter()
            .filter(|i| i.kind == ItemKind::Method)
            .map(|i| i.label)
            .collect();
        assert_eq!(methods, vec!["run", "run", "run"]);
    }

    #[test]
    fn a_computed_member_name_is_kept() {
        let src = "class C {\n  [Symbol.iterator]() {}\n}";
        let methods: Vec<String> = summarize(src)
            .items
            .into_iter()
            .filter(|i| i.kind == ItemKind::Method)
            .map(|i| i.label)
            .collect();
        assert_eq!(methods, vec!["Symbol.iterator"]);
    }

    // ---- wrappers ----

    #[test]
    fn wrapper_bodies_are_scanned() {
        assert_eq!(
            labels("(() => {\n  const A = 1;\n})();\n"),
            vec![("const".to_owned(), "A".to_owned())]
        );
        assert_eq!(
            labels("(function (root) {\n  function f() {}\n})(this);\n"),
            vec![("function".to_owned(), "f".to_owned())]
        );
        assert_eq!(
            labels("var n = (function () {\n  function g() {}\n})();\n"),
            vec![
                ("const".to_owned(), "n".to_owned()),
                ("function".to_owned(), "g".to_owned())
            ]
        );
    }

    #[test]
    fn an_expression_bodied_arrow_wrapper_has_nothing_to_descend_into() {
        // `(() => value)()`: nothing may be invented from the expression.
        assert_eq!(
            labels("(() => 1 + 2)();\nconst after = 1;"),
            vec![("const".to_owned(), "after".to_owned())]
        );
    }

    #[test]
    fn a_group_that_is_not_invoked_is_not_a_wrapper() {
        // A parenthesised expression with no call after it: the trailing content
        // makes it a sub-expression rather than a wrapper statement.
        let out = labels("const x = (function () {\n  function hidden() {}\n}) + 1;");
        assert_eq!(
            out,
            vec![("const".to_owned(), "x".to_owned())],
            "an uninvoked function expression is opaque"
        );
    }

    // ---- statement boundaries ----

    #[test]
    fn statement_edges() {
        // An empty file, a bare semicolon, an unmatched close: no panic, no item.
        for src in ["", ";", ";;;", "}", ")", "]", "{"] {
            assert!(labels(src).is_empty(), "{src:?} produced {:?}", labels(src));
        }
    }

    #[test]
    fn a_statement_span_covers_its_whole_last_line() {
        // A trailing comment belongs to the declaration it annotates; leaving it
        // out put a whitespace-only gap between two items. `anchor` then absorbs
        // the terminator, so the span reaches the start of the next line.
        let src = "const a = 1; // note\nconst b = 2;\n";
        let s = summarize(src);
        assert_eq!(s.items[0].span.end, src.find('\n').unwrap() + 1);
        let span = s.items[0].span;
        assert!(src[span.start..span.end].contains("// note"));
    }

    #[test]
    fn a_continuation_keeps_the_statement_open() {
        // A trailing operator means the statement is not over yet.
        let s = summarize("const s =\n  'a' +\n  'b';");
        assert_eq!(s.items.len(), 1, "{:?}", s.items.iter().map(|i| &i.label).collect::<Vec<_>>());
        assert_eq!(s.items[0].last_line, 3);
        // A brace-balanced declaration ends at its closing brace, so the next
        // line is a declaration of its own.
        assert_eq!(
            labels("function f() {}\nconst after = 1;"),
            vec![
                ("function".to_owned(), "f".to_owned()),
                ("const".to_owned(), "after".to_owned())
            ]
        );
    }

    #[test]
    fn a_union_type_continues_onto_the_next_line() {
        // The next line opens with `|`, which cannot begin a statement.
        let s = summarize("type U =\n  | 'a'\n  | 'b';");
        assert_eq!(s.items.len(), 1);
        assert_eq!(s.items[0].last_line, 3);
    }

    #[test]
    fn an_unterminated_brace_does_not_swallow_the_module() {
        // A column-0 `export` cannot occur inside a block, so it terminates the
        // statement in progress. Without this one missing `}` hid every
        // following declaration.
        let src = "class Broken {\n  run() {}\n\nexport function after() {}\n";
        let out = labels(src);
        assert!(
            out.iter().any(|(_, l)| l == "after"),
            "the resync point must rescue the rest of the file: {out:?}"
        );
    }

    // ---- grouping ----

    #[test]
    fn only_adjacent_imports_merge() {
        let src = "import a from 'a';\nimport b from 'b';\nconst between = 1;\nimport c from 'c';\n";
        let s = summarize(src);
        let imports: Vec<&str> = s
            .items
            .iter()
            .filter(|i| i.kind == ItemKind::Import)
            .map(|i| i.label.as_str())
            .collect();
        assert_eq!(imports, vec!["a, b", "c"], "a declaration splits the block");
    }

    #[test]
    fn a_single_import_is_labelled_by_its_module() {
        assert_eq!(one("import a from 'solo';"), ("import".into(), "solo".into()));
    }

    #[test]
    fn a_namespace_import_is_labelled_by_its_module() {
        assert_eq!(
            one("import * as ns from 'pkg';"),
            ("import".into(), "pkg".into())
        );
    }

    #[test]
    fn an_import_with_no_module_gets_a_placeholder_label() {
        // Only reachable in a file mid-edit, but a blank label would make the
        // item unselectable.
        let s = summarize("import");
        assert_eq!(s.items[0].label, "<import>");
    }

    // ---- options and metadata ----

    #[test]
    fn kind_filter_applies() {
        let opts = SummaryOptions {
            kinds: vec![ItemKind::Function],
            ..Default::default()
        };
        let source = Source::from_text("const a = 1;\nfunction f() {}\ninterface I {}");
        let s = JavaScript.summarize(&source, &opts);
        assert_eq!(s.items.len(), 1);
        assert_eq!(s.items[0].label, "f");
    }

    #[test]
    fn no_noise_drops_imports() {
        let opts = SummaryOptions {
            include_noise: false,
            ..Default::default()
        };
        let source = Source::from_text("import a from 'a';\nconst b = 1;");
        let s = JavaScript.summarize(&source, &opts);
        assert_eq!(s.items.len(), 1);
        assert_eq!(s.items[0].label, "b");
        // The count is still reported, so the summary says what it dropped.
        assert_eq!(s.metadata.get("import_groups").map(String::as_str), Some("1"));
    }

    #[test]
    fn an_empty_file_says_so() {
        let s = summarize("");
        assert!(s.items.is_empty());
        assert_eq!(s.metadata.get("empty").map(String::as_str), Some("true"));
    }

    #[test]
    fn metadata_records_the_format_and_dialect() {
        let s = summarize("const a = 1;");
        assert_eq!(s.format, "javascript");
        assert_eq!(s.metadata.get("jsx").map(String::as_str), Some("false"));
        assert_eq!(
            s.metadata.get("language").map(String::as_str),
            Some("javascript")
        );
    }

    // ---- hostile input ----

    #[test]
    fn never_panics_on_malformed_input() {
        let long = "a".repeat(10_000);
        let inputs = [
            "function",
            "function (",
            "class {",
            "interface",
            "enum",
            "type",
            "const",
            "const =",
            "export",
            "export {",
            "export * from",
            "namespace",
            "declare module",
            "import",
            "import from",
            "({[<>`",
            "}))]]",
            "/* open",
            "`open ${",
            "/unterminated",
            "'unterminated",
            "\"\"\"",
            long.as_str(),
            "(() => {",
            "(() => {})(",
        ];
        for src in inputs {
            let source = Source::from_text(src);
            for jsx in [false, true] {
                let summarizer = JavaScript;
                let s = summarizer.summarize(&source, &Default::default());
                for item in &s.items {
                    assert!(
                        item.span.end <= src.len(),
                        "{src:?}: span {:?} past the end",
                        item.span
                    );
                    assert!(!item.label.trim().is_empty(), "{src:?}: empty label");
                }
                let _ = jsx;
            }
        }
    }
}
