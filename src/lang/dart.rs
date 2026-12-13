//! Dart source summarizer.
//!
//! ## What it reports
//!
//! | construct | kind | label |
//! | --- | --- | --- |
//! | `import '…';` / `export '…';` (grouped) | `import` | the paths |
//! | `library foo;` / `part '…';` | `import` | the paths |
//! | `class Foo { … }` | `class` | `Foo` |
//! | `abstract class Foo { … }` | `class` | `Foo` |
//! | `enum Foo { … }` | `enum` | `Foo` |
//! | `typedef Foo = …;` | `type` | `Foo` |
//! | `void foo(…) { … }` (top-level) | `function` | `foo` |
//! | methods inside a class | `method` | `foo` |
//! | fields inside a class | `const` | `name` |
//!
//! Members of a type nest one level under their enclosing type. Function bodies
//! stay opaque.
//!
//! ## Why a scanner
//!
//! The same reason as every other summarizer here: a Dart analyzer needs the
//! full package configuration and rejects files mid-edit. A scanner walks the
//! masked text, finding balanced `{...}` bodies and `;`-terminated declarations.
//!
//! ## Masking
//!
//! [`Mask::c_family`] handles `//` and `/* */` comments and `"..."` / `'...'`
//! string literals, which are exactly what Dart uses.

use crate::item::{Item, ItemKind};
use crate::scan::{collapse, truncate, Mask};
use crate::source::{Source, Span};
use crate::summarize::{Summarize, SummaryOptions};
use crate::Summary;

pub struct Dart;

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

impl Summarize for Dart {
    fn name(&self) -> &'static str {
        "dart"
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
            let line_end = source.line_end(item.last_line).min(len);
            if item.span.end < line_end {
                item.span.end = line_end;
            }
            items.push(item);
        }

        let mut summary = Summary::new(source, self.name(), items)
            .with_metadata("language", "dart")
            .with_metadata("imports", import_count.to_string());
        if summary.items.is_empty() {
            summary = summary.with_metadata("empty", "true");
        }
        summary
    }
}

/// Walk `[start, end)` as a sequence of items and report the declarations among
/// them. Type bodies are descended into to report their members; function bodies
/// stay opaque.
fn collect_region(mb: &[u8], src: &[u8], start: usize, end: usize, depth: u16) -> Vec<Decl> {
    let mut out: Vec<Decl> = Vec::new();
    let mut i = start;

    while i < end {
        let p = skip_trivia(mb, i, end);
        if p >= end {
            break;
        }
        if matches!(mb[p], b';' | b'}' | b',' | b'@') {
            i = p + 1;
            continue;
        }

        // Skip annotations: @Foo, @Foo(...).
        if mb[p] == b'@' {
            i = skip_annotation(mb, p, end);
            continue;
        }

        let head = match item_head(mb, src, p, end, depth) {
            Scan::Decl(h) => h,
            Scan::Skip(resume) => {
                i = resume.max(p + 1);
                continue;
            }
        };

        let span_start = line_start(mb, p);
        let span = Span::new(span_start, head.end.max(span_start));

        // Descend into class and enum bodies to report their members.
        if matches!(head.kind, ItemKind::Class | ItemKind::Enum) {
            if let Some(open) = head.body {
                if let Some(close) = bracket_end(mb, open, end) {
                    out.extend(collect_region(mb, src, open + 1, close, depth + 1));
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

/// Skip an annotation (`@Foo`, `@Foo(...)`) and return where to resume.
fn skip_annotation(mb: &[u8], p: usize, end: usize) -> usize {
    let mut j = p + 1;
    // Skip the annotation name (may be dotted: @meta.Override).
    while j < end && (is_ident_byte(mb[j]) || mb[j] == b'.') {
        j += 1;
    }
    // Skip optional argument list `(...)`.
    let w = skip_spaces(mb, j, end);
    if mb.get(w) == Some(&b'(') {
        match bracket_end(mb, w, end) {
            Some(close) => return skip_spaces(mb, close + 1, end),
            None => return end,
        }
    }
    w
}

/// Parse the item whose modifiers start at `p`.
fn item_head(mb: &[u8], src: &[u8], p: usize, end: usize, depth: u16) -> Scan {
    let mut q = p;

    // Skip modifiers: abstract, static, final, const, late, external, var,
    // covariant, factory, operator, get, set.
    loop {
        let word = word_at(mb, q, end);
        let after = q + word.len();
        match word {
            b"abstract" | b"static" | b"final" | b"const" | b"late" | b"external"
            | b"var" | b"covariant" | b"factory" | b"operator" | b"get" | b"set" => {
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

    match kw {
        b"import" | b"export" | b"part" | b"library" => {
            let semi = find_semi(mb, after_kw, end);
            // For import/export/part the path is in a string literal (blanked
            // in `mb`), so read from the original source.
            let path = if matches!(kw, b"import" | b"export" | b"part") {
                let lit = extract_first_string(src, after_kw, semi);
                collapse(&lit)
            } else {
                // library foo; — bare name
                collapse(&String::from_utf8_lossy(&mb[after_kw..semi]))
            };
            Scan::Decl(Head {
                kind: ItemKind::Import,
                label: truncate(&path, LABEL_LIMIT),
                body: None,
                end: (semi + 1).min(end),
                extras: Vec::new(),
            })
        }
        b"class" => handle_type(mb, after_kw, end, ItemKind::Class),
        b"enum" => handle_type(mb, after_kw, end, ItemKind::Enum),
        b"typedef" => handle_typedef(mb, after_kw, end),
        b"void" | b"int" | b"double" | b"bool" | b"String" | b"dynamic" | b"Object"
        | b"List" | b"Map" | b"Set" | b"Future" | b"Stream" => {
            classify_decl(mb, p, end, depth)
        }
        _ => {
            // Could be a function, method, or field with a custom return type.
            classify_decl(mb, p, end, depth)
        }
    }
}

/// Handle a class or enum type declaration.
fn handle_type(mb: &[u8], after_kw: usize, end: usize, kind: ItemKind) -> Scan {
    let (name, after) = take_ident(mb, after_kw, end);
    // Skip generic parameters `<...>` and `extends`/`with`/`implements` /
    // `on` clauses up to `{`.
    let mut j = skip_spaces(mb, after, end);
    if mb.get(j) == Some(&b'<') {
        j = match angle_bracket_end(mb, j, end) {
            Some(c) => skip_spaces(mb, c + 1, end),
            None => return Scan::Skip(end),
        };
    }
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

/// Handle `typedef Foo = …;` or `typedef Foo(…) = …;`.
fn handle_typedef(mb: &[u8], after_kw: usize, end: usize) -> Scan {
    let semi = find_semi_skipping_braces(mb, after_kw, end);
    // The typedef name is the first identifier after `typedef`.
    let (name, _) = take_ident(mb, after_kw, end);
    Scan::Decl(Head {
        kind: ItemKind::TypeDecl,
        label: if name.is_empty() {
            "<typedef>".to_owned()
        } else {
            truncate(&name, LABEL_LIMIT)
        },
        body: None,
        end: (semi + 1).min(end),
        extras: Vec::new(),
    })
}

/// Classify a declaration as a function, method, or field.
///
/// A function/method has `name(...)` followed by `{...}`, `;`, or `=> …;`.
/// A field has `name = …;`, `name;`, or `name, name;`.
fn classify_decl(mb: &[u8], p: usize, end: usize, depth: u16) -> Scan {
    let mut i = p;
    while i < end {
        match mb[i] {
            b'(' => {
                let close = match bracket_end(mb, i, end) {
                    Some(c) => c,
                    None => return Scan::Skip(end),
                };
                let after = skip_spaces(mb, close + 1, end);
                // Skip optional return type: `async`, `sync*`, `async*`.
                let mut j = skip_async(mb, after, end);
                // Optional `=>` expression body or `{...}` block body or `;`.
                let body_end = match mb.get(j) {
                    Some(b'{') => match bracket_end(mb, j, end) {
                        Some(c) => (c + 1).min(end),
                        None => end,
                    },
                    Some(b';') => (j + 1).min(end),
                    _ => {
                        // `=> expr;` — find the `;`.
                        let semi = find_semi(mb, j, end);
                        (semi + 1).min(end)
                    }
                };
                let name = ident_before_paren(mb, p, i);
                let kind = if depth > 0 {
                    ItemKind::Method
                } else {
                    ItemKind::Function
                };
                return Scan::Decl(Head {
                    kind,
                    label: if name.is_empty() {
                        format!("<{}>", kind.as_str())
                    } else {
                        truncate(&name, LABEL_LIMIT)
                    },
                    body: None,
                    end: body_end,
                    extras: Vec::new(),
                });
            }
            b';' | b'=' => {
                // A field declaration.
                let name = field_label(mb, p, i);
                let label = if name.is_empty() {
                    "<field>".to_owned()
                } else {
                    truncate(&name, LABEL_LIMIT)
                };
                let semi = find_semi(mb, i, end);
                return Scan::Decl(Head {
                    kind: ItemKind::Variable,
                    label,
                    body: None,
                    end: (semi + 1).min(end),
                    extras: Vec::new(),
                });
            }
            b'[' | b'<' => match bracket_end_or_angle(mb, i, end) {
                Some(close) => {
                    i = close + 1;
                    continue;
                }
                None => return Scan::Skip(end),
            },
            b'{' => return Scan::Skip(skip_item(mb, i, end)),
            _ => i += 1,
        }
    }
    Scan::Skip(skip_item(mb, p, end))
}

/// Skip `async`, `sync*`, `async*` modifiers after the parameter list.
fn skip_async(mb: &[u8], p: usize, end: usize) -> usize {
    let q = skip_spaces(mb, p, end);
    let word = word_at(mb, q, end);
    if word == b"async" || word == b"sync" {
        let after = q + word.len();
        // Optional `*`.
        let r = skip_spaces(mb, after, end);
        if mb.get(r) == Some(&b'*') {
            return skip_spaces(mb, r + 1, end);
        }
        return r;
    }
    q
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

/// Extract the field name: the last identifier before `=` or `;`.
fn field_label(mb: &[u8], start: usize, term: usize) -> String {
    let mut j = term;
    while j > start && mb[j - 1].is_ascii_whitespace() {
        j -= 1;
    }
    // If `=`, back up past it.
    while j > start && mb[j - 1] != b'=' && !is_ident_byte(mb[j - 1]) {
        j -= 1;
    }
    if j > start && mb[j - 1] == b'=' {
        j -= 1;
        while j > start && mb[j - 1].is_ascii_whitespace() {
            j -= 1;
        }
    }
    let end = j;
    while j > start && is_ident_byte(mb[j - 1]) {
        j -= 1;
    }
    String::from_utf8_lossy(&mb[j..end]).into_owned()
}

// ---- utilities ----

/// Extract the first `"..."` or `'...'` string literal from
/// `src[start..end)`, without quotes.
fn extract_first_string(src: &[u8], start: usize, end: usize) -> String {
    let mut i = start;
    while i < end {
        if src[i] == b'"' || src[i] == b'\'' {
            let quote = src[i];
            let s = i + 1;
            i += 1;
            while i < end && src[i] != quote {
                if src[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            return String::from_utf8_lossy(&src[s..i.min(end)]).into_owned();
        }
        i += 1;
    }
    String::new()
}

/// End offset of an angle-bracket group starting at `open`.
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

/// Like [`bracket_end`] but also handles `<` / `>`.
fn bracket_end_or_angle(mb: &[u8], open: usize, end: usize) -> Option<usize> {
    match mb.get(open) {
        Some(b'<') => angle_bracket_end(mb, open, end),
        _ => bracket_end(mb, open, end),
    }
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

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$' || b >= 0x80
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

#[cfg(test)]
mod tests {
    use super::*;

    fn summarize(src: &str) -> Summary {
        let source = Source::from_text(src);
        Dart.summarize(&source, &SummaryOptions::default())
    }

    fn labels(src: &str) -> Vec<(String, String)> {
        summarize(src)
            .items
            .into_iter()
            .map(|i| (i.kind.as_str().to_owned(), i.label))
            .collect()
    }

    #[test]
    fn imports() {
        let src = "import 'dart:async';\nimport 'package:flutter/material.dart';\n\nvoid main() {}\n";
        let got = labels(src);
        assert_eq!(got[0].0, "import");
        assert!(got[0].1.contains("dart:async"));
        assert!(got[0].1.contains("flutter"));
    }

    #[test]
    fn class_and_methods() {
        let src = "class Foo {\n  int x;\n\n  void bar() {\n    print('hi');\n  }\n\n  int baz() => 42;\n}\n";
        let summary = summarize(src);
        assert!(summary.items.iter().any(|i| i.kind == ItemKind::Class && i.label == "Foo"));
        let methods: Vec<_> = summary
            .items
            .iter()
            .filter(|i| i.kind == ItemKind::Method)
            .collect();
        assert_eq!(methods.len(), 2);
        assert_eq!(methods[0].label, "bar");
        assert_eq!(methods[1].label, "baz");
        assert_eq!(methods[0].depth, 1);
    }

    #[test]
    fn abstract_class() {
        let got = labels("abstract class Shape {\n  double area();\n}\n");
        assert!(got.iter().any(|(k, l)| k == "class" && l == "Shape"), "{got:?}");
    }

    #[test]
    fn enum_declaration() {
        let got = labels("enum Color { red, green, blue }\n");
        assert!(got.iter().any(|(k, l)| k == "enum" && l == "Color"), "{got:?}");
    }

    #[test]
    fn typedef_declaration() {
        let got = labels("typedef IntList = List<int>;\n");
        assert!(got.iter().any(|(k, l)| k == "type" && l == "IntList"), "{got:?}");
    }

    #[test]
    fn top_level_function() {
        let got = labels("int add(int a, int b) {\n  return a + b;\n}\n");
        assert!(got.iter().any(|(k, l)| k == "function" && l == "add"), "{got:?}");
    }

    #[test]
    fn arrow_function() {
        let got = labels("int double(int x) => x * 2;\n");
        assert!(got.iter().any(|(k, l)| k == "function" && l == "double"), "{got:?}");
    }

    #[test]
    fn masked_comments_produce_no_items() {
        let src = "// class Fake {}\n/* class AlsoFake {} */\nclass Real {}\n";
        let got = labels(src);
        assert!(got.iter().all(|(_, l)| l != "Fake" && l != "AlsoFake"), "{got:?}");
        assert!(got.iter().any(|(_, l)| l == "Real"), "{got:?}");
    }

    #[test]
    fn masked_strings_produce_no_items() {
        let src = "class Foo {\n  String s = 'class Fake {}';\n}\n";
        let got = labels(src);
        assert!(got.iter().all(|(_, l)| l != "Fake"), "{got:?}");
    }
}
