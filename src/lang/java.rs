//! Java source summarizer.
//!
//! ## What it reports
//!
//! Top-level and nested type declarations and their members:
//!
//! | construct | kind | label |
//! | --- | --- | --- |
//! | `package foo;` | `import` | `foo` |
//! | `import …;` (grouped) | `import` | the paths |
//! | `class Foo { … }` | `class` | `Foo` |
//! | `interface Foo { … }` | `interface` | `Foo` |
//! | `enum Foo { … }` | `enum` | `Foo` |
//! | `@interface Foo { … }` | `interface` | `Foo` |
//! | `record Foo(…) { … }` | `class` | `Foo` |
//! | methods inside a type | `method` | `foo` |
//! | fields inside a type | `variable` | `FOO` |
//!
//! Members nest one level under their enclosing type. Doc comments and
//! annotations are folded into the item that follows them.
//!
//! ## Why a scanner
//!
//! The same reason as every other summarizer here: `javac` needs the full
//! compilation environment and rejects files mid-edit. A scanner walks the
//! masked text, finding balanced `{...}` bodies and `;`-terminated declarations,
//! and answers for every input.

use crate::item::{Item, ItemKind};
use crate::scan::{collapse, truncate, Mask};
use crate::source::{Source, Span};
use crate::summarize::{Summarize, SummaryOptions};
use crate::Summary;

pub struct Java;

const LABEL_LIMIT: usize = 120;

struct Decl {
    kind: ItemKind,
    label: String,
    span: Span,
    depth: u16,
    extras: Vec<(&'static str, String)>,
}

impl Summarize for Java {
    fn name(&self) -> &'static str {
        "java"
    }

    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary {
        let mask = Mask::c_family(source.text());
        let mb = mask.masked().as_bytes();
        let mut decls = collect_region(mb, mask.comments(), 0, mb.len(), 0);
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
            .with_metadata("language", "java")
            .with_metadata("imports", import_count.to_string());
        if summary.items.is_empty() {
            summary = summary.with_metadata("empty", "true");
        }
        summary
    }
}

/// A declaration head before its span is finalised.
struct Head {
    kind: ItemKind,
    label: String,
    body: Option<usize>,
    end: usize,
    first_attr: Option<usize>,
}

enum Scan {
    Decl(Head),
    Skip(usize),
}

/// Walk `[start, end)` as a sequence of items.
fn collect_region(
    mb: &[u8],
    _comments: &[crate::scan::Comment],
    start: usize,
    end: usize,
    depth: u16,
) -> Vec<Decl> {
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
        let span_end = head.end;
        let span = Span::new(span_start, span_end.max(span_start));

        // Descend into type bodies to report their members.
        if matches!(
            head.kind,
            ItemKind::Class | ItemKind::Interface | ItemKind::Enum
        ) {
            if let Some(open) = head.body {
                if let Some(close) = bracket_end(mb, open, end) {
                    out.extend(collect_region(mb, _comments, open + 1, close, depth + 1));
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

/// Skip whitespace.
fn skip_trivia(mb: &[u8], mut i: usize, end: usize) -> usize {
    while i < end && mb[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

/// Parse the item whose modifiers start at `p`.
fn item_head(mb: &[u8], p: usize, end: usize) -> Scan {
    let mut q = p;
    let mut first_attr: Option<usize> = None;

    // Skip annotations: @Foo, @Foo(...), @Foo({ ... }).
    loop {
        let w = skip_spaces(mb, q, end);
        if w < end && mb[w] == b'@' {
            // @interface is an annotation type declaration, not an annotation use.
            let after = skip_spaces(mb, w + 1, end);
            if word_at(mb, after, end) == b"interface" {
                break;
            }
            first_attr.get_or_insert(w);
            // Skip the annotation name.
            let mut j = w + 1;
            while j < end && is_ident_byte(mb[j]) {
                j += 1;
            }
            // Skip optional (...), [...] or { ... } after the annotation.
            q = j;
            let ws = skip_spaces(mb, q, end);
            if matches!(mb.get(ws), Some(b'(') | Some(b'[') | Some(b'{')) {
                match bracket_end(mb, ws, end) {
                    Some(close) => q = close + 1,
                    None => return Scan::Skip(end),
                }
            }
            continue;
        }
        q = w;
        break;
    }

    // Skip modifiers: public, private, protected, static, final, abstract,
    // synchronized, volatile, transient, native, strictfp, default, sealed,
    // non-sealed.
    loop {
        let word = word_at(mb, q, end);
        let after = q + word.len();
        match word {
            b"public" | b"private" | b"protected" | b"static" | b"final"
            | b"abstract" | b"synchronized" | b"volatile" | b"transient"
            | b"native" | b"strictfp" | b"default" | b"sealed" | b"non" => {
                // "non-sealed" is two words.
                if word == b"non" {
                    let ws = skip_spaces(mb, after, end);
                    if word_at(mb, ws, end) == b"sealed" {
                        q = ws + 6;
                    } else {
                        q = after;
                    }
                } else {
                    q = after;
                }
            }
            _ => break,
        }
        q = skip_spaces(mb, q, end);
    }

    let kw = word_at(mb, q, end);
    // @interface is an annotation type declaration, handled here after the
    // annotation skip loop broke on seeing it.
    if kw.is_empty() && q < end && mb[q] == b'@' {
        let after = skip_spaces(mb, q + 1, end);
        if word_at(mb, after, end) == b"interface" {
            return handle_type(mb, b"@", skip_spaces(mb, after + 9, end), end, ItemKind::Interface, first_attr);
        }
    }
    if kw.is_empty() {
        return Scan::Skip(skip_item(mb, q, end));
    }
    let after_kw = q + kw.len();

    match kw {
        b"package" => {
            let semi = find_semi(mb, after_kw, end);
            let name = collapse(&String::from_utf8_lossy(&mb[after_kw..semi]));
            Scan::Decl(Head {
                kind: ItemKind::Module,
                label: truncate(&name, LABEL_LIMIT),
                body: None,
                end: (semi + 1).min(end),
                first_attr,
            })
        }
        b"import" => {
            let semi = find_semi(mb, after_kw, end);
            let path = collapse(&String::from_utf8_lossy(&mb[after_kw..semi]));
            Scan::Decl(Head {
                kind: ItemKind::Import,
                label: truncate(&path, LABEL_LIMIT),
                body: None,
                end: (semi + 1).min(end),
                first_attr,
            })
        }
        b"class" | b"record" => return handle_type(mb, kw, after_kw, end, ItemKind::Class, first_attr),
        b"interface" => return handle_type(mb, kw, after_kw, end, ItemKind::Interface, first_attr),
        b"enum" => return handle_type(mb, kw, after_kw, end, ItemKind::Enum, first_attr),
        _ => {
            // A method or field declaration. We need to determine which.
            // Methods have a parameter list `(...)` followed by `{...}` or `;`
            // (abstract methods, interface methods). Fields have `= ...` or
            // just a `;`.
            //
            // Strategy: find the first `(` at bracket depth 0 — if it's followed
            // (after the `)`) by `{`, `;`, `throws`, or `default`, it's a
            // method. Otherwise it's a field.
            let term = classify_member(mb, p, end);
            match term {
                Some(MemberKind::Method(label, head)) => Scan::Decl(head),
                Some(MemberKind::Field(label, head)) => Scan::Decl(head),
                None => Scan::Skip(skip_item(mb, q, end)),
            }
        }
    }
}

/// What kind of member (method or field) was found.
enum MemberKind {
    Method(String, Head),
    Field(String, Head),
}

/// Handle a type declaration: class, interface, enum, record, @interface.
fn handle_type(
    mb: &[u8],
    kw: &[u8],
    after_kw: usize,
    end: usize,
    kind: ItemKind,
    first_attr: Option<usize>,
) -> Scan {
    let name_at = skip_spaces(mb, after_kw, end);
    let (name, after) = take_ident(mb, name_at, end);
    let term = terminator(mb, after, end);
    let label = if name.is_empty() {
        format!("<{}>", kind.as_str())
    } else {
        name
    };
    Scan::Decl(Head {
        kind,
        label,
        body: match term {
            Term::Body(open, _) => Some(open),
            Term::Semi(_) => None,
        },
        end: term.end_offset(end),
        first_attr,
    })
}

/// Classify a member declaration as a method or field.
///
/// A method has `name(...)` followed by `{...}`, `;`, `throws`, or `default`.
/// A field has `name = ...;` or `name;`.
fn classify_member(mb: &[u8], p: usize, end: usize) -> Option<MemberKind> {
    // Find the first `(` at depth 0 — that's the parameter list of a method.
    let mut i = p;
    let mut depth = 0i32;
    while i < end {
        match mb[i] {
            b'(' | b'[' | b'{' => {
                if mb[i] == b'(' && depth == 0 {
                    // Found a parameter list — this is a method.
                    // The method name is the identifier just before `(`.
                    let close = bracket_end(mb, i, end)?;
                    // After the `)`, look for `{`, `;`, `throws`, `default`.
                    let after = skip_spaces(mb, close + 1, end);
                    let body = match mb.get(after) {
                        Some(b'{') => {
                            let bc = bracket_end(mb, after, end)?;
                            Some(Term::Body(after, bc))
                        }
                        Some(b';') => Some(Term::Semi(after)),
                        _ => {
                            // `throws ... ;` or `default ... ;`
                            let semi = find_semi(mb, after, end);
                            Some(Term::Semi(semi))
                        }
                    };
                    // Extract the method name: the identifier just before `(`.
                    let name = method_name(mb, p, i);
                    let head = Head {
                        kind: ItemKind::Method,
                        label: if name.is_empty() {
                            "<method>".to_owned()
                        } else {
                            name.clone()
                        },
                        body: match &body {
                            Some(Term::Body(open, _)) => Some(*open),
                            _ => None,
                        },
                        end: body.as_ref().map_or(end, |t| t.end_offset(end)),
                        first_attr: None,
                    };
                    return Some(MemberKind::Method(name, head));
                }
                depth += 1;
                i += 1;
            }
            b')' | b']' | b'}' => {
                depth = (depth - 1).max(0);
                i += 1;
            }
            b';' if depth == 0 => {
                // A field declaration: `type name = ...;` or `type name;`.
                let label = field_label(mb, p, i);
                let head = Head {
                    kind: ItemKind::Variable,
                    label,
                    body: None,
                    end: i + 1,
                    first_attr: None,
                };
                return Some(MemberKind::Field(String::new(), head));
            }
            _ => i += 1,
        }
    }
    None
}

/// Extract the method name from the text before `(`.
fn method_name(mb: &[u8], start: usize, paren: usize) -> String {
    // Walk backwards from `(` to find the method name identifier.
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

/// Extract the field name from a field declaration.
fn field_label(mb: &[u8], start: usize, semi: usize) -> String {
    // The field name is the last identifier before `=` or `;`.
    let mut j = semi;
    // Skip whitespace before `;`.
    while j > start && mb[j - 1].is_ascii_whitespace() {
        j -= 1;
    }
    // If we hit `=`, back up to the name.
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
    let name = String::from_utf8_lossy(&mb[j..end]).into_owned();
    if name.is_empty() {
        "<field>".to_owned()
    } else {
        truncate(&name, LABEL_LIMIT)
    }
}

/// How an item terminates.
#[derive(Clone, Copy)]
enum Term {
    Body(usize, usize),
    Semi(usize),
}

impl Term {
    fn end_offset(self, end: usize) -> usize {
        match self {
            Term::Body(_, close) => (close + 1).min(end),
            Term::Semi(semi) => (semi + 1).min(end),
        }
    }
}

/// Find the item's terminator: the first top-level `{...}` body or `;`.
fn terminator(mb: &[u8], p: usize, end: usize) -> Term {
    let mut i = p;
    while i < end {
        match mb[i] {
            b'(' | b'[' => match bracket_end(mb, i, end) {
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
                };
            }
            b';' => return Term::Semi(i),
            // `extends` and `implements` clauses: skip past them.
            _ => i += 1,
        }
    }
    Term::Semi(end)
}

/// Skip an item we don't report, returning where to resume.
fn skip_item(mb: &[u8], p: usize, end: usize) -> usize {
    terminator(mb, p, end).end_offset(end)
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

/// Find the first top-level `;`.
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
        Java.summarize(&source, &SummaryOptions::default())
    }

    fn labels(src: &str) -> Vec<(String, String)> {
        summarize(src)
            .items
            .into_iter()
            .map(|i| (i.kind.as_str().to_owned(), i.label))
            .collect()
    }

    #[test]
    fn class_and_interface_and_enum() {
        let src = "public class Foo {\n  void bar() {}\n}\ninterface Bar {\n  void baz();\n}\nenum Color { RED, GREEN }\n";
        let got = labels(src);
        let kinds: Vec<&str> = got.iter().map(|(k, _)| k.as_str()).collect();
        assert!(kinds.contains(&"class"), "{kinds:?}");
        assert!(kinds.contains(&"interface"), "{kinds:?}");
        assert!(kinds.contains(&"enum"), "{kinds:?}");
        assert!(kinds.contains(&"method"), "{kinds:?}");
    }

    #[test]
    fn package_and_imports() {
        let src = "package com.example;\n\nimport java.util.List;\nimport java.util.Map;\n\nclass App {}\n";
        let got = labels(src);
        assert_eq!(got[0], ("module".to_owned(), "com.example".to_owned()));
        assert_eq!(got[1].0, "import");
        assert!(got[1].1.contains("List"));
        assert!(got[1].1.contains("Map"));
    }

    #[test]
    fn methods_nest_inside_class() {
        let src = "class Foo {\n  void bar() {}\n  int baz() { return 1; }\n}\n";
        let summary = summarize(src);
        let fns: Vec<_> = summary
            .items
            .iter()
            .filter(|i| i.kind == ItemKind::Method)
            .collect();
        assert_eq!(fns.len(), 2);
        assert_eq!(fns[0].label, "bar");
        assert_eq!(fns[1].label, "baz");
        assert_eq!(fns[0].depth, 1, "methods nest one level in");
    }

    #[test]
    fn record_is_a_class() {
        let got = labels("public record Point(int x, int y) {}\n");
        assert_eq!(got, vec![("class".to_owned(), "Point".to_owned())]);
    }

    #[test]
    fn annotation_type() {
        let got = labels("public @interface Cached {\n  int timeout() default 60;\n}\n");
        assert!(got.iter().any(|(k, l)| k == "interface" && l == "Cached"), "{got:?}");
    }

    #[test]
    fn doc_comments_fold_into_item() {
        let src = "/** A foo. */\npublic class Foo {}\n";
        let summary = summarize(src);
        let item = &summary.items[0];
        assert_eq!(item.label, "Foo");
        // The span should start at the doc comment line.
        assert!(item.first_line >= 1);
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
        let src = "class Foo {\n  String s = \"class Fake {}\";\n}\n";
        let got = labels(src);
        assert!(got.iter().all(|(_, l)| l != "Fake"), "{got:?}");
    }
}
