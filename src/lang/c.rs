//! C source summarizer.
//!
//! ## What it reports
//!
//! | construct | kind | label |
//! | --- | --- | --- |
//! | `#include <foo.h>` / `#include "foo.h"` | `import` | the path |
//! | `#define FOO …` / `#define FOO(x) …` | `macro` | `FOO` |
//! | `struct Foo { … }` | `struct` | `Foo` |
//! | `enum Foo { … }` | `enum` | `Foo` |
//! | `union Foo { … }` | `struct` | `Foo` |
//! | `typedef … Foo;` | `type` | `Foo` |
//! | `ret foo(…) { … }` / `ret foo(…);` | `function` | `foo` |
//!
//! ## Why a scanner
//!
//! The same reason as every other summarizer here: a C parser needs the full
//! preprocessor environment and rejects files mid-edit. A scanner walks the
//! masked text, finding balanced `{...}` bodies and `;`-terminated declarations,
//! and answers for every input.

use crate::item::{Item, ItemKind};
use crate::scan::{collapse, truncate, Mask};
use crate::source::{Source, Span};
use crate::summarize::{Summarize, SummaryOptions};
use crate::Summary;

pub struct C;

const LABEL_LIMIT: usize = 120;

struct Decl {
    kind: ItemKind,
    label: String,
    span: Span,
    depth: u16,
    extras: Vec<(&'static str, String)>,
}

struct Head {
    kind: ItemKind,
    label: String,
    end: usize,
    extras: Vec<(&'static str, String)>,
}

enum Scan {
    Decl(Head),
    Skip(usize),
}

impl Summarize for C {
    fn name(&self) -> &'static str {
        "c"
    }

    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary {
        let mask = Mask::c_family(source.text());
        let mb = mask.masked().as_bytes();
        let src = source.text().as_bytes();
        let mut decls = collect_region(mb, src, 0, mb.len(), 0);
        decls.sort_by_key(|d| (d.span.start, d.span.end));
        let decls = merge_imports(decls);

        let mut import_count = 0usize;
        let mut items: Vec<Item> = Vec::new();
        for decl in decls {
            if decl.kind == ItemKind::Import {
                import_count += 1;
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
            let len = source.byte_len();
            item.span = Span::new(item.span.start.min(len), item.span.end.min(len));
            item.anchor(source);
            items.push(item);
        }

        let mut summary = Summary::new(source, self.name(), items)
            .with_metadata("language", "c")
            .with_metadata("imports", import_count.to_string());
        if summary.items.is_empty() {
            summary = summary.with_metadata("empty", "true");
        }
        summary
    }
}

/// Walk `[start, end)` as a sequence of items and report the declarations among
/// them. C has no nesting construct that holds items a reader navigates by name
/// (function bodies stay opaque), so the depth is always 0 and the walk is flat.
fn collect_region(mb: &[u8], src: &[u8], start: usize, end: usize, depth: u16) -> Vec<Decl> {
    let mut out: Vec<Decl> = Vec::new();
    let mut i = start;

    while i < end {
        let p = skip_trivia(mb, i, end);
        if p >= end {
            break;
        }
        if matches!(mb[p], b';' | b'}') {
            i = p + 1;
            continue;
        }

        // Preprocessor directives: `#` as the first non-whitespace character on
        // a line.
        if mb[p] == b'#' && at_line_start(mb, p) {
            let line_end = pp_line_end(mb, p + 1, end);
            let after_hash = skip_spaces(mb, p + 1, line_end);
            let word = word_at(mb, after_hash, line_end);
            let after_kw = after_hash + word.len();

            let head = match word {
                b"include" => {
                    // The include path may be in a string literal (blanked in
                    // `mb`) or angle brackets (preserved). Read from the
                    // original source text so the path is always intact.
                    let path = collapse(&String::from_utf8_lossy(&src[after_kw..line_end]));
                    Some(Head {
                        kind: ItemKind::Import,
                        label: truncate(&path, LABEL_LIMIT),
                        end: (line_end + 1).min(end),
                        extras: Vec::new(),
                    })
                }
                b"define" => {
                    let name_at = skip_spaces(mb, after_kw, line_end);
                    let (name, _) = take_ident(mb, name_at, line_end);
                    Some(Head {
                        kind: ItemKind::MacroRules,
                        label: if name.is_empty() {
                            "<macro>".to_owned()
                        } else {
                            name
                        },
                        end: (line_end + 1).min(end),
                        extras: Vec::new(),
                    })
                }
                _ => None,
            };

            if let Some(h) = head {
                let span_start = line_start(mb, p);
                out.push(Decl {
                    kind: h.kind,
                    label: h.label,
                    span: Span::new(span_start, h.end.max(span_start)),
                    depth,
                    extras: h.extras,
                });
                i = h.end.max(p + 1);
            } else {
                i = (line_end + 1).min(end).max(p + 1);
            }
            continue;
        }

        let head = match item_head(mb, p, end) {
            Scan::Decl(h) => h,
            Scan::Skip(resume) => {
                i = resume.max(p + 1);
                continue;
            }
        };

        let span_start = line_start(mb, p);
        let span = Span::new(span_start, head.end.max(span_start));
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

/// Parse the item whose modifiers start at `p`.
fn item_head(mb: &[u8], p: usize, end: usize) -> Scan {
    let mut q = p;

    // Skip C storage-class specifiers, type qualifiers, and type specifiers
    // that can prefix a function or type declaration.
    loop {
        let word = word_at(mb, q, end);
        let after = q + word.len();
        match word {
            b"static" | b"extern" | b"inline" | b"const" | b"unsigned" | b"signed"
            | b"long" | b"short" | b"volatile" | b"register" | b"auto" | b"restrict"
            | b"_Noreturn" | b"_Thread_local" | b"_Atomic" | b"_Bool" | b"_Complex"
            | b"_Imaginary" | b"void" | b"char" | b"int" | b"float" | b"double"
            | b"size_t" | b"ssize_t" | b"ptrdiff_t" | b"intptr_t" | b"uintptr_t"
            | b"wchar_t" => {
                q = skip_spaces(mb, after, end);
            }
            b"__attribute__" | b"__declspec" => {
                let ws = skip_spaces(mb, after, end);
                if mb.get(ws) == Some(&b'(') {
                    match bracket_end(mb, ws, end) {
                        Some(close) => {
                            q = close + 1;
                        }
                        None => return Scan::Skip(end),
                    }
                } else {
                    q = after;
                }
            }
            _ => break,
        }
        q = skip_spaces(mb, q, end);
    }

    // Skip pointer markers (`*`) between the type and the declarator name.
    loop {
        let w = skip_spaces(mb, q, end);
        if w < end && mb[w] == b'*' {
            q = w + 1;
            continue;
        }
        q = w;
        break;
    }

    let kw = word_at(mb, q, end);
    if kw.is_empty() {
        return Scan::Skip(skip_item(mb, q, end));
    }
    let after_kw = q + kw.len();

    match kw {
        b"struct" => handle_tagged_type(mb, after_kw, end, ItemKind::Struct),
        b"union" => handle_tagged_type(mb, after_kw, end, ItemKind::Struct),
        b"enum" => handle_tagged_type(mb, after_kw, end, ItemKind::Enum),
        b"typedef" => handle_typedef(mb, after_kw, end),
        _ => {
            // Could be a function: look for `(` at depth 0 before `;` or `=`.
            match classify_function(mb, q, end) {
                Some(head) => Scan::Decl(head),
                None => Scan::Skip(skip_item(mb, q, end)),
            }
        }
    }
}

/// Handle a struct/enum/union type definition.
///
/// Only definitions with a `{...}` body are reported. A bare reference like
/// `struct Foo x;` (no body) is a variable declaration, not a type definition,
/// and is skipped.
fn handle_tagged_type(mb: &[u8], after_kw: usize, end: usize, kind: ItemKind) -> Scan {
    let (name, after) = take_ident(mb, after_kw, end);
    let q = skip_spaces(mb, after, end);
    if mb.get(q) == Some(&b'{') {
        let close = bracket_end(mb, q, end).unwrap_or(end.saturating_sub(1));
        // After `}`, there may be a `;` or a declarator (e.g.
        // `struct Foo { … } x;`).
        let after_body = skip_spaces(mb, close + 1, end);
        let term = match mb.get(after_body) {
            Some(b';') => after_body + 1,
            _ => find_semi(mb, after_body, end) + 1,
        };
        let label = if name.is_empty() {
            format!("<{}>", kind.as_str())
        } else {
            name
        };
        Scan::Decl(Head {
            kind,
            label,
            end: term.min(end),
            extras: Vec::new(),
        })
    } else {
        // No body — a type reference, not a definition. Skip it.
        Scan::Skip(skip_item(mb, after_kw, end))
    }
}

/// Handle a typedef: `typedef ... Name;`.
///
/// The typedef name is the last identifier at bracket depth 0 before the
/// terminating `;`. Bracket groups (`{...}`, `(...)`, `[...]`) are skipped so
/// that field names inside a struct body or parameter names inside a function
/// pointer are not mistaken for the typedef name.
fn handle_typedef(mb: &[u8], after_kw: usize, end: usize) -> Scan {
    let semi = find_semi_skipping_braces(mb, after_kw, end);
    let label = typedef_name(mb, after_kw, semi);
    Scan::Decl(Head {
        kind: ItemKind::TypeDecl,
        label: if label.is_empty() {
            "<typedef>".to_owned()
        } else {
            label
        },
        end: (semi + 1).min(end),
        extras: Vec::new(),
    })
}

/// Extract the typedef name from `typedef ... Name;`.
///
/// For a function pointer typedef like `typedef int (*CompareFn)(...);`, the
/// name is inside `(*Name)`. For an ordinary typedef like `typedef unsigned int
/// uint;`, the name is the last identifier at depth 0.
fn typedef_name(mb: &[u8], start: usize, semi: usize) -> String {
    // Look for `(*` followed by an identifier — a function pointer typedef.
    let mut i = start;
    while i < semi {
        if mb[i] == b'(' && i + 1 < semi && mb[i + 1] == b'*' {
            let name_at = skip_spaces(mb, i + 2, semi);
            let (name, _) = take_ident(mb, name_at, semi);
            if !name.is_empty() {
                return name;
            }
        }
        i += 1;
    }
    last_ident_before(mb, start, semi)
}

/// Classify a top-level declaration as a function or not.
///
/// A function has `name(...)` at depth 0, followed by `{...}` (definition) or
/// `;` (prototype). If we hit `;` or `=` before any `(`, it is a variable
/// declaration and we return `None`.
fn classify_function(mb: &[u8], p: usize, end: usize) -> Option<Head> {
    let mut i = p;
    while i < end {
        match mb[i] {
            b';' | b'=' => return None,
            b'{' => return None,
            b'(' => {
                let close = bracket_end(mb, i, end)?;
                let after = skip_spaces(mb, close + 1, end);
                match mb.get(after) {
                    Some(b'{') => {
                        let bc = bracket_end(mb, after, end)?;
                        return Some(make_function_head(mb, p, i, bc + 1, end));
                    }
                    Some(b';') => {
                        return Some(make_function_head(mb, p, i, after + 1, end));
                    }
                    _ => {
                        // `__attribute__((...))` or other constructs after `)`.
                        let mut j = after;
                        while j < end {
                            match mb[j] {
                                b'{' => {
                                    let bc = bracket_end(mb, j, end)?;
                                    return Some(make_function_head(mb, p, i, bc + 1, end));
                                }
                                b';' => {
                                    return Some(make_function_head(mb, p, i, j + 1, end));
                                }
                                b'(' | b'[' => {
                                    match bracket_end(mb, j, end) {
                                        Some(c) => {
                                            j = c + 1;
                                            continue;
                                        }
                                        None => return None,
                                    }
                                }
                                _ => j += 1,
                            }
                        }
                        return None;
                    }
                }
            }
            b'[' => match bracket_end(mb, i, end) {
                Some(close) => {
                    i = close + 1;
                    continue;
                }
                None => return None,
            },
            _ => i += 1,
        }
    }
    None
}

fn make_function_head(mb: &[u8], start: usize, paren: usize, term: usize, end: usize) -> Head {
    let name = ident_before_paren(mb, start, paren);
    Head {
        kind: ItemKind::Function,
        label: if name.is_empty() {
            "<function>".to_owned()
        } else {
            truncate(&name, LABEL_LIMIT)
        },
        end: term.min(end),
        extras: Vec::new(),
    }
}

/// Extract the function name: the identifier just before `(`.
fn ident_before_paren(mb: &[u8], start: usize, paren: usize) -> String {
    let mut j = paren;
    while j > start && mb[j - 1].is_ascii_whitespace() {
        j -= 1;
    }
    let end = j;
    while j > start && is_ident_byte(mb[j - 1]) {
        j -= 1;
    }
    String::from_utf8_lossy(&mb[j..end]).into_owned()
}

/// Find the last identifier in `[start, semi)`, skipping bracket groups.
fn last_ident_before(mb: &[u8], start: usize, semi: usize) -> String {
    let mut last_start = 0usize;
    let mut last_end = 0usize;
    let mut i = start;
    while i < semi {
        match mb[i] {
            b'(' | b'[' | b'{' => match bracket_end(mb, i, semi) {
                Some(close) => {
                    i = close + 1;
                    continue;
                }
                None => break,
            },
            c if is_ident_start(c) => {
                let s = i;
                while i < semi && is_ident_byte(mb[i]) {
                    i += 1;
                }
                last_start = s;
                last_end = i;
            }
            _ => i += 1,
        }
    }
    if last_end > last_start {
        String::from_utf8_lossy(&mb[last_start..last_end]).into_owned()
    } else {
        String::new()
    }
}

// ---- utilities ----

/// End of a preprocessor logical line, following `\`-newline continuations.
fn pp_line_end(mb: &[u8], p: usize, end: usize) -> usize {
    let mut i = p;
    while i < end {
        match mb[i] {
            b'\\' if i + 1 < end && mb[i + 1] == b'\n' => {
                i += 2;
            }
            b'\n' => return i,
            _ => i += 1,
        }
    }
    end
}

/// True when `p` is the first non-whitespace byte on its line.
fn at_line_start(mb: &[u8], p: usize) -> bool {
    let mut j = p;
    while j > 0 && matches!(mb[j - 1], b' ' | b'\t') {
        j -= 1;
    }
    j == 0 || mb[j - 1] == b'\n'
}

/// Find the first `;` at bracket depth 0, skipping over all bracket groups.
fn find_semi_skipping_braces(mb: &[u8], p: usize, end: usize) -> usize {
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

fn skip_trivia(mb: &[u8], mut i: usize, end: usize) -> usize {
    while i < end && mb[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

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

/// Skip an item we don't report, returning where to resume.
fn skip_item(mb: &[u8], p: usize, end: usize) -> usize {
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
            b';' => return i + 1,
            _ => i += 1,
        }
    }
    end
}

/// Offset of the bracket closing the one at `open`.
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

fn skip_spaces(mb: &[u8], mut p: usize, end: usize) -> usize {
    while p < end && mb[p].is_ascii_whitespace() {
        p += 1;
    }
    p
}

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

fn take_ident(mb: &[u8], p: usize, end: usize) -> (String, usize) {
    let p = skip_spaces(mb, p, end);
    let mut j = p;
    while j < end && is_ident_byte(mb[j]) {
        j += 1;
    }
    (String::from_utf8_lossy(&mb[p..j]).into_owned(), j)
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b >= 0x80
}

/// Merge adjacent imports into one item.
fn merge_imports(decls: Vec<Decl>) -> Vec<Decl> {
    let mut out: Vec<Decl> = Vec::with_capacity(decls.len());
    let mut section: Option<Decl> = None;
    let mut paths: Vec<String> = Vec::new();

    fn flush(section: &mut Option<Decl>, paths: &mut Vec<String>, out: &mut Vec<Decl>) {
        let Some(mut decl) = section.take() else {
            return;
        };
        let paths = std::mem::take(paths);
        decl.label = if paths.is_empty() {
            "<import>".to_owned()
        } else {
            truncate(&paths.join(", "), LABEL_LIMIT)
        };
        decl.extras.push(("import_count", paths.len().to_string()));
        out.push(decl);
    }

    for decl in decls {
        let continues = decl.kind == ItemKind::Import
            && section.as_ref().map(|s| s.depth) == Some(decl.depth);
        if !continues {
            flush(&mut section, &mut paths, &mut out);
        }
        if decl.kind != ItemKind::Import {
            out.push(decl);
            continue;
        }
        paths.push(decl.label.clone());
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
