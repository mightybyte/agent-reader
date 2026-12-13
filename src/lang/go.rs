//! Go source summarizer.
//!
//! ## What it reports
//!
//! | construct | kind | label |
//! | --- | --- | --- |
//! | `package main` | `module` | `main` |
//! | `import "fmt"` / `import ( … )` (grouped) | `import` | the paths |
//! | `func foo(…) { … }` | `function` | `foo` |
//! | `func (r T) foo(…) { … }` (method) | `function` | `foo` |
//! | `type Foo struct { … }` | `struct` | `Foo` |
//! | `type Foo interface { … }` | `interface` | `Foo` |
//! | `type Foo = Bar` / `type Foo Bar` | `type` | `Foo` |
//! | `var x = …` / `const x = …` | `const` | `x` |
//!
//! Go has no classes — methods are functions with a receiver — so every
//! function is reported as `function`. Function bodies stay opaque.
//!
//! ## Why a scanner
//!
//! The same reason as every other summarizer here: `go/parser` needs a valid
//! build environment and rejects files mid-edit. A scanner walks the masked
//! text and answers for every input.
//!
//! ## Go's statement terminators
//!
//! Unlike C/Java, Go does not require `;` at the end of most declarations: the
//! scanner inserts them automatically at newlines. So [`go_stmt_end`] finds the
//! end of a declaration by tracking bracket depth and stopping at a newline or
//! `;` at depth zero, which correctly handles multi-line bodies (`func foo()
//! { … }`) and composite literals (`var x = []int{1, 2, 3}`).

use crate::item::{Item, ItemKind};
use crate::scan::{collapse, truncate, Mask};
use crate::source::{Source, Span};
use crate::summarize::{Summarize, SummaryOptions};
use crate::Summary;

pub struct Go;

const LABEL_LIMIT: usize = 120;

struct Decl {
    kind: ItemKind,
    label: String,
    span: Span,
    depth: u16,
    extras: Vec<(&'static str, String)>,
}

impl Summarize for Go {
    fn name(&self) -> &'static str {
        "go"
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
            .with_metadata("language", "go")
            .with_metadata("imports", import_count.to_string());
        if summary.items.is_empty() {
            summary = summary.with_metadata("empty", "true");
        }
        summary
    }
}

/// Walk `[start, end)` as a sequence of top-level items and report the
/// declarations among them. Go has no nesting construct that holds items a
/// reader navigates by name (function bodies stay opaque), so the walk is flat.
fn collect_region(mb: &[u8], src: &[u8], start: usize, end: usize, depth: u16) -> Vec<Decl> {
    let mut out: Vec<Decl> = Vec::new();
    let mut i = start;

    while i < end {
        let p = skip_trivia(mb, i, end);
        if p >= end {
            break;
        }
        if matches!(mb[p], b')' | b'}' | b';') {
            i = p + 1;
            continue;
        }

        let word = word_at(mb, p, end);
        if word.is_empty() {
            i = p + 1;
            continue;
        }
        let after_kw = p + word.len();
        let span_start = line_start(mb, p);

        match word {
            b"package" => {
                let line_end = go_stmt_end(mb, after_kw, end);
                let name = collapse(&String::from_utf8_lossy(&mb[after_kw..line_end]));
                out.push(Decl {
                    kind: ItemKind::Module,
                    label: truncate(&name, LABEL_LIMIT),
                    span: Span::new(span_start, line_end.max(span_start)),
                    depth,
                    extras: Vec::new(),
                });
                i = (line_end + 1).min(end);
            }
            b"import" => {
                let q = skip_spaces(mb, after_kw, end);
                if mb.get(q) == Some(&b'(') {
                    // Import block: import ( "fmt" "os" )
                    if let Some(close) = bracket_end(mb, q, end) {
                        for (path, lit_start, _lit_end) in extract_strings(src, q + 1, close) {
                            let ls = line_start(mb, lit_start);
                            let le = go_stmt_end(mb, lit_start, close).max(ls);
                            out.push(Decl {
                                kind: ItemKind::Import,
                                label: truncate(&path, LABEL_LIMIT),
                                span: Span::new(ls, le),
                                depth,
                                extras: vec![("path", path)],
                            });
                        }
                        i = close + 1;
                    } else {
                        i = end;
                    }
                } else {
                    // Single import: import "fmt" or import alias "fmt"
                    let line_end = go_stmt_end(mb, after_kw, end);
                    if let Some((path, _, _)) =
                        extract_strings(src, after_kw, line_end).into_iter().next()
                    {
                        out.push(Decl {
                            kind: ItemKind::Import,
                            label: truncate(&path, LABEL_LIMIT),
                            span: Span::new(span_start, line_end.max(span_start)),
                            depth,
                            extras: vec![("path", path)],
                        });
                    }
                    i = (line_end + 1).min(end);
                }
            }
            b"func" => {
                let q = skip_spaces(mb, after_kw, end);
                // Skip optional receiver: func (r Type) method()
                let name_at = if mb.get(q) == Some(&b'(') {
                    match bracket_end(mb, q, end) {
                        Some(close) => skip_spaces(mb, close + 1, end),
                        None => end,
                    }
                } else {
                    q
                };
                let (name, after_name) = take_ident(mb, name_at, end);
                let stmt_end = go_stmt_end(mb, after_name, end);
                out.push(Decl {
                    kind: ItemKind::Function,
                    label: if name.is_empty() {
                        "<function>".to_owned()
                    } else {
                        truncate(&name, LABEL_LIMIT)
                    },
                    span: Span::new(span_start, stmt_end.max(span_start)),
                    depth,
                    extras: Vec::new(),
                });
                i = (stmt_end + 1).min(end);
            }
            b"type" => {
                let q = skip_spaces(mb, after_kw, end);
                if mb.get(q) == Some(&b'(') {
                    // Type block: type ( … ) — skip for simplicity.
                    if let Some(close) = bracket_end(mb, q, end) {
                        i = close + 1;
                    } else {
                        i = end;
                    }
                } else {
                    let (name, after_name) = take_ident(mb, q, end);
                    let r = skip_spaces(mb, after_name, end);
                    // Skip generic type parameters: [T any]
                    let r = if mb.get(r) == Some(&b'[') {
                        match bracket_end(mb, r, end) {
                            Some(close) => skip_spaces(mb, close + 1, end),
                            None => end,
                        }
                    } else {
                        r
                    };
                    let kw = word_at(mb, r, end);
                    let kind = match kw {
                        b"struct" => ItemKind::Struct,
                        b"interface" => ItemKind::Interface,
                        _ => ItemKind::TypeDecl,
                    };
                    let stmt_end = go_stmt_end(mb, after_name, end);
                    out.push(Decl {
                        kind,
                        label: if name.is_empty() {
                            format!("<{}>", kind.as_str())
                        } else {
                            truncate(&name, LABEL_LIMIT)
                        },
                        span: Span::new(span_start, stmt_end.max(span_start)),
                        depth,
                        extras: Vec::new(),
                    });
                    i = (stmt_end + 1).min(end);
                }
            }
            b"var" | b"const" => {
                let q = skip_spaces(mb, after_kw, end);
                if mb.get(q) == Some(&b'(') {
                    // Block: var ( … ) / const ( … ) — skip.
                    if let Some(close) = bracket_end(mb, q, end) {
                        i = close + 1;
                    } else {
                        i = end;
                    }
                } else {
                    let (name, _) = take_ident(mb, q, end);
                    let stmt_end = go_stmt_end(mb, q, end);
                    out.push(Decl {
                        kind: ItemKind::Variable,
                        label: if name.is_empty() {
                            "<variable>".to_owned()
                        } else {
                            truncate(&name, LABEL_LIMIT)
                        },
                        span: Span::new(span_start, stmt_end.max(span_start)),
                        depth,
                        extras: Vec::new(),
                    });
                    i = (stmt_end + 1).min(end);
                }
            }
            _ => {
                i = skip_go_item(mb, p, end);
            }
        }
    }
    out
}

// ---- utilities ----

/// End of a Go top-level statement: a newline or `;` at bracket depth zero.
///
/// Brackets (`()`, `[]`, `{}`) increase depth, so a newline inside a function
/// body or composite literal does not terminate the statement. A closing
/// bracket that drops depth below zero belongs to an enclosing construct (e.g.
/// the `)` of an import block), so the scan stops there.
fn go_stmt_end(mb: &[u8], p: usize, end: usize) -> usize {
    let mut i = p;
    let mut depth = 0i32;
    while i < end {
        match mb[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth < 0 {
                    return i;
                }
            }
            b'\n' if depth <= 0 => return i,
            b';' if depth <= 0 => return i,
            _ => {}
        }
        i += 1;
    }
    end
}

/// Skip an item we don't report, returning where to resume.
fn skip_go_item(mb: &[u8], p: usize, end: usize) -> usize {
    let stmt_end = go_stmt_end(mb, p, end);
    (stmt_end + 1).min(end)
}

/// Extract `"..."` string literals from `src[start..end)`, returning
/// `(path_without_quotes, lit_start, lit_end)`.
///
/// Import paths are blanked by the masker, so this reads the *original* source
/// bytes to recover them.
fn extract_strings(src: &[u8], start: usize, end: usize) -> Vec<(String, usize, usize)> {
    let mut out = Vec::new();
    let mut i = start;
    while i < end {
        if src[i] == b'"' {
            let lit_start = i;
            let s = i + 1;
            i += 1;
            while i < end && src[i] != b'"' {
                if src[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            let path = String::from_utf8_lossy(&src[s..i.min(end)]).into_owned();
            out.push((path, lit_start, (i + 1).min(end)));
            if i < end {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    out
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
        Go.summarize(&source, &SummaryOptions::default())
    }

    fn labels(src: &str) -> Vec<(String, String)> {
        summarize(src)
            .items
            .into_iter()
            .map(|i| (i.kind.as_str().to_owned(), i.label))
            .collect()
    }

    #[test]
    fn package_and_imports() {
        let src = "package main\n\nimport \"fmt\"\nimport \"os\"\n\nfunc main() {}\n";
        let got = labels(src);
        assert_eq!(got[0], ("module".to_owned(), "main".to_owned()));
        assert_eq!(got[1].0, "import");
        assert!(got[1].1.contains("fmt"));
        assert!(got[1].1.contains("os"));
    }

    #[test]
    fn import_block() {
        let src = "package main\n\nimport (\n\t\"fmt\"\n\t\"os\"\n)\n\nfunc main() {}\n";
        let got = labels(src);
        assert_eq!(got[0], ("module".to_owned(), "main".to_owned()));
        assert_eq!(got[1].0, "import");
        assert!(got[1].1.contains("fmt"));
        assert!(got[1].1.contains("os"));
    }

    #[test]
    fn functions_and_methods() {
        let src = "package main\n\nfunc foo() {}\n\nfunc (r Receiver) bar() {}\n";
        let got = labels(src);
        let fns: Vec<_> = got.iter().filter(|(k, _)| k == "function").collect();
        assert_eq!(fns.len(), 2);
        assert!(fns.iter().any(|(_, l)| l == "foo"), "{fns:?}");
        assert!(fns.iter().any(|(_, l)| l == "bar"), "{fns:?}");
    }

    #[test]
    fn types() {
        let src = "package main\n\ntype Foo struct {\n\tx int\n}\n\ntype Bar interface {\n\tDo() error\n}\n\ntype Alias = Foo\n\ntype Defined Bar\n";
        let got = labels(src);
        assert!(got.iter().any(|(k, l)| k == "struct" && l == "Foo"), "{got:?}");
        assert!(got.iter().any(|(k, l)| k == "interface" && l == "Bar"), "{got:?}");
        assert!(got.iter().any(|(k, l)| k == "type" && l == "Alias"), "{got:?}");
        assert!(got.iter().any(|(k, l)| k == "type" && l == "Defined"), "{got:?}");
    }

    #[test]
    fn vars_and_consts() {
        let src = "package main\n\nvar x = 1\nconst y = 2\n";
        let got = labels(src);
        assert!(got.iter().any(|(k, l)| k == "const" && l == "x"), "{got:?}");
        assert!(got.iter().any(|(k, l)| k == "const" && l == "y"), "{got:?}");
    }

    #[test]
    fn masked_comments_produce_no_items() {
        let src = "package main\n\n// func fake() {}\n/* type Fake struct{} */\nfunc real() {}\n";
        let got = labels(src);
        assert!(got.iter().all(|(_, l)| l != "fake" && l != "Fake"), "{got:?}");
        assert!(got.iter().any(|(_, l)| l == "real"), "{got:?}");
    }

    #[test]
    fn masked_strings_produce_no_items() {
        let src = "package main\n\nvar s = \"func fake() {}\"\nfunc real() {}\n";
        let got = labels(src);
        assert!(got.iter().all(|(_, l)| l != "fake"), "{got:?}");
        assert!(got.iter().any(|(_, l)| l == "real"), "{got:?}");
    }
}
