//! Lexical masking.
//!
//! Summarizers need to find keywords and declaration boundaries, and that
//! search must not be fooled by text inside comments or string literals — a
//! doc comment full of `data` / `class` examples is exactly the kind of file
//! we want to summarize well.
//!
//! [`Mask`] returns a copy of the text with comments and literals blanked out.
//! Masking is byte-for-byte and newline-preserving, so every offset in the
//! masked text is also an offset in the original.

use crate::source::Span;

/// Text with comments and string/char literals replaced by spaces.
#[derive(Debug)]
pub struct Mask {
    masked: String,
    pragmas: Vec<Span>,
}

impl Mask {
    pub fn masked(&self) -> &str {
        &self.masked
    }

    /// Spans of every `{-# ... #-}` pragma, in file order.
    pub fn pragmas(&self) -> &[Span] {
        &self.pragmas
    }

    /// Build a mask for Haskell source.
    pub fn haskell(text: &str) -> Mask {
        let b = text.as_bytes();
        let n = b.len();
        let mut out = b.to_vec();
        let mut pragmas = Vec::new();
        let mut i = 0;

        while i < n {
            match b[i] {
                b'"' => {
                    let start = i;
                    i += 1;
                    while i < n {
                        match b[i] {
                            b'\\' => i = (i + 2).min(n),
                            b'"' => {
                                i += 1;
                                break;
                            }
                            // Unterminated literal: bail at the newline so one
                            // stray quote cannot blank the rest of the file.
                            b'\n' => break,
                            _ => i += 1,
                        }
                    }
                    blank(&mut out, start, i);
                }
                b'\'' => {
                    // Char literal, or a prime on an identifier / a promoted
                    // constructor. Only the first form gets masked.
                    let is_char = if i + 1 < n && b[i + 1] == b'\\' {
                        // Escape sequences (`'\n'`, `'\NUL'`) span several
                        // bytes; the literal ends at the next quote.
                        b[i + 2..n.min(i + 14)]
                            .iter()
                            .position(|&c| c == b'\'' || c == b'\n')
                            .filter(|&p| b[i + 2 + p] == b'\'')
                            .map(|p| i + 3 + p)
                    } else if i + 2 < n && b[i + 2] == b'\'' {
                        Some(i + 2)
                    } else {
                        None
                    };
                    match is_char {
                        Some(close) => {
                            blank(&mut out, i, close + 1);
                            i = close + 1;
                        }
                        None => i += 1,
                    }
                }
                b'-' if i + 1 < n && b[i + 1] == b'-' => {
                    // A run of dashes followed by a symbol character is an
                    // operator (`-->`), not a comment.
                    let start_of_dashes = i;
                    let mut j = i;
                    while j < n && b[j] == b'-' {
                        j += 1;
                    }
                    if j < n && is_symbol_byte(b[j]) && b[j] != b'-' {
                        i = j;
                    } else {
                        // Blank the whole comment, dashes included, up to the
                        // newline (which `blank` preserves).
                        while i < n && b[i] != b'\n' {
                            i += 1;
                        }
                        blank(&mut out, start_of_dashes, i);
                    }
                }
                b'{' if i + 1 < n && b[i + 1] == b'-' => {
                    let is_pragma = i + 2 < n && b[i + 2] == b'#';
                    let start = i;
                    let close: &[u8] = if is_pragma { b"#-}" } else { b"-}" };
                    let mut depth = 1usize;
                    i += 2;
                    while i < n {
                        if b[i] == b'{' && i + 1 < n && b[i + 1] == b'-' {
                            depth += 1;
                            i += 2;
                        } else if b[i..].starts_with(close) {
                            depth -= 1;
                            i += close.len();
                            if depth == 0 {
                                break;
                            }
                        } else {
                            i += 1;
                        }
                    }
                    if is_pragma {
                        pragmas.push(Span::new(start, i));
                    }
                    blank(&mut out, start, i);
                }
                _ => i += 1,
            }
        }

        Mask {
            masked: String::from_utf8(out)
                .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
            pragmas,
        }
    }

    /// Mask for formats with no literal syntax to protect (logs, Markdown).
    pub fn none(text: &str) -> Mask {
        Mask {
            masked: text.to_owned(),
            pragmas: Vec::new(),
        }
    }
}

fn blank(out: &mut [u8], start: usize, end: usize) {
    let lo = start.min(out.len());
    let hi = end.min(out.len());
    for byte in &mut out[lo..hi] {
        if *byte != b'\n' {
            *byte = b' ';
        }
    }
}

fn is_symbol_byte(b: u8) -> bool {
    b"!#$%&*+./<=>?@\\^|-~:".contains(&b)
}

/// True if `c` is a Haskell operator symbol.
pub fn is_symbol_char(c: char) -> bool {
    "!#$%&*+./<=>?@\\^|-~:".contains(c)
}

/// True if `s` is a non-empty run of operator symbols.
pub fn is_symbol(s: &str) -> bool {
    !s.is_empty() && s.chars().all(is_symbol_char)
}

/// Find the first occurrence of any target string at bracket depth 0.
///
/// Returns the byte index of the earliest match and which target matched.
pub fn find_at_depth0<'a>(text: &str, targets: &[&'a str]) -> Option<(usize, &'a str)> {
    let bytes = text.as_bytes();
    let mut depth: i32 = 0;
    let mut i = 0;
    while i < bytes.len() {
        // Targets are ASCII, so only ASCII bytes can begin a match. Skipping
        // non-ASCII boundaries also keeps the `text[i..]` slice valid.
        let ascii = bytes[i] < 0x80;
        if ascii {
            match bytes[i] {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth = (depth - 1).max(0),
                _ => {}
            }
            if depth == 0 {
                for t in targets {
                    if text[i..].starts_with(t) {
                        return Some((i, t));
                    }
                }
            }
            i += 1;
        } else {
            // Advance one full char.
            i += utf8_len(bytes[i]);
        }
    }
    None
}

fn utf8_len(first: u8) -> usize {
    match first {
        0x00..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        _ => 4,
    }
}

/// Split off the leading word (keyword), returning `(word, remainder)`.
pub fn split_word(s: &str) -> (&str, &str) {
    let s = s.trim_start();
    let end = s
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '\''))
        .unwrap_or(s.len());
    (&s[..end], &s[end..])
}

/// Skip whitespace, then take a possibly-qualified identifier.
pub fn take_ident(s: &str) -> &str {
    let s = s.trim_start();
    let end = s
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '\'' || c == '.'))
        .unwrap_or(s.len());
    let mut name = &s[..end];
    // Trailing dot is punctuation, not part of a name.
    while name.ends_with('.') {
        name = &name[..name.len() - 1];
    }
    name
}

/// Collapse a region of text to a single trimmed line.
pub fn collapse(s: &str) -> String {
    let mut out = String::with_capacity(s.len().min(200));
    let mut space = false;
    for c in s.chars() {
        if c.is_whitespace() {
            space = !out.is_empty();
        } else {
            if space {
                out.push(' ');
                space = false;
            }
            out.push(c);
        }
    }
    out
}

/// Truncate on a char boundary, appending an ellipsis when shortened.
pub fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_strings_and_comments() {
        let src = "x = \"data Foo = Bar\" -- data Baz\ny = 1\n";
        let m = Mask::haskell(src);
        assert!(!m.masked().contains("Foo"));
        assert!(!m.masked().contains("Baz"));
        assert_eq!(m.masked().len(), src.len());
        assert!(m.masked().contains('y'));
    }

    #[test]
    fn keeps_newlines_so_lines_do_not_shift() {
        let src = "a\n{- multi\nline -}\nb\n";
        let m = Mask::haskell(src);
        assert_eq!(m.masked().matches('\n').count(), src.matches('\n').count());
    }

    #[test]
    fn arrow_operator_is_not_a_comment() {
        let src = "f = a --> b\n";
        let m = Mask::haskell(src);
        assert!(m.masked().contains("a --> b"));
    }

    #[test]
    fn dashes_are_a_comment() {
        let src = "f = 1 --- trailing\n";
        let m = Mask::haskell(src);
        assert!(!m.masked().contains("trailing"));
    }

    #[test]
    fn nested_block_comment() {
        let src = "{- outer {- inner -} still -} keep\n";
        let m = Mask::haskell(src);
        assert!(!m.masked().contains("inner"));
        assert!(!m.masked().contains("still"));
        assert!(m.masked().contains("keep"));
    }

    #[test]
    fn pragma_recorded_and_masked() {
        let src = "{-# LANGUAGE Foo #-}\nmain = 1\n";
        let m = Mask::haskell(src);
        assert_eq!(m.pragmas().len(), 1);
        assert!(!m.masked().contains("LANGUAGE"));
        assert!(m.masked().contains("main"));
    }

    #[test]
    fn char_literal_vs_prime() {
        let src = "f x = x' + 'a'\ng y = y\n";
        let m = Mask::haskell(src);
        assert!(m.masked().contains("x'"));
        assert!(!m.masked().contains("'a'"));
        assert!(m.masked().contains("g y"));
    }

    #[test]
    fn depth0_skips_nested() {
        let text = "f (a = b) c = d";
        let (i, t) = find_at_depth0(text, &["="]).unwrap();
        assert_eq!(t, "=");
        assert_eq!(text[i..].chars().next(), Some('='));
        // `f (a = b) c = d`: the depth-0 `=` is at byte 12 (the one inside
        // the parens at byte 5 is skipped).
        assert_eq!(i, 12);
    }

    #[test]
    fn depth0_handles_utf8() {
        let text = "f \"héllo\" = 1";
        let (i, _) = find_at_depth0(text, &["="]).unwrap();
        assert_eq!(&text[i..], "= 1");
    }
}
