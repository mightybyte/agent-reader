//! Lua source summarizer.
//!
//! Reports: `function`, `local function`, `local x`, `module`, `require`.

use crate::item::{Item, ItemKind};
use crate::scan::{collapse, truncate, Mask};
use crate::source::{Source, Span};
use crate::summarize::{Summarize, SummaryOptions};
use crate::Summary;

pub struct Lua;

const LABEL_LIMIT: usize = 120;

struct Decl {
    kind: ItemKind,
    label: String,
    span: Span,
}

impl Summarize for Lua {
    fn name(&self) -> &'static str { "lua" }

    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary {
        let mask = Mask::lua(source.text());
        let mb = mask.masked().as_bytes();
        let n = mb.len();
        let mut decls: Vec<Decl> = Vec::new();
        let mut i = 0;

        while i < n {
            // Skip whitespace.
            while i < n && mb[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= n { break; }

            let line_s = line_start(mb, i);
            let word = word_at(mb, i, n);
            if word.is_empty() { i += 1; continue; }

            let kw_lower: Vec<u8> = word.to_ascii_lowercase();
            let after_kw = i + word.len();

            match kw_lower.as_slice() {
                b"function" => {
                    let (name, after) = take_ident(mb, skip_spaces(mb, after_kw, n), n);
                    // Function name may be dotted: a.b.c
                    let body_end = find_end(mb, after, n);
                    decls.push(Decl {
                        kind: ItemKind::Function,
                        label: if name.is_empty() { "<function>".into() } else { truncate(&name, LABEL_LIMIT) },
                        span: Span::new(line_s, body_end),
                    });
                    i = body_end;
                }
                b"local" => {
                    let after = skip_spaces(mb, after_kw, n);
                    let w2 = word_at(mb, after, n);
                    let w2_lower: Vec<u8> = w2.to_ascii_lowercase();
                    if w2_lower == b"function" {
                        let (name, after2) = take_ident(mb, skip_spaces(mb, after + w2.len(), n), n);
                        let body_end = find_end(mb, after2, n);
                        decls.push(Decl {
                            kind: ItemKind::Function,
                            label: if name.is_empty() { "<function>".into() } else { truncate(&name, LABEL_LIMIT) },
                            span: Span::new(line_s, body_end),
                        });
                        i = body_end;
                    } else {
                        // local variable: local x = ... or local x, y = ...
                        // But local x = require(...) is an import, not a variable.
                        let (name, after_name) = take_ident(mb, after, n);
                        let stmt_end = find_stmt_end(mb, i, n);
                        // Check if the value is a require() call.
                        let ws_after_name = skip_spaces(mb, after_name, n);
                        let after_eq = if mb.get(ws_after_name) == Some(&b'=') {
                            skip_spaces(mb, ws_after_name + 1, n)
                        } else {
                            ws_after_name
                        };
                        let val_word = word_at(mb, after_eq, n);
                        let val_lower: Vec<u8> = val_word.to_ascii_lowercase();
                        let kind = if val_lower == b"require" {
                            ItemKind::Import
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
                    }
                }
                b"module" | b"require" => {
                    let stmt_end = find_stmt_end(mb, i, n);
                    let label = truncate(
                        &collapse(&String::from_utf8_lossy(&mb[after_kw..stmt_end])),
                        LABEL_LIMIT,
                    );
                    decls.push(Decl {
                        kind: ItemKind::Import,
                        label,
                        span: Span::new(line_s, stmt_end),
                    });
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
            .with_metadata("language", "lua");
        if summary.items.is_empty() {
            summary = summary.with_metadata("empty", "true");
        }
        summary
    }
}

/// Find the end of a function (matching `end` keyword at depth 0).
fn find_end(mb: &[u8], start: usize, end: usize) -> usize {
    let mut i = start;
    let mut depth = 0i32;
    while i < end {
        let word = word_at(mb, i, end);
        let wl: Vec<u8> = word.to_ascii_lowercase();
        match wl.as_slice() {
            b"if" | b"for" | b"while" | b"do" | b"function" | b"repeat" => depth += 1,
            b"end" | b"until" => {
                if depth > 0 { depth -= 1; }
                else { return (i + 3).min(end); }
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
    (String::from_utf8_lossy(&mb[p..j]).into_owned(), j)
}

fn is_ident_byte(b: u8) -> bool { b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b >= 0x80 }
fn is_ident_start(b: u8) -> bool { b.is_ascii_alphabetic() || b == b'_' || b >= 0x80 }

#[cfg(test)]
mod tests {
    use super::*;
    fn lua_labels(src: &str) -> Vec<(String, String)> {
        let source = Source::from_text(src);
        Lua.summarize(&source, &SummaryOptions::default())
            .items.into_iter().map(|i| (i.kind.as_str().to_owned(), i.label)).collect()
    }

    #[test]
    fn function_and_local() {
        let got = lua_labels("function foo()\n  return 1\nend\nlocal function bar()\nend\nlocal x = 1\n");
        assert!(got.iter().any(|(k, l)| k == "function" && l == "foo"), "{got:?}");
        assert!(got.iter().any(|(k, l)| k == "function" && l == "bar"), "{got:?}");
        assert!(got.iter().any(|(k, l)| k == "const" && l == "x"), "{got:?}");
    }

    #[test]
    fn comments_masked() {
        let got = lua_labels("-- function fake()\nfunction real() end\n");
        assert!(got.iter().all(|(_, l)| l != "fake"), "{got:?}");
        assert!(got.iter().any(|(_, l)| l == "real"), "{got:?}");
    }

    #[test]
    fn require_is_import() {
        let got = lua_labels("local json = require(\"json\")\nfunction main() end\n");
        assert!(
            got.iter().any(|(k, l)| k == "import" && l == "json"),
            "`local x = require(...)` is an import, not a variable: {got:?}"
        );
        assert!(got.iter().any(|(k, l)| k == "function" && l == "main"), "{got:?}");
    }
}
