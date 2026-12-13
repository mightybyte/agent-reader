//! C++ source summarizer.
//!
//! ## What it reports
//!
//! | construct | kind | label |
//! | --- | --- | --- |
//! | `#include <foo>` / `#include "foo"` | `import` | the path |
//! | `#define FOO …` | `macro` | `FOO` |
//! | `struct Foo { … }` | `struct` | `Foo` |
//! | `enum Foo { … }` / `enum class Foo { … }` | `enum` | `Foo` |
//! | `union Foo { … }` | `struct` | `Foo` |
//! | `typedef … Foo;` | `type` | `Foo` |
//! | `class Foo { … }` | `class` | `Foo` |
//! | `namespace Foo { … }` | `namespace` | `Foo` |
//! | `ret Foo::bar(…) { … }` | `function` | `bar` |
//! | methods inside a class | `method` | `bar` |
//!
//! Members of a class or struct nest one level under their enclosing type,
//! making the shape of a class visible without reading its body. A function's
//! own body stays opaque — a 400-line function is one item, not two hundred.

use crate::item::{Item, ItemKind};
use crate::scan::{collapse, truncate, Mask};
use crate::source::{Source, Span};
use crate::summarize::{Summarize, SummaryOptions};
use crate::Summary;

pub struct Cpp;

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
    /// Offset of the `{` opening the item's body, when it has one.
    body: Option<usize>,
    end: usize,
    extras: Vec<(&'static str, String)>,
}

enum Scan {
    Decl(Head),
    Skip(usize),
}

impl Summarize for Cpp {
    fn name(&self) -> &'static str {
        "cpp"
    }

    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary {
        let mask = Mask::c_family(source.text());
        let mb = mask.masked().as_bytes();
        let src = source.text().as_bytes();
        let mut decls = collect_region(mb, src, 0, mb.len(), 0, false);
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
            // Ensure the span covers the whole of its last line, like the
            // Rust summarizer does. A declaration's inferred terminator can
            // land mid-line on a truncated or corrupt file.
            let line_end = source.line_end(item.last_line).min(len);
            if item.span.end < line_end {
                item.span.end = line_end;
            }
            items.push(item);
        }

        let mut summary = Summary::new(source, self.name(), items)
            .with_metadata("language", "cpp")
            .with_metadata("imports", import_count.to_string());
        if summary.items.is_empty() {
            summary = summary.with_metadata("empty", "true");
        }
        summary
    }
}

/// Walk `[start, end)` as a sequence of items and report the declarations among
/// them. Class and struct bodies are descended into to report their members;
/// function bodies stay opaque.
/// `in_type` is true inside a class/struct body, where functions are methods.
fn collect_region(mb: &[u8], src: &[u8], start: usize, end: usize, depth: u16, in_type: bool) -> Vec<Decl> {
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

        // Preprocessor directives.
        if mb[p] == b'#' && at_line_start(mb, p) {
            let line_end = pp_line_end(mb, p + 1, end);
            let after_hash = skip_spaces(mb, p + 1, line_end);
            let word = word_at(mb, after_hash, line_end);
            let after_kw = after_hash + word.len();

            let head = match word {
                b"include" => {
                    let path = collapse(&String::from_utf8_lossy(&src[after_kw..line_end]));
                    Some(Head {
                        kind: ItemKind::Import,
                        label: truncate(&path, LABEL_LIMIT),
                        body: None,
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
                        body: None,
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

        // Inside a class or struct body, a function is a method. Inside a
        // namespace (or at the top level), it stays a function. This mirrors
        // how a reader navigates: `-k method` finds class members, `-k
        // function` finds free functions.
        let kind = if in_type && head.kind == ItemKind::Function {
            ItemKind::Method
        } else {
            head.kind
        };

        // Descend into type and namespace bodies to report their members.
        if matches!(
            kind,
            ItemKind::Class | ItemKind::Struct | ItemKind::Namespace
        ) {
            if let Some(open) = head.body {
                if let Some(close) = bracket_end(mb, open, end) {
                    let child_in_type = matches!(kind, ItemKind::Class | ItemKind::Struct);
                    out.extend(collect_region(
                        mb, src, open + 1, close, depth + 1, child_in_type,
                    ));
                }
            }
        }

        out.push(Decl {
            kind,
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

    // Skip C++ storage-class specifiers, type qualifiers, type specifiers,
    // and common modifiers.
    loop {
        let word = word_at(mb, q, end);
        let after = q + word.len();
        match word {
            b"static" | b"extern" | b"inline" | b"const" | b"unsigned" | b"signed"
            | b"long" | b"short" | b"volatile" | b"register" | b"auto" | b"restrict"
            | b"virtual" | b"explicit" | b"constexpr" | b"consteval" | b"constinit"
            | b"mutable" | b"friend" | b"final" | b"override"
            | b"_Noreturn" | b"_Thread_local" | b"_Atomic" | b"_Bool" | b"_Complex"
            | b"_Imaginary" | b"void" | b"char" | b"int" | b"float" | b"double"
            | b"wchar_t" | b"char8_t" | b"char16_t" | b"char32_t"
            | b"size_t" | b"ssize_t" | b"ptrdiff_t" | b"intptr_t" | b"uintptr_t"
            | b"nullptr_t" | b"decltype" => {
                q = skip_spaces(mb, after, end);
            }
            b"__attribute__" | b"__declspec" | b"__forceinline" => {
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

    // Skip pointer markers.
    loop {
        let w = skip_spaces(mb, q, end);
        if w < end && mb[w] == b'*' {
            q = w + 1;
            continue;
        }
        if w < end && mb[w] == b'&' {
            // reference markers also prefix the declarator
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
        b"enum" => handle_enum(mb, after_kw, end),
        b"class" => handle_tagged_type(mb, after_kw, end, ItemKind::Class),
        b"typedef" => handle_typedef(mb, after_kw, end),
        b"namespace" => handle_namespace(mb, after_kw, end),
        b"template" => handle_template(mb, after_kw, end),
        _ => {
            // Could be a function or a method. Look for `(` at depth 0 before
            // `;` or `=`.
            match classify_function(mb, q, end) {
                Some(head) => Scan::Decl(head),
                None => Scan::Skip(skip_item(mb, q, end)),
            }
        }
    }
}

/// Handle a struct/class/union type definition.
fn handle_tagged_type(mb: &[u8], after_kw: usize, end: usize, kind: ItemKind) -> Scan {
    let (name, after) = take_ident(mb, after_kw, end);
    let q = skip_spaces(mb, after, end);
    // Skip past `final` if present.
    let word = word_at(mb, q, end);
    let q = if word == b"final" {
        skip_spaces(mb, q + word.len(), end)
    } else {
        q
    };
    // Skip inheritance clause up to the `{`.
    let mut j = q;
    while j < end && mb[j] != b'{' && mb[j] != b';' {
        // Skip over any bracket groups in the base list.
        if matches!(mb[j], b'(' | b'[') {
            match bracket_end(mb, j, end) {
                Some(close) => {
                    j = close + 1;
                    continue;
                }
                None => return Scan::Skip(end),
            }
        }
        j += 1;
    }
    if mb.get(j) == Some(&b'{') {
        let close = bracket_end(mb, j, end).unwrap_or(end.saturating_sub(1));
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
            body: Some(j),
            end: term.min(end),
            extras: Vec::new(),
        })
    } else {
        Scan::Skip(skip_item(mb, after_kw, end))
    }
}

/// Handle `enum Foo { … }` and `enum class Foo { … }`.
fn handle_enum(mb: &[u8], after_kw: usize, end: usize) -> Scan {
    let mut q = skip_spaces(mb, after_kw, end);
    // `enum class Foo` / `enum struct Foo`.
    let word = word_at(mb, q, end);
    if word == b"class" || word == b"struct" {
        q = skip_spaces(mb, q + word.len(), end);
    }
    let (name, after) = take_ident(mb, q, end);
    let q = skip_spaces(mb, after, end);
    if mb.get(q) == Some(&b'{') {
        let close = bracket_end(mb, q, end).unwrap_or(end.saturating_sub(1));
        let after_body = skip_spaces(mb, close + 1, end);
        let term = match mb.get(after_body) {
            Some(b';') => after_body + 1,
            _ => find_semi(mb, after_body, end) + 1,
        };
        let label = if name.is_empty() {
            "<enum>".to_owned()
        } else {
            name
        };
        Scan::Decl(Head {
            kind: ItemKind::Enum,
            label,
            body: None,
            end: term.min(end),
            extras: Vec::new(),
        })
    } else {
        Scan::Skip(skip_item(mb, after_kw, end))
    }
}

/// Handle a typedef: `typedef ... Name;`.
fn handle_typedef(mb: &[u8], after_kw: usize, end: usize) -> Scan {
    let semi = find_semi_skipping_braces(mb, after_kw, end);
    let label = last_ident_before(mb, after_kw, semi);
    Scan::Decl(Head {
        kind: ItemKind::TypeDecl,
        label: if label.is_empty() {
            "<typedef>".to_owned()
        } else {
            label
        },
        body: None,
        end: (semi + 1).min(end),
        extras: Vec::new(),
    })
}

/// Extend  to the end of the line containing it, so a trailing comment
/// on the same line as `}` is included in the span.
fn line_end_after(mb: &[u8], pos: usize, end: usize) -> usize {
    let mut j = pos;
    while j < end && mb[j] != b'\n' {
        j += 1;
    }
    j.min(end)
}

/// Handle a namespace: `namespace Foo { … }`.
fn handle_namespace(mb: &[u8], after_kw: usize, end: usize) -> Scan {
    // The name may be an identifier or qualified (`A::B`). An anonymous
    // namespace has no name.
    let mut j = skip_spaces(mb, after_kw, end);
    while j < end && (is_ident_byte(mb[j]) || mb[j] == b':') {
        j += 1;
    }
    let name = String::from_utf8_lossy(&mb[skip_spaces(mb, after_kw, end)..j])
        .trim()
        .to_owned();
    let q = skip_spaces(mb, j, end);
    if mb.get(q) == Some(&b'{') {
        let close = bracket_end(mb, q, end).unwrap_or(end.saturating_sub(1));
        let label = if name.is_empty() {
            "<namespace>".to_owned()
        } else {
            collapse(&name)
        };
        Scan::Decl(Head {
            kind: ItemKind::Namespace,
            label: truncate(&label, LABEL_LIMIT),
            body: Some(q),
            end: line_end_after(mb, close + 1, end),
            extras: Vec::new(),
        })
    } else {
        Scan::Skip(skip_item(mb, after_kw, end))
    }
}

/// Handle `template<...>` — skip the parameter list and parse what follows.
fn handle_template(mb: &[u8], after_kw: usize, end: usize) -> Scan {
    let q = skip_spaces(mb, after_kw, end);
    if mb.get(q) != Some(&b'<') {
        return Scan::Skip(skip_item(mb, after_kw, end));
    }
    // Match the closing `>`. C++ uses `<...>` for template parameters, which
    // our bracket matcher does not handle, so scan manually.
    let mut depth = 0i32;
    let mut j = q;
    while j < end {
        match mb[j] {
            b'<' => depth += 1,
            b'>' => {
                depth -= 1;
                if depth == 0 {
                    j += 1;
                    break;
                }
            }
            b'(' | b'[' | b'{' => match bracket_end(mb, j, end) {
                Some(close) => {
                    j = close + 1;
                    continue;
                }
                None => return Scan::Skip(end),
            },
            _ => {}
        }
        j += 1;
    }
    // Recurse on what follows the template parameter list.
    let after = skip_spaces(mb, j, end);
    match item_head(mb, after, end) {
        Scan::Decl(mut h) => {
            // Keep the template's end as-is.
            h.extras.push(("template", "true".to_owned()));
            Scan::Decl(h)
        }
        s => s,
    }
}

/// Classify a top-level declaration as a function or not.
///
/// A function has `name(...)` at depth 0, followed by `{...}` (definition),
/// `;` (prototype), or `: initializer_list {...}`. If we hit `;` or `=` before
/// any `(`, it is a variable declaration and we return `None`.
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
                    Some(b':') => {
                        // constructor initializer list: `Foo() : x(1) { … }`
                        let semi = find_body_open_or_semi(mb, after + 1, end);
                        if mb.get(semi) == Some(&b'{') {
                            let bc = bracket_end(mb, semi, end)?;
                            return Some(make_function_head(mb, p, i, bc + 1, end));
                        }
                        if mb.get(semi) == Some(&b';') {
                            return Some(make_function_head(mb, p, i, semi + 1, end));
                        }
                        return None;
                    }
                    _ => {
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
                                b'(' | b'[' => match bracket_end(mb, j, end) {
                                    Some(c) => {
                                        j = c + 1;
                                        continue;
                                    }
                                    None => return None,
                                },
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
        body: None,
        end: term.min(end),
        extras: Vec::new(),
    }
}

/// Extract the function/method name: the identifier just before `(`.
///
/// Strips the class-qualifier (`Foo::bar` → `bar`) so methods are labelled by
/// their own name, the key a reader looks up.
fn ident_before_paren(mb: &[u8], start: usize, paren: usize) -> String {
    let mut j = paren;
    while j > start && mb[j - 1].is_ascii_whitespace() {
        j -= 1;
    }
    let end = j;
    while j > start && is_ident_byte(mb[j - 1]) {
        j -= 1;
    }
    let mut name = String::from_utf8_lossy(&mb[j..end]).into_owned();
    // Strip class qualifier: `Foo::bar` → `bar`.
    if let Some(pos) = name.rfind("::") {
        name = name[pos + 2..].to_owned();
    }
    name
}

/// Find the first `{` or `;` at bracket depth 0.
fn find_body_open_or_semi(mb: &[u8], p: usize, end: usize) -> usize {
    let mut i = p;
    while i < end {
        match mb[i] {
            b'(' | b'[' => match bracket_end(mb, i, end) {
                Some(close) => {
                    i = close + 1;
                    continue;
                }
                None => return end,
            },
            b';' | b'{' => return i,
            _ => i += 1,
        }
    }
    end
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

fn at_line_start(mb: &[u8], p: usize) -> bool {
    let mut j = p;
    while j > 0 && matches!(mb[j - 1], b' ' | b'\t') {
        j -= 1;
    }
    j == 0 || mb[j - 1] == b'\n'
}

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
