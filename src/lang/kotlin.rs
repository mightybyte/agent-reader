//! Kotlin source summarizer.
//! Reports: fun, class, interface, object, enum, typealias, import, package.

use crate::item::{Item, ItemKind};
use crate::scan::{collapse, truncate, Mask};
use crate::source::{Source, Span};
use crate::summarize::{Summarize, SummaryOptions};
use crate::Summary;

pub struct Kotlin;
const LABEL_LIMIT: usize = 120;
struct Decl { kind: ItemKind, label: String, span: Span, depth: u16 }

impl Summarize for Kotlin {
    fn name(&self) -> &'static str { "kotlin" }
    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary {
        let mask = Mask::c_family(source.text());
        let mb = mask.masked().as_bytes();
        let n = mb.len();
        let decls = collect(mb, 0, n, 0);
        let mut items: Vec<Item> = Vec::new();
        for decl in &decls {
            if !opts.wants_kind(decl.kind) { continue; }
            let mut item = Item::new(decl.kind, decl.label.clone(), decl.span).with_depth(decl.depth).with_extra("bytes", decl.span.len().to_string());
            let len = source.byte_len();
            item.span = Span::new(item.span.start.min(len), item.span.end.min(len));
            item.anchor(source);
            let line_end = source.line_end(item.last_line).min(len);
            if item.span.end < line_end {
                item.span.end = line_end;
            }
            items.push(item);
        }
        let mut summary = Summary::new(source, self.name(), items).with_metadata("language", "kotlin");
        if summary.items.is_empty() { summary = summary.with_metadata("empty", "true"); }
        summary
    }
}

fn collect(mb: &[u8], start: usize, end: usize, depth: u16) -> Vec<Decl> {
    let mut decls: Vec<Decl> = Vec::new();
    let mut i = start;
    while i < end {
        while i < end && mb[i].is_ascii_whitespace() { i += 1; }
        if i >= end { break; }
        let line_s = line_start(mb, i);
        let word = word_at(mb, i, end);
        if word.is_empty() { i += 1; continue; }
        let after_kw = i + word.len();
        match word {
            b"package" => {
                let (name, _) = take_ident(mb, skip_spaces(mb, after_kw, end), end);
                let nl = find_newline(mb, after_kw, end);
                decls.push(Decl { kind: ItemKind::Module, label: truncate(&name, LABEL_LIMIT), span: Span::new(line_s, nl), depth });
                i = nl;
            }
            b"import" => {
                let stmt_end = find_newline_or_semi(mb, i, end);
                let label = truncate(&collapse(&String::from_utf8_lossy(&mb[after_kw..stmt_end])), LABEL_LIMIT);
                decls.push(Decl { kind: ItemKind::Import, label, span: Span::new(line_s, stmt_end), depth });
                i = stmt_end;
            }
            b"fun" => {
                let (name, after) = take_ident(mb, skip_spaces(mb, after_kw, end), end);
                // A function may have a block body `{ ... }` or an expression body `= expr`.
                // For an expression body, the function ends at the newline.
                let nl = find_newline(mb, after, end);
                let brace_pos = mb[after..nl].iter().position(|&b| b == b'{').map(|p| after + p);
                let body_end = match brace_pos {
                    Some(_) => find_brace_end(mb, after, end),
                    None => nl,
                };
                let kind = if depth > 0 { ItemKind::Method } else { ItemKind::Function };
                decls.push(Decl { kind, label: truncate(&name, LABEL_LIMIT), span: Span::new(line_s, body_end), depth });
                i = body_end;
            }
            b"class" | b"object" => {
                let (name, after) = take_ident(mb, skip_spaces(mb, after_kw, end), end);
                let body_end = find_brace_end(mb, after, end);
                decls.push(Decl { kind: ItemKind::Class, label: truncate(&name, LABEL_LIMIT), span: Span::new(line_s, body_end), depth });
                if let Some(close) = bracket_close(mb, after, end) {
                    decls.extend(collect(mb, close + 1, body_end.saturating_sub(1), depth + 1));
                }
                i = body_end;
            }
            b"interface" => {
                let (name, after) = take_ident(mb, skip_spaces(mb, after_kw, end), end);
                let body_end = find_brace_end(mb, after, end);
                decls.push(Decl { kind: ItemKind::Interface, label: truncate(&name, LABEL_LIMIT), span: Span::new(line_s, body_end), depth });
                if let Some(close) = bracket_close(mb, after, end) {
                    decls.extend(collect(mb, close + 1, body_end.saturating_sub(1), depth + 1));
                }
                i = body_end;
            }
            b"enum" => {
                let (name, after) = take_ident(mb, skip_spaces(mb, after_kw, end), end);
                let body_end = find_brace_end(mb, after, end);
                decls.push(Decl { kind: ItemKind::Enum, label: truncate(&name, LABEL_LIMIT), span: Span::new(line_s, body_end), depth });
                i = body_end;
            }
            b"typealias" => {
                let (name, _) = take_ident(mb, skip_spaces(mb, after_kw, end), end);
                let stmt_end = find_newline_or_semi(mb, i, end);
                decls.push(Decl { kind: ItemKind::TypeDecl, label: truncate(&name, LABEL_LIMIT), span: Span::new(line_s, stmt_end), depth });
                i = stmt_end;
            }
            _ => { i = find_newline(mb, i, end); }
        }
    }
    decls
}

fn bracket_close(mb: &[u8], start: usize, end: usize) -> Option<usize> {
    let mut i = start; let mut depth = 0i32;
    while i < end { match mb[i] { b'{' | b'(' | b'[' => depth += 1, b'}' | b')' | b']' => { depth -= 1; if depth == 0 { return Some(i); } } _ => {} } i += 1; }
    None
}
fn find_brace_end(mb: &[u8], start: usize, end: usize) -> usize {
    let mut i = start; let mut depth = 0i32;
    while i < end { match mb[i] { b'{' | b'(' | b'[' => depth += 1, b'}' | b')' | b']' => { depth -= 1; if depth == 0 { return (i + 1).min(end); } } _ => {} } i += 1; }
    end
}
fn find_newline(mb: &[u8], start: usize, end: usize) -> usize {
    let mut i = start; while i < end && mb[i] != b'\n' { i += 1; } if i < end { i + 1 } else { end }
}
fn find_newline_or_semi(mb: &[u8], start: usize, end: usize) -> usize {
    let mut i = start; while i < end && mb[i] != b'\n' && mb[i] != b';' { i += 1; } (i + 1).min(end)
}
fn line_start(mb: &[u8], i: usize) -> usize {
    let mut j = i; while j > 0 && matches!(mb[j - 1], b' ' | b'\t') { j -= 1; } if j == 0 || mb[j - 1] == b'\n' { j } else { i }
}
fn skip_spaces(mb: &[u8], mut p: usize, end: usize) -> usize { while p < end && mb[p].is_ascii_whitespace() { p += 1; } p }
fn word_at(mb: &[u8], p: usize, end: usize) -> &[u8] {
    if p >= end || !is_ident_start(mb[p]) { return b""; } let mut j = p; while j < end && is_ident_byte(mb[j]) { j += 1; } &mb[p..j]
}
fn take_ident(mb: &[u8], p: usize, end: usize) -> (String, usize) {
    let p = skip_spaces(mb, p, end); let mut j = p; while j < end && is_ident_byte(mb[j]) { j += 1; } (String::from_utf8_lossy(&mb[p..j]).into_owned(), j)
}
fn is_ident_byte(b: u8) -> bool { b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b >= 0x80 }
fn is_ident_start(b: u8) -> bool { b.is_ascii_alphabetic() || b == b'_' || b >= 0x80 }

#[cfg(test)]
mod tests {
    use super::*;
    fn kt_labels(src: &str) -> Vec<(String, String)> {
        let source = Source::from_text(src);
        Kotlin.summarize(&source, &SummaryOptions::default())
            .items.into_iter().map(|i| (i.kind.as_str().to_owned(), i.label)).collect()
    }
    #[test]
    fn fun_and_class() {
        let got = kt_labels("package com.example\nfun foo() {}\nclass Bar {}\n");
        assert!(got.iter().any(|(k, l)| k == "module" && l == "com.example"), "{got:?}");
        assert!(got.iter().any(|(k, l)| k == "function" && l == "foo"), "{got:?}");
        assert!(got.iter().any(|(k, l)| k == "class" && l == "Bar"), "{got:?}");
    }
    #[test]
    fn comments_masked() {
        let got = kt_labels("// fun fake()\nfun real() {}\n");
        assert!(got.iter().all(|(_, l)| l != "fake"), "{got:?}");
    }
}
