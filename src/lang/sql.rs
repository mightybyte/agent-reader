//! SQL source summarizer.
//!
//! Reports top-level statements: `CREATE TABLE/VIEW/INDEX/FUNCTION/PROCEDURE`,
//! `ALTER`, `SELECT`, etc. SQL is case-insensitive for keywords.

use crate::item::{Item, ItemKind};
use crate::scan::{collapse, truncate, Mask};
use crate::source::{Source, Span};
use crate::summarize::{Summarize, SummaryOptions};
use crate::Summary;

pub struct Sql;

const LABEL_LIMIT: usize = 120;

struct Decl {
    kind: ItemKind,
    label: String,
    span: Span,
}

impl Summarize for Sql {
    fn name(&self) -> &'static str {
        "sql"
    }

    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary {
        let mask = Mask::sql(source.text());
        let mb = mask.masked().as_bytes();
        let n = mb.len();
        let mut decls: Vec<Decl> = Vec::new();
        let mut i = 0;

        while i < n {
            while i < n && (mb[i].is_ascii_whitespace() || mb[i] == b';') {
                i += 1;
            }
            if i >= n {
                break;
            }

            let stmt_start = line_start(mb, i);
            let word = word_at(mb, i, n);
            if word.is_empty() {
                i += 1;
                continue;
            }

            let kw_lower: Vec<u8> = word.to_ascii_lowercase();
            let after_kw = i + word.len();
            let semi = find_semi(mb, i, n);

            let (kind, label) = match kw_lower.as_slice() {
                b"create" => {
                    let after = skip_spaces(mb, after_kw, n);
                    let sub = word_at(mb, after, n);
                    let sub_lower: Vec<u8> = sub.to_ascii_lowercase();
                    let after_sub = skip_spaces(mb, after + sub.len(), n);
                    let (name, _) = take_ident(mb, after_sub, n);
                    let kind = match sub_lower.as_slice() {
                        b"table" => ItemKind::Struct,
                        b"view" => ItemKind::Function,
                        b"index" | b"unique" | b"trigger" => ItemKind::Variable,
                        b"function" | b"procedure" => ItemKind::Function,
                        b"type" => ItemKind::TypeDecl,
                        b"enum" => ItemKind::Enum,
                        _ => ItemKind::OtherDecl,
                    };
                    let label = if name.is_empty() {
                        truncate(
                            &collapse(&String::from_utf8_lossy(&mb[stmt_start..semi])),
                            LABEL_LIMIT,
                        )
                    } else {
                        format!("{} {}", String::from_utf8_lossy(&sub_lower), name)
                    };
                    (kind, label)
                }
                b"alter" | b"drop" | b"grant" | b"revoke" => {
                    let label = truncate(
                        &collapse(&String::from_utf8_lossy(&mb[stmt_start..semi])),
                        LABEL_LIMIT,
                    );
                    (ItemKind::OtherDecl, label)
                }
                b"select" | b"insert" | b"update" | b"delete" | b"with"
                | b"set" | b"begin" | b"commit" | b"rollback" => {
                    (ItemKind::OtherDecl, String::from_utf8_lossy(&kw_lower).into_owned())
                }
                _ => {
                    i = if semi == n { n } else { semi + 1 };
                    continue;
                }
            };

            decls.push(Decl {
                kind,
                label,
                span: Span::new(stmt_start, (semi + 1).min(n)),
            });
            i = if semi == n { n } else { semi + 1 };
        }

        let mut items: Vec<Item> = Vec::new();
        for decl in &decls {
            if !opts.wants_kind(decl.kind) {
                continue;
            }
            let mut item = Item::new(decl.kind, decl.label.clone(), decl.span)
                .with_extra("bytes", decl.span.len().to_string());
            let len = source.byte_len();
            item.span = Span::new(item.span.start.min(len), item.span.end.min(len));
            item.anchor(source);
            items.push(item);
        }

        let mut summary = Summary::new(source, self.name(), items)
            .with_metadata("language", "sql");
        if summary.items.is_empty() {
            summary = summary.with_metadata("empty", "true");
        }
        summary
    }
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

fn find_semi(mb: &[u8], p: usize, end: usize) -> usize {
    let mut i = p;
    let mut depth = 0i32;
    while i < end {
        match mb[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = (depth - 1).max(0),
            b';' if depth == 0 => return i,
            _ => {}
        }
        i += 1;
    }
    end
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b >= 0x80
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b >= 0x80
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summarize(src: &str) -> Summary {
        let source = Source::from_text(src);
        Sql.summarize(&source, &SummaryOptions::default())
    }

    fn labels(src: &str) -> Vec<(String, String)> {
        summarize(src)
            .items
            .into_iter()
            .map(|i| (i.kind.as_str().to_owned(), i.label))
            .collect()
    }

    #[test]
    fn create_table() {
        let src = "CREATE TABLE users (\n  id INTEGER PRIMARY KEY,\n  name TEXT NOT NULL\n);\n";
        let got = labels(src);
        assert!(got.iter().any(|(k, l)| k == "struct" && l.contains("users")), "{got:?}");
    }

    #[test]
    fn create_view_and_function() {
        let src = "CREATE VIEW active_users AS SELECT * FROM users WHERE active = 1;\nCREATE FUNCTION get_count() RETURNS INTEGER BEGIN RETURN 0; END;\n";
        let got = labels(src);
        assert!(got.iter().any(|(k, l)| k == "function" && l.contains("active_users")), "{got:?}");
        assert!(got.iter().any(|(k, l)| k == "function" && l.contains("get_count")), "{got:?}");
    }

    #[test]
    fn comments_are_masked() {
        let src = "-- CREATE TABLE fake\n/* CREATE TABLE also_fake */\nCREATE TABLE real_table ();\n";
        let got = labels(src);
        assert!(got.iter().all(|(_, l)| !l.contains("fake")), "{got:?}");
        assert!(got.iter().any(|(_, l)| l.contains("real_table")), "{got:?}");
    }

    #[test]
    fn strings_are_masked() {
        let src = "CREATE TABLE t (s TEXT DEFAULT 'CREATE TABLE fake');\n";
        let got = labels(src);
        assert!(got.iter().all(|(_, l)| !l.contains("fake")), "{got:?}");
    }

    #[test]
    fn case_insensitive_keywords() {
        let src = "create table lower ();\nCREATE TABLE upper ();\nCreate Table mixed ();\n";
        let got = labels(src);
        assert_eq!(got.len(), 3, "all three should be found: {got:?}");
    }
}
