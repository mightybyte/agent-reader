//! R source summarizer.
//! Reports: function, assignment of functions, library/require calls.

use crate::item::{Item, ItemKind};
use crate::scan::{collapse, truncate, Mask};
use crate::source::{Source, Span};
use crate::summarize::{Summarize, SummaryOptions};
use crate::Summary;

pub struct RLang;

const LABEL_LIMIT: usize = 120;

struct Decl { kind: ItemKind, label: String, span: Span }

impl Summarize for RLang {
    fn name(&self) -> &'static str { "r" }

    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary {
        let mask = Mask::r_lang(source.text());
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
                b"function" | b"function<" => {
                    // Anonymous function assigned: x <- function(...) { ... }
                    // Already handled by the assignment path below in most cases.
                    i = skip_to_next_line(mb, after_kw, n);
                }
                b"library" | b"require" => {
                    let stmt_end = find_stmt_end(mb, i, n);
                    let label = truncate(
                        &collapse(&String::from_utf8_lossy(&mb[after_kw..stmt_end])),
                        LABEL_LIMIT,
                    );
                    decls.push(Decl { kind: ItemKind::Import, label, span: Span::new(line_s, stmt_end) });
                    i = stmt_end;
                }
                _ => {
                    // Check for assignment: name <- function(...) or name <- value
                    let (name, after) = take_ident(mb, i, n);
                    let after = skip_spaces(mb, after, n);
                    // R assignment operators: <-, ->, =, <<-
                    if mb.get(after) == Some(&b'<') && mb.get(after + 1) == Some(&b'-') {
                        let rest = skip_spaces(mb, after + 2, n);
                        let w2 = word_at(mb, rest, n);
                        let w2_lower: Vec<u8> = w2.to_ascii_lowercase();
                        let stmt_end = find_stmt_end(mb, i, n);
                        let kind = if w2_lower == b"function" {
                            ItemKind::Function
                        } else {
                            ItemKind::Variable
                        };
                        if !name.is_empty() {
                            decls.push(Decl {
                                kind,
                                label: truncate(&name, LABEL_LIMIT),
                                span: Span::new(line_s, stmt_end),
                            });
                        }
                        i = stmt_end;
                    } else if mb.get(after) == Some(&b'=') && mb.get(after + 1) != Some(&b'=') {
                        let stmt_end = find_stmt_end(mb, i, n);
                        if !name.is_empty() {
                            decls.push(Decl {
                                kind: ItemKind::Variable,
                                label: truncate(&name, LABEL_LIMIT),
                                span: Span::new(line_s, stmt_end),
                            });
                        }
                        i = stmt_end;
                    } else {
                        i = skip_to_next_line(mb, i, n);
                    }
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
            .with_metadata("language", "r");
        if summary.items.is_empty() {
            summary = summary.with_metadata("empty", "true");
        }
        summary
    }
}

fn find_stmt_end(mb: &[u8], start: usize, end: usize) -> usize {
    let mut i = start;
    let mut depth = 0i32;
    while i < end {
        match mb[i] {
            b'{' | b'(' | b'[' => depth += 1,
            b'}' | b')' | b']' => { if depth > 0 { depth -= 1; } }
            b'\n' if depth == 0 => return i + 1,
            _ => {}
        }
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
    (String::from_utf8_lossy(&mb[p..j]).into_owned(), j)
}

fn is_ident_byte(b: u8) -> bool { b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b >= 0x80 }
fn is_ident_start(b: u8) -> bool { b.is_ascii_alphabetic() || b == b'_' || b == b'.' || b >= 0x80 }

#[cfg(test)]
mod tests {
    use super::*;
    fn r_labels(src: &str) -> Vec<(String, String)> {
        let source = Source::from_text(src);
        RLang.summarize(&source, &SummaryOptions::default())
            .items.into_iter().map(|i| (i.kind.as_str().to_owned(), i.label)).collect()
    }

    #[test]
    fn function_assignment() {
        let got = r_labels("my_func <- function(x) {\n  x + 1\n}\n");
        assert!(got.iter().any(|(k, l)| k == "function" && l == "my_func"), "{got:?}");
    }

    #[test]
    fn comments_masked() {
        let got = r_labels("# fake_func <- function() {}\nreal_func <- function() { 1 }\n");
        assert!(got.iter().all(|(_, l)| l != "fake_func"), "{got:?}");
        assert!(got.iter().any(|(_, l)| l == "real_func"), "{got:?}");
    }

    #[test]
    fn library_is_import() {
        let got = r_labels("library(ggplot2)\nmy_plot <- function() {}\n");
        assert!(got.iter().any(|(k, _)| k == "import"), "{got:?}");
    }
}
