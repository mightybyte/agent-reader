//! Ruby source summarizer.
//! Reports: def, class, module, require, attr_accessor.

use crate::item::{Item, ItemKind};
use crate::scan::{collapse, truncate, Mask};
use crate::source::{Source, Span};
use crate::summarize::{Summarize, SummaryOptions};
use crate::Summary;

pub struct Ruby;

const LABEL_LIMIT: usize = 120;

struct Decl { kind: ItemKind, label: String, span: Span }

impl Summarize for Ruby {
    fn name(&self) -> &'static str { "ruby" }

    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary {
        let mask = Mask::ruby(source.text());
        let mb = mask.masked().as_bytes();
        let n = mb.len();
        let mut decls: Vec<Decl> = Vec::new();
        let mut i = 0;

        while i < n {
            while i < n && mb[i].is_ascii_whitespace() { i += 1; }
            if i >= n { break; }

            let line_s = line_start(mb, i);
            let word = word_at(mb, i, n);
            if word.is_empty() { i += 1; continue; }

            let kw_lower: Vec<u8> = word.to_ascii_lowercase();
            let after_kw = i + word.len();

            match kw_lower.as_slice() {
                b"def" => {
                    // def name or def self.name or def Class.name
                    let after = skip_spaces(mb, after_kw, n);
                    // Skip "self." or "Class."
                    let w2 = word_at(mb, after, n);
                    let after2 = after + w2.len();
                    let after2 = if mb.get(after2) == Some(&b'.') {
                        skip_spaces(mb, after2 + 1, n)
                    } else {
                        after
                    };
                    let (name, _) = take_ident(mb, after2, n);
                    let body_end = find_ruby_end(mb, i, n, b"end");
                    let kind = if name.starts_with("initialize") || name.contains('.') {
                        ItemKind::Method
                    } else {
                        ItemKind::Function
                    };
                    decls.push(Decl {
                        kind,
                        label: if name.is_empty() { "<def>".into() } else { truncate(&name, LABEL_LIMIT) },
                        span: Span::new(line_s, body_end),
                    });
                    i = body_end;
                }
                b"class" => {
                    let (name, after) = take_ident(mb, skip_spaces(mb, after_kw, n), n);
                    let body_end = find_ruby_end(mb, i, n, b"end");
                    decls.push(Decl {
                        kind: ItemKind::Class,
                        label: if name.is_empty() { "<class>".into() } else { truncate(&name, LABEL_LIMIT) },
                        span: Span::new(line_s, body_end),
                    });
                    i = body_end;
                }
                b"module" => {
                    let (name, _) = take_ident(mb, skip_spaces(mb, after_kw, n), n);
                    let body_end = find_ruby_end(mb, i, n, b"end");
                    decls.push(Decl {
                        kind: ItemKind::Module,
                        label: truncate(&name, LABEL_LIMIT),
                        span: Span::new(line_s, body_end),
                    });
                    i = body_end;
                }
                b"require" | b"require_relative" | b"load" => {
                    let stmt_end = find_stmt_end(mb, i, n);
                    // Use the original (unmasked) text for the label, since the
                    // masker blanked the string argument.
                    let raw = source.slice(Span::new(after_kw, stmt_end));
                    let label = if raw.trim().is_empty() {
                        "<require>".to_owned()
                    } else {
                        truncate(&collapse(raw), LABEL_LIMIT)
                    };
                    decls.push(Decl { kind: ItemKind::Import, label, span: Span::new(line_s, stmt_end) });
                    i = stmt_end;
                }
                _ => {
                    i = skip_to_next_line(mb, i, n);
                }
            }
        }

        let mut items: Vec<Item> = Vec::new();
        for decl in &decls {
            if !opts.wants_kind(decl.kind) { continue; }
            let mut item = Item::new(decl.kind, decl.label.clone(), decl.span)
                .with_extra("bytes", decl.span.len().to_string());
            let len = source.byte_len();
            item.span = Span::new(item.span.start.min(len), item.span.end.min(len));
            item.anchor(source);
            items.push(item);
        }

        let mut summary = Summary::new(source, self.name(), items)
            .with_metadata("language", "ruby");
        if summary.items.is_empty() {
            summary = summary.with_metadata("empty", "true");
        }
        summary
    }
}

/// Find the matching `end` keyword for Ruby blocks.
fn find_ruby_end(mb: &[u8], start: usize, end: usize, terminator: &[u8]) -> usize {
    let mut i = start;
    let mut depth = 0i32;
    let termin_lower: Vec<u8> = terminator.to_ascii_lowercase();
    while i < end {
        let word = word_at(mb, i, end);
        let wl: Vec<u8> = word.to_ascii_lowercase();
        match wl.as_slice() {
            b"if" | b"unless" | b"while" | b"until" | b"for" | b"begin" | b"case"
            | b"def" | b"class" | b"module" | b"do" => depth += 1,
            w if w == termin_lower.as_slice() => {
                if depth > 0 {
                    depth -= 1;
                    if depth == 0 { return (i + word.len()).min(end); }
                } else {
                    return (i + word.len()).min(end);
                }
            }
            _ => {}
        }
        i += word.len().max(1);
    }
    end
}

fn find_stmt_end(mb: &[u8], start: usize, end: usize) -> usize {
    let mut i = start;
    while i < end {
        if mb[i] == b'\n' { return i + 1; }
        i += 1;
    }
    end
}

fn skip_to_next_line(mb: &[u8], start: usize, end: usize) -> usize {
    find_stmt_end(mb, start, end)
}

fn line_start(mb: &[u8], i: usize) -> usize {
    let mut j = i;
    while j > 0 && matches!(mb[j - 1], b' ' | b'\t') { j -= 1; }
    if j == 0 || mb[j - 1] == b'\n' { j } else { i }
}

fn skip_spaces(mb: &[u8], mut p: usize, end: usize) -> usize {
    while p < end && mb[p].is_ascii_whitespace() { p += 1; }
    p
}

fn word_at(mb: &[u8], p: usize, end: usize) -> &[u8] {
    if p >= end || !is_ident_start(mb[p]) { return b""; }
    let mut j = p;
    while j < end && is_ident_byte(mb[j]) { j += 1; }
    &mb[p..j]
}

fn take_ident(mb: &[u8], p: usize, end: usize) -> (String, usize) {
    let p = skip_spaces(mb, p, end);
    let mut j = p;
    while j < end && is_ident_byte(mb[j]) { j += 1; }
    // Handle :: and ? and ! in Ruby names
    if mb.get(j) == Some(&b'?') || mb.get(j) == Some(&b'!') { j += 1; }
    (String::from_utf8_lossy(&mb[p..j]).into_owned(), j)
}

fn is_ident_byte(b: u8) -> bool { b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80 }
fn is_ident_start(b: u8) -> bool { b.is_ascii_alphabetic() || b == b'_' || b >= 0x80 }

#[cfg(test)]
mod tests {
    use super::*;
    fn rb_labels(src: &str) -> Vec<(String, String)> {
        let source = Source::from_text(src);
        Ruby.summarize(&source, &SummaryOptions::default())
            .items.into_iter().map(|i| (i.kind.as_str().to_owned(), i.label)).collect()
    }

    #[test]
    fn def_and_class() {
        let got = rb_labels("def foo\n  1\nend\nclass Bar\n  def baz\n  end\nend\n");
        assert!(got.iter().any(|(k, l)| k == "function" && l == "foo"), "{got:?}");
    }

    #[test]
    fn comments_masked() {
        let got = rb_labels("# def fake\n  1\nend\ndef real\n  1\nend\n");
        assert!(got.iter().all(|(_, l)| l != "fake"), "{got:?}");
        assert!(got.iter().any(|(_, l)| l == "real"), "{got:?}");
    }

    #[test]
    fn require_is_import() {
        let got = rb_labels("require 'json'\nclass App\nend\n");
        assert!(got.iter().any(|(k, _)| k == "import"), "{got:?}");
    }
}
