//! C# source summarizer.
//!
//! ## What it reports
//!
//! | construct | kind | label |
//! | --- | --- | --- |
//! | `using …;` (grouped) | `import` | the paths |
//! | `namespace Foo { … }` / `namespace Foo;` | `namespace` | `Foo` |
//! | `class Foo { … }` | `class` | `Foo` |
//! | `interface Foo { … }` | `interface` | `Foo` |
//! | `enum Foo { … }` | `enum` | `Foo` |
//! | `struct Foo { … }` | `struct` | `Foo` |
//! | `delegate … Foo(…);` | `type` | `Foo` |
//! | `ret Foo(…) { … }` (top-level) | `function` | `Foo` |
//! | methods inside a type | `method` | `Foo` |
//! | `ret Prop { get; set; }` | `property` | `Prop` |
//!
//! Members of a type nest one level under their enclosing type. Function bodies
//! stay opaque.

use crate::item::{Item, ItemKind};
use crate::scan::{collapse, truncate, Mask};
use crate::source::{Source, Span};
use crate::summarize::{Summarize, SummaryOptions};
use crate::Summary;

pub struct CSharp;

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
    body: Option<usize>,
    end: usize,
    extras: Vec<(&'static str, String)>,
}

enum Scan {
    Decl(Head),
    Skip(usize),
}

impl Summarize for CSharp {
    fn name(&self) -> &'static str {
        "csharp"
    }

    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary {
        let mask = Mask::c_family(source.text());
        let mb = mask.masked().as_bytes();
        let mut decls = collect_region(mb, 0, mb.len(), 0);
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
            .with_metadata("language", "csharp")
            .with_metadata("imports", import_count.to_string());
        if summary.items.is_empty() {
            summary = summary.with_metadata("empty", "true");
        }
        summary
    }
}

/// Walk `[start, end)` as a sequence of items and report the declarations among
/// them. Type bodies are descended into to report their members; method bodies
/// stay opaque.
fn collect_region(mb: &[u8], start: usize, end: usize, depth: u16) -> Vec<Decl> {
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

        let head = match item_head(mb, p, end) {
            Scan::Decl(h) => h,
            Scan::Skip(resume) => {
                i = resume.max(p + 1);
                continue;
            }
        };

        let span_start = line_start(mb, p);
        let span = Span::new(span_start, head.end.max(span_start));

        // Descend into type and namespace bodies to report their members.
        if matches!(
            head.kind,
            ItemKind::Class
                | ItemKind::Interface
                | ItemKind::Enum
                | ItemKind::Struct
                | ItemKind::Namespace
        ) {
            if let Some(open) = head.body {
                if let Some(close) = bracket_end(mb, open, end) {
                    out.extend(collect_region(mb, open + 1, close, depth + 1));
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

/// Parse the item whose modifiers start at `p`.
fn item_head(mb: &[u8], p: usize, end: usize) -> Scan {
    let mut q = p;
    let mut first_attr: Option<usize> = None;

    // Skip attributes: [Foo], [Foo(...)], [Foo(bar, baz)].
    loop {
        let w = skip_spaces(mb, q, end);
        if w < end && mb[w] == b'[' {
            first_attr.get_or_insert(w);
            match bracket_end(mb, w, end) {
                Some(close) => {
                    q = close + 1;
                    continue;
                }
                None => return Scan::Skip(end),
            }
        }
        q = w;
        break;
    }

    // Skip C# modifiers.
    loop {
        let word = word_at(mb, q, end);
        let after = q + word.len();
        match word {
            b"public" | b"private" | b"protected" | b"internal" | b"static"
            | b"readonly" | b"abstract" | b"sealed" | b"virtual" | b"override"
            | b"async" | b"partial" | b"const" | b"volatile" | b"extern"
            | b"unsafe" | b"new" | b"ref" | b"out" | b"in" | b"params"
            | b"void" | b"int" | b"long" | b"short" | b"byte" | b"sbyte"
            | b"uint" | b"ulong" | b"ushort" | b"float" | b"double" | b"decimal"
            | b"bool" | b"char" | b"string" | b"object" | b"var" | b"dynamic"
            | b"nint" | b"nuint" => {
                q = skip_spaces(mb, after, end);
            }
            _ => break,
        }
        q = skip_spaces(mb, q, end);
    }

    let kw = word_at(mb, q, end);
    if kw.is_empty() {
        return Scan::Skip(skip_item(mb, q, end));
    }
    let after_kw = q + kw.len();
    let _ = first_attr;

    match kw {
        b"using" => {
            let semi = find_semi(mb, after_kw, end);
            let path = collapse(&String::from_utf8_lossy(&mb[after_kw..semi]));
            Scan::Decl(Head {
                kind: ItemKind::Import,
                label: truncate(&path, LABEL_LIMIT),
                body: None,
                end: (semi + 1).min(end),
                extras: Vec::new(),
            })
        }
        b"namespace" => handle_namespace(mb, after_kw, end),
        b"class" => handle_type(mb, after_kw, end, ItemKind::Class),
        b"interface" => handle_type(mb, after_kw, end, ItemKind::Interface),
        b"enum" => handle_type(mb, after_kw, end, ItemKind::Enum),
        b"struct" => handle_type(mb, after_kw, end, ItemKind::Struct),
        b"delegate" => handle_delegate(mb, after_kw, end),
        _ => {
            // Could be a method, property, or field.
            match classify_member(mb, q, end) {
                Some(head) => Scan::Decl(head),
                None => Scan::Skip(skip_item(mb, q, end)),
            }
        }
    }
}

/// Handle a class/interface/enum/struct type declaration.
fn handle_type(mb: &[u8], after_kw: usize, end: usize, kind: ItemKind) -> Scan {
    let (name, after) = take_ident(mb, after_kw, end);
    // Skip generic parameters `<...>`, base lists, and constraints up to `{`
    // or `;`.
    let mut j = skip_spaces(mb, after, end);
    // Generic parameters.
    if mb.get(j) == Some(&b'<') {
        j = match angle_bracket_end(mb, j, end) {
            Some(c) => skip_spaces(mb, c + 1, end),
            None => return Scan::Skip(end),
        };
    }
    // Skip to `{` or `;`.
    while j < end && mb[j] != b'{' && mb[j] != b';' {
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
        let label = if name.is_empty() {
            format!("<{}>", kind.as_str())
        } else {
            name
        };
        Scan::Decl(Head {
            kind,
            label,
            body: Some(j),
            end: (close + 1).min(end),
            extras: Vec::new(),
        })
    } else if mb.get(j) == Some(&b';') {
        // Forward declaration / partial type without body — report without body.
        let label = if name.is_empty() {
            format!("<{}>", kind.as_str())
        } else {
            name
        };
        Scan::Decl(Head {
            kind,
            label,
            body: None,
            end: (j + 1).min(end),
            extras: Vec::new(),
        })
    } else {
        Scan::Skip(skip_item(mb, after_kw, end))
    }
}

/// Handle `namespace Foo { … }` or `namespace Foo;`.
fn handle_namespace(mb: &[u8], after_kw: usize, end: usize) -> Scan {
    // The name may be dotted: `namespace Foo.Bar.Baz { … }`.
    let name_start = skip_spaces(mb, after_kw, end);
    let mut j = name_start;
    while j < end && (is_ident_byte(mb[j]) || mb[j] == b'.') {
        j += 1;
    }
    let name = String::from_utf8_lossy(&mb[name_start..j])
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
            end: (close + 1).min(end),
            extras: Vec::new(),
        })
    } else if mb.get(q) == Some(&b';') {
        // File-scoped namespace: `namespace Foo;`
        let label = if name.is_empty() {
            "<namespace>".to_owned()
        } else {
            collapse(&name)
        };
        Scan::Decl(Head {
            kind: ItemKind::Namespace,
            label: truncate(&label, LABEL_LIMIT),
            body: None,
            end: (q + 1).min(end),
            extras: Vec::new(),
        })
    } else {
        Scan::Skip(skip_item(mb, after_kw, end))
    }
}

/// Handle `delegate … Foo(…);`.
fn handle_delegate(mb: &[u8], after_kw: usize, end: usize) -> Scan {
    let semi = find_semi_skipping_braces(mb, after_kw, end);
    // The delegate name is the identifier just before `(`.
    // Find the first `(` before `semi`.
    let mut paren = end;
    let mut i = after_kw;
    while i < semi {
        match mb[i] {
            b'(' => {
                paren = i;
                break;
            }
            b'<' => match angle_bracket_end(mb, i, semi) {
                Some(c) => {
                    i = c + 1;
                    continue;
                }
                None => break,
            },
            _ => i += 1,
        }
    }
    let name = if paren < semi {
        ident_before_paren(mb, after_kw, paren)
    } else {
        last_ident_before(mb, after_kw, semi)
    };
    Scan::Decl(Head {
        kind: ItemKind::TypeDecl,
        label: if name.is_empty() {
            "<delegate>".to_owned()
        } else {
            truncate(&name, LABEL_LIMIT)
        },
        body: None,
        end: (semi + 1).min(end),
        extras: Vec::new(),
    })
}

/// Classify a member as a method, property, or skip it.
///
/// A method has `name(...)` followed by `{...}` or `;`. A property has
/// `name { get; set; }`. Both use `name` as their label.
fn classify_member(mb: &[u8], p: usize, end: usize) -> Option<Head> {
    let mut i = p;
    while i < end {
        match mb[i] {
            b'{' => {
                // A property: `name { get; set; }`.
                let close = bracket_end(mb, i, end)?;
                let name = ident_before_brace(mb, p, i);
                return Some(Head {
                    kind: ItemKind::Variable,
                    label: if name.is_empty() {
                        "<property>".to_owned()
                    } else {
                        truncate(&name, LABEL_LIMIT)
                    },
                    body: None,
                    end: (close + 1).min(end),
                    extras: vec![],
                });
            }
            b';' => return None,
            b'=' => return None,
            b'(' => {
                let close = bracket_end(mb, i, end)?;
                let after = skip_spaces(mb, close + 1, end);
                match mb.get(after) {
                    Some(b'{') => {
                        let bc = bracket_end(mb, after, end)?;
                        return Some(make_method_head(mb, p, i, bc + 1, end));
                    }
                    Some(b';') => {
                        return Some(make_method_head(mb, p, i, after + 1, end));
                    }
                    _ => {
                        let mut j = after;
                        while j < end {
                            match mb[j] {
                                b'{' => {
                                    let bc = bracket_end(mb, j, end)?;
                                    return Some(make_method_head(mb, p, i, bc + 1, end));
                                }
                                b';' => {
                                    return Some(make_method_head(mb, p, i, j + 1, end));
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
            b'<' => match angle_bracket_end(mb, i, end) {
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

fn make_method_head(mb: &[u8], start: usize, paren: usize, term: usize, end: usize) -> Head {
    let name = ident_before_paren(mb, start, paren);
    Head {
        kind: ItemKind::Method,
        label: if name.is_empty() {
            "<method>".to_owned()
        } else {
            truncate(&name, LABEL_LIMIT)
        },
        body: None,
        end: term.min(end),
        extras: Vec::new(),
    }
}

/// Extract the identifier just before `(`.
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

/// Extract the identifier just before `{`.
fn ident_before_brace(mb: &[u8], start: usize, brace: usize) -> String {
    let mut j = brace;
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

/// End offset of an angle-bracket group starting at `open`.
///
/// C# generic parameters use `<...>`, which the bracket matcher does not
/// handle. `>>` closes two levels at once in older C#, but we treat each `>`
/// as closing one level for simplicity.
fn angle_bracket_end(mb: &[u8], open: usize, end: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut i = open;
    while i < end {
        match mb[i] {
            b'<' => depth += 1,
            b'>' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            b'(' | b'[' | b'{' => match bracket_end(mb, i, end) {
                Some(close) => {
                    i = close + 1;
                    continue;
                }
                None => return None,
            },
            _ => {}
        }
        i += 1;
    }
    None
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
