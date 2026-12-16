//! PHP source summarizer.
//!
//! ## What it reports
//!
//! | construct | kind | label |
//! | --- | --- | --- |
//! | `namespace Foo\Bar;` | `namespace` | `Foo\Bar` |
//! | `use Foo\Bar;` (grouped) | `import` | the paths |
//! | `class Foo { … }` | `class` | `Foo` |
//! | `interface Foo { … }` | `interface` | `Foo` |
//! | `trait Foo { … }` | `trait` | `Foo` |
//! | `enum Foo { … }` / `enum Foo: string { … }` | `enum` | `Foo` |
//! | `function foo(…) { … }` | `function` | `foo` |
//! | `function foo(…);` (abstract) | `function` | `foo` |
//! | methods inside a class | `method` | `foo` |
//!
//! Members of a type nest one level under their enclosing type. Function bodies
//! stay opaque.
//!
//! ## Why a scanner
//!
//! The same reason as every other summarizer here: a PHP parser needs the full
//! runtime environment and rejects files mid-edit. A scanner walks the masked
//! text, finding balanced `{...}` bodies and `;`-terminated declarations.
//!
//! ## Masking
//!
//! [`Mask::c_family`] handles `//` and `/* */` comments and `"..."` strings,
//! which PHP uses alongside `#` comments and heredoc. The `#` line comment is
//! not masked by `c_family`, but in practice a `#` at the start of a line inside
//! PHP code is rare outside comments; a declaration keyword after `#` would be
//! skipped by the scanner because `#` is not an identifier start, so the worst
//! case is a missed declaration inside a `#` comment, never a false positive.

use crate::item::{Item, ItemKind};
use crate::scan::{collapse, truncate, Mask};
use crate::source::{Source, Span};
use crate::summarize::{Summarize, SummaryOptions};
use crate::Summary;

pub struct Php;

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
}

enum Scan {
    Decl(Head),
    Skip(usize),
}

impl Summarize for Php {
    fn name(&self) -> &'static str {
        "php"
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
            let line_end = source.line_end(item.last_line).min(len);
            if item.span.end < line_end {
                item.span.end = line_end;
            }
            items.push(item);
        }

        let mut summary = Summary::new(source, self.name(), items)
            .with_metadata("language", "php")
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
fn collect_region(mb: &[u8], start: usize, end: usize, depth: u16) -> Vec<Decl> {
    let mut out: Vec<Decl> = Vec::new();
    let mut i = start;

    while i < end {
        let p = skip_trivia(mb, i, end);
        if p >= end {
            break;
        }
        // PHP open tag: `<?php` or `<?=` — skip as a whole token so the `php`
        // word is never read as a declaration.
        if mb[p] == b'<' && p + 1 < end && mb[p + 1] == b'?' {
            let mut j = p + 2;
            while j < end && !mb[j].is_ascii_whitespace() {
                j += 1;
            }
            i = j;
            continue;
        }
        // PHP close tag: `?>`
        if mb[p] == b'?' && p + 1 < end && mb[p + 1] == b'>' {
            i = p + 2;
            continue;
        }
        if matches!(mb[p], b';' | b'}') {
            i = p + 1;
            continue;
        }

        let head = match item_head(mb, p, end, depth) {
            Scan::Decl(h) => h,
            Scan::Skip(resume) => {
                i = resume.max(p + 1);
                continue;
            }
        };

        let span_start = line_start(mb, p);
        let span = Span::new(span_start, head.end.max(span_start));

        // Descend into type bodies to report their members.
        if matches!(
            head.kind,
            ItemKind::Class | ItemKind::Interface | ItemKind::Enum | ItemKind::Trait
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
            extras: Vec::new(),
        });
        i = head.end.max(p + 1);
    }
    out
}

/// Parse the item whose modifiers start at `p`.
fn item_head(mb: &[u8], p: usize, end: usize, depth: u16) -> Scan {
    let mut q = p;

    // Skip PHP attributes: #[Foo], #[Foo(...)].
    loop {
        let w = skip_spaces(mb, q, end);
        if w + 1 < end && mb[w] == b'#' && mb[w + 1] == b'[' {
            match bracket_end(mb, w + 1, end) {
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

    // Skip modifiers: public, private, protected, static, final, abstract,
    // readonly, var.
    loop {
        let word = word_at(mb, q, end);
        let after = q + word.len();
        match word {
            b"public" | b"private" | b"protected" | b"static" | b"final"
            | b"abstract" | b"readonly" | b"var" => {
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
        b"namespace" => {
            // namespace Foo\Bar;  or  namespace Foo\Bar { ... }
            let mut j = skip_spaces(mb, after_kw, end);
            while j < end && (is_ident_byte(mb[j]) || mb[j] == b'\\') {
                j += 1;
            }
            let name = collapse(&String::from_utf8_lossy(&mb[after_kw..j]));
            let r = skip_spaces(mb, j, end);
            if mb.get(r) == Some(&b'{') {
                let close = bracket_end(mb, r, end).unwrap_or(end.saturating_sub(1));
                Scan::Decl(Head {
                    kind: ItemKind::Namespace,
                    label: if name.is_empty() {
                        "<namespace>".to_owned()
                    } else {
                        truncate(&name, LABEL_LIMIT)
                    },
                    body: Some(r),
                    end: (close + 1).min(end),
                })
            } else {
                let semi = find_semi(mb, j, end);
                Scan::Decl(Head {
                    kind: ItemKind::Namespace,
                    label: if name.is_empty() {
                        "<namespace>".to_owned()
                    } else {
                        truncate(&name, LABEL_LIMIT)
                    },
                    body: None,
                    end: (semi + 1).min(end),
                })
            }
        }
        b"use" => {
            let semi = find_semi(mb, after_kw, end);
            let path = collapse(&String::from_utf8_lossy(&mb[after_kw..semi]));
            Scan::Decl(Head {
                kind: ItemKind::Import,
                label: truncate(&path, LABEL_LIMIT),
                body: None,
                end: (semi + 1).min(end),
            })
        }
        b"class" => handle_type(mb, after_kw, end, ItemKind::Class),
        b"interface" => handle_type(mb, after_kw, end, ItemKind::Interface),
        b"trait" => handle_type(mb, after_kw, end, ItemKind::Trait),
        b"enum" => handle_type(mb, after_kw, end, ItemKind::Enum),
        b"function" => {
            let kind = if depth > 0 { ItemKind::Method } else { ItemKind::Function };
            handle_function(mb, after_kw, end, kind)
        }
        _ => {
            // A method inside a class: `function foo()` or `foo(…) { … }`.
            // Also typed properties: `Type $name;`
            match classify_member(mb, q, end) {
                Some(head) => Scan::Decl(head),
                None => Scan::Skip(skip_item(mb, q, end)),
            }
        }
    }
}

/// Handle a class/interface/trait/enum type declaration.
fn handle_type(mb: &[u8], after_kw: usize, end: usize, kind: ItemKind) -> Scan {
    let (name, after) = take_ident(mb, after_kw, end);
    // Skip to `{` or `;`.
    let mut j = skip_spaces(mb, after, end);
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
        })
    } else {
        Scan::Skip(skip_item(mb, after_kw, end))
    }
}

/// Handle a `function foo(…)` declaration.
fn handle_function(
    mb: &[u8],
    after_kw: usize,
    end: usize,
    top_kind: ItemKind,
) -> Scan {
    let q = skip_spaces(mb, after_kw, end);
    let (name, after_name) = take_ident(mb, q, end);
    // Find the parameter list `(`.
    let r = skip_spaces(mb, after_name, end);
    if mb.get(r) != Some(&b'(') {
        return Scan::Skip(skip_item(mb, after_kw, end));
    }
    let close = match bracket_end(mb, r, end) {
        Some(c) => c,
        None => return Scan::Skip(end),
    };
    let after_params = skip_spaces(mb, close + 1, end);
    // Optional return type: `: Type`
    let mut j = after_params;
    if mb.get(j) == Some(&b':') {
        j = skip_spaces(mb, j + 1, end);
        // Skip the type — may be `?Type`, `Type`, `Foo\Bar`, `array`, etc.
        while j < end && (is_ident_byte(mb[j]) || mb[j] == b'\\' || mb[j] == b'?') {
            j += 1;
        }
        j = skip_spaces(mb, j, end);
    }
    let body_end = match mb.get(j) {
        Some(b'{') => match bracket_end(mb, j, end) {
            Some(c) => (c + 1).min(end),
            None => end,
        },
        Some(b';') => (j + 1).min(end),
        _ => find_semi(mb, j, end) + 1,
    };
    Scan::Decl(Head {
        kind: top_kind,
        label: if name.is_empty() {
            format!("<{}>", top_kind.as_str())
        } else {
            truncate(&name, LABEL_LIMIT)
        },
        body: None,
        end: body_end,
    })
}

/// Classify a member declaration as a method or skip it.
///
/// A method has `name(...)` followed by `{...}` or `;`. A property has
/// `$name = ...;` or `$name;`.
fn classify_member(mb: &[u8], p: usize, end: usize) -> Option<Head> {
    let mut i = p;
    while i < end {
        match mb[i] {
            b'(' => {
                let close = bracket_end(mb, i, end)?;
                let after = skip_spaces(mb, close + 1, end);
                // Skip optional return type `: Type`.
                let mut j = after;
                if mb.get(j) == Some(&b':') {
                    j = skip_spaces(mb, j + 1, end);
                    while j < end && (is_ident_byte(mb[j]) || mb[j] == b'\\' || mb[j] == b'?') {
                        j += 1;
                    }
                    j = skip_spaces(mb, j, end);
                }
                let body_end = match mb.get(j) {
                    Some(b'{') => match bracket_end(mb, j, end) {
                        Some(c) => (c + 1).min(end),
                        None => end,
                    },
                    Some(b';') => (j + 1).min(end),
                    _ => find_semi(mb, j, end) + 1,
                };
                let name = ident_before_paren(mb, p, i);
                return Some(Head {
                    kind: ItemKind::Method,
                    label: if name.is_empty() {
                        "<method>".to_owned()
                    } else {
                        truncate(&name, LABEL_LIMIT)
                    },
                    body: None,
                    end: body_end,
                });
            }
            b';' | b'=' => return None,
            b'[' => match bracket_end(mb, i, end) {
                Some(close) => {
                    i = close + 1;
                    continue;
                }
                None => return None,
            },
            b'{' => return None,
            _ => i += 1,
        }
    }
    None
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

// ---- utilities ----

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

#[cfg(test)]
mod tests {
    use super::*;

    fn summarize(src: &str) -> Summary {
        let source = Source::from_text(src);
        Php.summarize(&source, &SummaryOptions::default())
    }

    fn labels(src: &str) -> Vec<(String, String)> {
        summarize(src)
            .items
            .into_iter()
            .map(|i| (i.kind.as_str().to_owned(), i.label))
            .collect()
    }

    #[test]
    fn namespace_and_use() {
        let src = "<?php\nnamespace App\\Models;\n\nuse App\\User;\nuse App\\Order;\n\nclass Foo {}\n";
        let got = labels(src);
        assert_eq!(got[0], ("namespace".to_owned(), "App\\Models".to_owned()));
        assert_eq!(got[1].0, "import");
        assert!(got[1].1.contains("User"));
        assert!(got[1].1.contains("Order"));
    }

    #[test]
    fn class_interface_trait_enum() {
        let src = "<?php\nclass Foo {}\ninterface Bar {}\ntrait Baz {}\nenum Color: string { case Red; }\n";
        let got = labels(src);
        assert!(got.iter().any(|(k, l)| k == "class" && l == "Foo"), "{got:?}");
        assert!(got.iter().any(|(k, l)| k == "interface" && l == "Bar"), "{got:?}");
        assert!(got.iter().any(|(k, l)| k == "trait" && l == "Baz"), "{got:?}");
        assert!(got.iter().any(|(k, l)| k == "enum" && l == "Color"), "{got:?}");
    }

    #[test]
    fn top_level_function() {
        let got = labels("<?php\nfunction add(int $a, int $b): int {\n  return $a + $b;\n}\n");
        assert!(
            got.iter().any(|(k, l)| k == "function" && l == "add"),
            "a top-level `function` is a function, not a method: {got:?}"
        );
    }

    #[test]
    fn methods_nest_inside_class() {
        let src = "<?php\nclass Foo {\n  public function bar() {}\n  private function baz(): void {}\n}\n";
        let summary = summarize(src);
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
    fn masked_comments_produce_no_items() {
        let src = "<?php\n// class Fake {}\n/* class AlsoFake {} */\nclass Real {}\n";
        let got = labels(src);
        assert!(got.iter().all(|(_, l)| l != "Fake" && l != "AlsoFake"), "{got:?}");
        assert!(got.iter().any(|(_, l)| l == "Real"), "{got:?}");
    }

    #[test]
    fn masked_strings_produce_no_items() {
        let src = "<?php\nclass Foo {\n  public string $ = \"class Fake {}\";\n}\n";
        let got = labels(src);
        assert!(got.iter().all(|(_, l)| l != "Fake"), "{got:?}");
    }
}
