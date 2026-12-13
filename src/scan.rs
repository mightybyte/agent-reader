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

/// One comment the masker blanked.
///
/// Recorded because a doc comment is blanked like any other comment but belongs
/// to the item *below* it, and a summarizer folding doc comments into their item
/// cannot recover the positions from spaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Comment {
    /// The comment's bytes, delimiter included.
    pub span: Span,
    /// True for `//!` and `/*!`, which document the enclosing module or block
    /// rather than the item that follows.
    pub inner: bool,
}

/// Text with comments and string/char literals replaced by spaces.
#[derive(Debug)]
pub struct Mask {
    masked: String,
    pragmas: Vec<Span>,
    /// Spans of the string literals the masker blanked, in file order.
    ///
    /// Blanking is the right thing for structure scanning and the wrong thing
    /// for labels: `import x from './mod'` needs the `./mod` that the mask just
    /// erased. Recording the spans lets a summarizer read the original bytes
    /// back without re-scanning.
    literals: Vec<Span>,
    /// Every comment the masker blanked, in file order.
    ///
    /// A doc comment is blanked like any other, but it belongs to the item
    /// *below* it. A summarizer folding doc comments into their item therefore
    /// needs the positions back, and spaces cannot give them. Only the Rust
    /// masker fills this; every other format leaves it empty.
    comments: Vec<Comment>,
}

impl Mask {
    pub fn masked(&self) -> &str {
        &self.masked
    }

    /// Spans of every `{-# ... #-}` pragma, in file order.
    pub fn pragmas(&self) -> &[Span] {
        &self.pragmas
    }

    /// Spans of every string literal, in file order.
    ///
    /// Only the summarizers that record literal spans (JavaScript/TypeScript and
    /// Python) fill this; Haskell and the no-op mask leave it empty.
    pub fn literals(&self) -> &[Span] {
        &self.literals
    }

    /// Every comment the masker blanked, in file order.
    ///
    /// Only the Rust masker fills this; every other format leaves it empty.
    pub fn comments(&self) -> &[Comment] {
        &self.comments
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
            literals: Vec::new(),
            comments: Vec::new(),
        }
    }

    /// Mask for formats with no literal syntax to protect (logs, Markdown).
    pub fn none(text: &str) -> Mask {
        Mask {
            masked: text.to_owned(),
            pragmas: Vec::new(),
            literals: Vec::new(),
            comments: Vec::new(),
        }
    }

    /// Mask for JavaScript and TypeScript, optionally with JSX.
    pub fn javascript(text: &str, jsx: bool) -> Mask {
        javascript_mask(text, jsx)
    }

    /// Mask for Rust source.
    pub fn rust(text: &str) -> Mask {
        rust_mask(text)
    }

    /// Mask for Python source.
    pub fn python(text: &str) -> Mask {
        python_mask(text)
    }

    /// Mask for C-family languages (Java, C, C++, C#, Go, Swift).
    pub fn c_family(text: &str) -> Mask {
        c_family_mask(text)
    }

    /// Mask for SQL source.
    pub fn sql(text: &str) -> Mask {
        sql_mask(text)
    }

    /// Mask for Lua source.
    pub fn lua(text: &str) -> Mask {
        lua_mask(text)
    }

    /// Mask for R source.
    pub fn r_lang(text: &str) -> Mask {
        r_mask(text)
    }

    /// Mask for Ruby source.
    pub fn ruby(text: &str) -> Mask {
        ruby_mask(text)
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

// ---- Python masking ----

/// True if `prefix` is one of Python's string-literal prefixes.
///
/// `f` and `F` are here because an f-string is still a string literal to a
/// structural scanner: the substitution inside it is an expression, not a place
/// a declaration can begin, so masking the whole literal is right — the same
/// call the JavaScript masker makes for a template literal.
fn is_string_prefix(prefix: &[u8]) -> bool {
    !prefix.is_empty() && prefix.len() <= 2 && prefix.iter().all(|b| b"bBrRuUfFtT".contains(b))
}

/// Mask for Python source.
///
/// Three rules, each of which exists because the obvious version is wrong:
///
/// * **`#` is a comment only where Python says it is** — outside a string. That
///   is simpler than shell (`"$#args"` needs a word-start test) because Python
///   has no unquoted `#`.
/// * **`"""` and `'''` are one literal, however many lines they span.** A
///   docstring full of `def example():` lines at column 0 must not become
///   declarations, which is the whole reason masking exists here.
/// * **A quote that does not close on its line is not a string.** A stray
///   apostrophe must not blank the rest of the file, so a single-quoted literal
///   ends at the newline.
///
/// Literal spans are recorded, because the summarizer needs two things the mask
/// removes: the text of `__main__` in an `if` guard, and the *boundaries* of
/// multi-line literals — a line inside a string is not a dedent, whatever its
/// indentation looks like.
fn python_mask(text: &str) -> Mask {
    let src = text.as_bytes();
    let n = src.len();
    let mut out = src.to_vec();
    let mut literals: Vec<Span> = Vec::new();
    let mut i = 0;

    while i < n {
        match src[i] {
            b'#' => {
                let start = i;
                while i < n && src[i] != b'\n' {
                    i += 1;
                }
                blank(&mut out, start, i);
            }
            c if c == b'\'' || c == b'"' => {
                let end = python_string_end(src, i);
                if end > i {
                    blank(&mut out, i, end);
                    literals.push(Span::new(i, end));
                }
                i = end;
            }
            c if is_ident_start(c) => {
                // A run of word characters may be a string prefix: `r'…'`,
                // `f"…"`, `rb'…'`. Only a prefix, so the identifier must be
                // immediately followed by the quote — `print(x)` is not one.
                let start = i;
                let mut j = i;
                while j < n && is_ident_byte(src[j]) {
                    j += 1;
                }
                if j < n && (src[j] == b'\'' || src[j] == b'"') && is_string_prefix(&src[start..j])
                {
                    let end = python_string_end(src, j);
                    blank(&mut out, start, end);
                    literals.push(Span::new(start, end));
                    i = end;
                } else {
                    i = j;
                }
            }
            _ => i += 1,
        }
    }

    Mask {
        masked: String::from_utf8_lossy(&out).into_owned(),
        pragmas: Vec::new(),
        literals,
        comments: Vec::new(),
    }
}

/// End offset of the Python string literal whose opening quote is at `open`.
///
/// The opening quote run decides the delimiter: three make a literal that may
/// span lines, one makes a literal that may not. A single-quoted literal that
/// reaches a newline ends *before* it — the quote was punctuation, not a
/// literal — so the newline survives and scanning resumes there.
fn python_string_end(src: &[u8], open: usize) -> usize {
    let n = src.len();
    let quote = src[open];
    let triple = open + 2 < n && src[open + 1] == quote && src[open + 2] == quote;
    let mut j = if triple { open + 3 } else { open + 1 };

    while j < n {
        match src[j] {
            b'\\' => j = (j + 2).min(n),
            c if c == quote => {
                if !triple {
                    return j + 1;
                }
                if j + 2 < n && src[j + 1] == quote && src[j + 2] == quote {
                    return j + 3;
                }
                j += 1;
            }
            // An unterminated single-quoted literal stops at the newline; a
            // triple-quoted one is *supposed* to cross them.
            b'\n' if !triple => return j,
            _ => j += 1,
        }
    }
    n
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

// ---- C-family masking ----

/// Mask for C-family source: `//` line comments, `/* */` block comments
/// (non-nesting), `"..."` strings, and `'...'` char literals.
fn c_family_mask(text: &str) -> Mask {
    let src = text.as_bytes();
    let n = src.len();
    let mut out = src.to_vec();
    let mut literals: Vec<Span> = Vec::new();
    let mut i = 0;

    while i < n {
        match src[i] {
            b'/' if i + 1 < n && src[i + 1] == b'/' => {
                let start = i;
                while i < n && src[i] != b'\n' {
                    i += 1;
                }
                blank(&mut out, start, i);
            }
            b'/' if i + 1 < n && src[i + 1] == b'*' => {
                let start = i;
                i += 2;
                while i + 1 < n && !(src[i] == b'*' && src[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(n);
                blank(&mut out, start, i);
            }
            b'"' => {
                let start = i;
                i = c_string_end(src, i);
                blank(&mut out, start, i);
                literals.push(Span::new(start, i));
            }
            b'\'' => {
                let start = i;
                i = c_char_end(src, i);
                blank(&mut out, start, i);
            }
            _ => i += 1,
        }
    }

    literals.sort();
    Mask {
        masked: String::from_utf8(out)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
        pragmas: Vec::new(),
        literals,
        comments: Vec::new(),
    }
}

fn c_string_end(src: &[u8], i: usize) -> usize {
    let n = src.len();
    let mut j = i + 1;
    while j < n {
        match src[j] {
            b'\\' => j = (j + 2).min(n),
            b'"' => return j + 1,
            b'\n' => return j,
            _ => j += 1,
        }
    }
    n
}

fn c_char_end(src: &[u8], i: usize) -> usize {
    let n = src.len();
    let mut j = i + 1;
    while j < n {
        match src[j] {
            b'\\' => j = (j + 2).min(n),
            b'\'' => return j + 1,
            b'\n' => return j,
            _ => j += 1,
        }
    }
    n
}

// ---- SQL masking ----

/// Mask for SQL: `--` line comments, `/* */` block comments (non-nesting),
/// and `'...'` single-quoted strings (doubled `''` is an escaped quote).
fn sql_mask(text: &str) -> Mask {
    let src = text.as_bytes();
    let n = src.len();
    let mut out = src.to_vec();
    let mut literals: Vec<Span> = Vec::new();
    let mut i = 0;

    while i < n {
        match src[i] {
            b'-' if i + 1 < n && src[i + 1] == b'-' => {
                let start = i;
                while i < n && src[i] != b'\n' {
                    i += 1;
                }
                blank(&mut out, start, i);
            }
            b'/' if i + 1 < n && src[i + 1] == b'*' => {
                let start = i;
                i += 2;
                while i + 1 < n && !(src[i] == b'*' && src[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(n);
                blank(&mut out, start, i);
            }
            b'\'' => {
                let start = i;
                i = sql_string_end(src, i);
                blank(&mut out, start, i);
                literals.push(Span::new(start, i));
            }
            _ => i += 1,
        }
    }

    literals.sort();
    Mask {
        masked: String::from_utf8(out)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
        pragmas: Vec::new(),
        literals,
        comments: Vec::new(),
    }
}

fn sql_string_end(src: &[u8], i: usize) -> usize {
    let n = src.len();
    let mut j = i + 1;
    while j < n {
        match src[j] {
            b'\'' => {
                if j + 1 < n && src[j + 1] == b'\'' {
                    j += 2;
                } else {
                    return j + 1;
                }
            }
            b'\n' => return j,
            _ => j += 1,
        }
    }
    n
}

// ---- Lua masking ----

fn lua_mask(text: &str) -> Mask {
    let src = text.as_bytes();
    let n = src.len();
    let mut out = src.to_vec();
    let mut literals: Vec<Span> = Vec::new();
    let mut i = 0;

    while i < n {
        match src[i] {
            b'-' if i + 1 < n && src[i + 1] == b'-' => {
                // Check for --[[ long comment ]]
                if i + 3 < n && src[i + 2] == b'[' && src[i + 3] == b'[' {
                    let start = i;
                    i += 4;
                    while i + 1 < n && !(src[i] == b']' && src[i + 1] == b']') { i += 1; }
                    i = (i + 2).min(n);
                    blank(&mut out, start, i);
                } else {
                    let start = i;
                    while i < n && src[i] != b'\n' { i += 1; }
                    blank(&mut out, start, i);
                }
            }
            b'[' if i + 1 < n && src[i + 1] == b'[' => {
                // Long string [[...]]
                let start = i;
                i += 2;
                while i + 1 < n && !(src[i] == b']' && src[i + 1] == b']') { i += 1; }
                i = (i + 2).min(n);
                blank(&mut out, start, i);
                literals.push(Span::new(start, i));
            }
            b'"' | b'\'' => {
                let quote = src[i];
                let start = i;
                i += 1;
                while i < n && src[i] != quote {
                    if src[i] == b'\\' { i += 1; }
                    if src[i] == b'\n' { break; }
                    i += 1;
                }
                if i < n { i += 1; }
                blank(&mut out, start, i);
                literals.push(Span::new(start, i));
            }
            _ => i += 1,
        }
    }

    literals.sort();
    Mask {
        masked: String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
        pragmas: Vec::new(), literals, comments: Vec::new(),
    }
}

// ---- R masking ----

fn r_mask(text: &str) -> Mask {
    let src = text.as_bytes();
    let n = src.len();
    let mut out = src.to_vec();
    let mut literals: Vec<Span> = Vec::new();
    let mut i = 0;

    while i < n {
        match src[i] {
            b'#' => {
                let start = i;
                while i < n && src[i] != b'\n' { i += 1; }
                blank(&mut out, start, i);
            }
            b'"' | b'\'' => {
                let quote = src[i];
                let start = i;
                i += 1;
                while i < n && src[i] != quote {
                    if src[i] == b'\\' { i += 1; }
                    if src[i] == b'\n' { break; }
                    i += 1;
                }
                if i < n { i += 1; }
                blank(&mut out, start, i);
                literals.push(Span::new(start, i));
            }
            _ => i += 1,
        }
    }

    literals.sort();
    Mask {
        masked: String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
        pragmas: Vec::new(), literals, comments: Vec::new(),
    }
}

// ---- Ruby masking ----

fn ruby_mask(text: &str) -> Mask {
    let src = text.as_bytes();
    let n = src.len();
    let mut out = src.to_vec();
    let mut literals: Vec<Span> = Vec::new();
    let mut i = 0;

    while i < n {
        match src[i] {
            b'#' => {
                let start = i;
                while i < n && src[i] != b'\n' { i += 1; }
                blank(&mut out, start, i);
            }
            b'=' if i + 5 < n && &src[i..i + 6] == b"=begin" => {
                let start = i;
                while i + 3 < n && &src[i..i + 4] != b"=end" { i += 1; }
                i = (i + 4).min(n);
                blank(&mut out, start, i);
            }
            b'"' | b'\'' => {
                let quote = src[i];
                let start = i;
                i += 1;
                while i < n && src[i] != quote {
                    if src[i] == b'\\' { i += 1; }
                    if src[i] == b'\n' && quote == b'\'' { break; }
                    i += 1;
                }
                if i < n { i += 1; }
                blank(&mut out, start, i);
                literals.push(Span::new(start, i));
            }
            _ => i += 1,
        }
    }

    literals.sort();
    Mask {
        masked: String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
        pragmas: Vec::new(), literals, comments: Vec::new(),
    }
}

// ---- JavaScript / TypeScript masking ----

/// One frame of the JavaScript masker's state stack.
///
/// The stack *is* the state. The interesting cases — a `}` closing a template
/// substitution, a `<` opening JSX inside a substitution, a `>` ending a tag
/// whose children are then prose — are precisely the ones a single scan
/// position cannot express.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum JsFrame {
    /// Ordinary code. `depth` counts `{`/`}` so a frame opened by `${` or a JSX
    /// `{` knows which `}` closes it; `ret` says where that lands.
    Code { depth: u32, ret: Ret },
    /// Template-literal text between backticks. `open` is the offset of the
    /// opening backtick, for the literal span.
    Template { open: usize },
    /// A JSX element's children: prose, not code.
    JsxChildren,
    /// Inside a JSX tag's markup: `<div className="x" onClick={f} />`.
    JsxTag {
        closing: bool,
        self_closing: bool,
        /// Byte offset of the `<`, so a misidentified tag can be restored.
        open: usize,
    },
}

/// Where a `}` that closes a [`JsFrame::Code`] frame returns to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ret {
    Root,
    Template,
    Jsx,
}

/// Keywords after which `/` opens a regular expression rather than dividing.
///
/// This is an allow-list rather than a deny-list because the deny side —
/// identifiers, numbers, `)`, `]`, literals — is what makes it safe: those can
/// end an expression, so a `/` after them is division. Getting that direction
/// wrong blanks real code, which is the one failure that cannot be recovered
/// from.
const REGEX_KEYWORDS: &[&[u8]] = &[
    b"await",
    b"case",
    b"delete",
    b"do",
    b"else",
    b"in",
    b"instanceof",
    b"new",
    b"of",
    b"return",
    b"throw",
    b"typeof",
    b"void",
    b"yield",
];

/// Top-level declaration keywords, used to resynchronise out of a JSX block that
/// was entered by mistake.
///
/// A misidentified JSX block — an unterminated `<div>`, a generic arrow function
/// in a `.tsx` file — would otherwise blank everything after it, and blanking
/// real structure is a far worse failure than a slightly short span. Column 0 is
/// the strongest available evidence that markup has ended and a module's
/// declarations have resumed.
const JSX_RESYNC: &[&[u8]] = &[
    b"class",
    b"declare",
    b"export",
    b"function",
    b"import",
    b"interface",
    b"namespace",
];

fn javascript_mask(text: &str, jsx: bool) -> Mask {
    let src = text.as_bytes();
    let n = src.len();
    let mut out = src.to_vec();
    let mut literals: Vec<Span> = Vec::new();
    let mut stack: Vec<JsFrame> = vec![JsFrame::Code {
        depth: 0,
        ret: Ret::Root,
    }];
    let mut i = 0usize;

    while i < n {
        // Resynchronise out of a misidentified JSX block. See [`JSX_RESYNC`].
        //
        // Only JSX frames are resynchronised, never a template frame: a
        // template literal's text is lexically unambiguous, so it needs no
        // rescue, and its content routinely *is* source code being generated —
        // a string holding `export function` at column 0 must not end the
        // literal.
        if jsx
            && in_jsx(&stack)
            && (i == 0 || src[i - 1] == b'\n')
            && starts_column0_decl(src, i)
        {
            while matches!(stack.last(), Some(JsFrame::JsxChildren | JsFrame::JsxTag { .. })) {
                stack.pop();
            }
            continue;
        }

        match *stack.last().unwrap() {
            JsFrame::Code { depth, ret } => match src[i] {
                b'/' if i + 1 < n && src[i + 1] == b'/' => {
                    let start = i;
                    while i < n && src[i] != b'\n' {
                        i += 1;
                    }
                    blank(&mut out, start, i);
                }
                b'/' if i + 1 < n && src[i + 1] == b'*' => {
                    let start = i;
                    i += 2;
                    while i < n && !(src[i] == b'*' && i + 1 < n && src[i + 1] == b'/') {
                        i += 1;
                    }
                    i = (i + 2).min(n);
                    blank(&mut out, start, i);
                }
                b'/' => match regex_end(src, i) {
                    Some(end) if expression_can_start(&out, i) => {
                        blank(&mut out, i, end);
                        i = end;
                    }
                    // Unterminated, or an ambiguous position: division.
                    _ => i += 1,
                },
                b'\'' | b'"' => {
                    let start = i;
                    i = string_end(src, i);
                    blank(&mut out, start, i);
                    if !in_template(&stack) {
                        literals.push(Span::new(start, i));
                    }
                }
                b'`' => {
                    let open = i;
                    blank(&mut out, i, i + 1);
                    i += 1;
                    stack.push(JsFrame::Template { open });
                }
                b'{' => {
                    if let Some(JsFrame::Code { depth, .. }) = stack.last_mut() {
                        *depth += 1;
                    }
                    i += 1;
                }
                b'}' => {
                    if depth > 0 {
                        if let Some(JsFrame::Code { depth, .. }) = stack.last_mut() {
                            *depth -= 1;
                        }
                        i += 1;
                    } else if ret == Ret::Root {
                        // A stray `}` at top level: keep it, it is real text a
                        // later line may be balanced against.
                        i += 1;
                    } else {
                        blank(&mut out, i, i + 1);
                        i += 1;
                        stack.pop();
                    }
                }
                b'<' if jsx => match jsx_enter(&out, src, i) {
                    Some(JsxStart::Fragment) => {
                        blank(&mut out, i, i + 2);
                        i += 2;
                        stack.push(JsFrame::JsxChildren);
                    }
                    Some(JsxStart::Tag) => {
                        i += 1;
                        stack.push(JsFrame::JsxTag {
                            closing: false,
                            self_closing: false,
                            open: i - 1,
                        });
                    }
                    None => i += 1,
                },
                _ => i += 1,
            },

            JsFrame::Template { open } => match src[i] {
                b'\\' => {
                    let end = (i + 2).min(n);
                    blank(&mut out, i, end);
                    i = end;
                }
                b'`' => {
                    blank(&mut out, i, i + 1);
                    i += 1;
                    // Only the outermost template records a span, so recorded
                    // literals never overlap each other.
                    if stack
                        .iter()
                        .filter(|f| matches!(f, JsFrame::Template { .. }))
                        .count()
                        == 1
                    {
                        literals.push(Span::new(open, i));
                    }
                    stack.pop();
                }
                b'$' if i + 1 < n && src[i + 1] == b'{' => {
                    blank(&mut out, i, i + 2);
                    i += 2;
                    stack.push(JsFrame::Code {
                        depth: 0,
                        ret: Ret::Template,
                    });
                }
                _ => {
                    let start = i;
                    while i < n && !matches!(src[i], b'`' | b'\\' | b'$') {
                        i += 1;
                    }
                    if i == start {
                        i += 1;
                    }
                    blank(&mut out, start, i);
                }
            },

            JsFrame::JsxChildren => match src[i] {
                b'<' if i + 1 < n && src[i + 1] == b'/' => {
                    i += 2;
                    stack.push(JsFrame::JsxTag {
                        closing: true,
                        self_closing: false,
                        open: i - 2,
                    });
                }
                b'<' if i + 1 < n && src[i + 1] == b'>' => {
                    blank(&mut out, i, i + 2);
                    i += 2;
                    stack.push(JsFrame::JsxChildren);
                }
                b'<' if i + 1 < n && is_tag_name_start(src[i + 1]) => {
                    i += 1;
                    stack.push(JsFrame::JsxTag {
                        closing: false,
                        self_closing: false,
                        open: i - 1,
                    });
                }
                b'{' => {
                    i += 1;
                    stack.push(JsFrame::Code {
                        depth: 0,
                        ret: Ret::Jsx,
                    });
                }
                _ => {
                    let start = i;
                    // Stop at a line start that opens a top-level declaration:
                    // that is the resynchronisation point the main loop tests
                    // for, and this inner scan would otherwise run straight over
                    // it and blank the entire rest of the module.
                    while i < n
                        && !matches!(src[i], b'<' | b'{')
                        && !(i > start && src[i - 1] == b'\n' && starts_column0_decl(src, i))
                    {
                        i += 1;
                    }
                    if i == start {
                        i += 1;
                    }
                    blank(&mut out, start, i);
                }
            },

            JsFrame::JsxTag {
                closing,
                self_closing,
                open,
            } => match src[i] {
                b'/' if i + 1 < n && src[i + 1] == b'>' => {
                    if let Some(JsFrame::JsxTag { self_closing, .. }) = stack.last_mut() {
                        *self_closing = true;
                    }
                    i += 1;
                }
                b'>' => {
                    i += 1;
                    if self_closing {
                        stack.pop();
                    } else if closing {
                        stack.pop();
                        // The children frame this tag closes.
                        if matches!(stack.last(), Some(JsFrame::JsxChildren)) {
                            stack.pop();
                        }
                    } else if let Some(top) = stack.last_mut() {
                        *top = JsFrame::JsxChildren;
                    }
                }
                b'"' | b'\'' => {
                    let start = i;
                    i = string_end(src, i);
                    blank(&mut out, start, i);
                    if !in_template(&stack) {
                        literals.push(Span::new(start, i));
                    }
                }
                b'{' => {
                    i += 1;
                    stack.push(JsFrame::Code {
                        depth: 0,
                        ret: Ret::Jsx,
                    });
                }
                // Nothing in a JSX attribute list can contain these, so this is
                // not a tag after all: restore every byte and rescan from just
                // after the `<`.
                b'(' | b')' | b'[' | b']' | b';' | b'}' => {
                    unblank(&mut out, src, open, i);
                    while let Some(f) = stack.last() {
                        if matches!(f, JsFrame::JsxTag { open: o, .. } if *o == open) {
                            break;
                        }
                        stack.pop();
                    }
                    stack.pop();
                    i = open + 1;
                }
                _ => i += 1,
            },
        }
    }

    literals.sort();
    Mask {
        masked: String::from_utf8(out)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
        pragmas: Vec::new(),
        literals,
        comments: Vec::new(),
    }
}

enum JsxStart {
    /// `<>…</>`
    Fragment,
    /// `<Name …>`
    Tag,
}

fn in_jsx(stack: &[JsFrame]) -> bool {
    stack
        .iter()
        .any(|f| matches!(f, JsFrame::JsxChildren | JsFrame::JsxTag { .. }))
}

fn in_template(stack: &[JsFrame]) -> bool {
    stack
        .iter()
        .any(|f| matches!(f, JsFrame::Template { .. }))
}

/// Does a JSX element start at the `<` at `i`?
///
/// Two independent tests, and both must pass:
///
/// * **May an expression begin here?** `<` after an identifier is a comparison
///   (`a<b`); in `useState<Foo>` it is a type argument. Only a position that
///   expects a value can open an element.
/// * **Does a tag follow?** A name, then one of `>`, `/`, whitespace, `.`
///   (member expression) or `:` (namespaced name). In `a<b&&c` the byte after
///   `b` is `&`, so it is not a tag; in `<div>` it is `>`.
///
/// The second test carries most of the weight: it rejects comparisons without
/// looking further, and the tag frame restores itself when an attribute list
/// turns out to be something else.
fn jsx_enter(out: &[u8], src: &[u8], i: usize) -> Option<JsxStart> {
    if !expression_can_start(out, i) {
        return None;
    }
    let n = src.len();
    let j = i + 1;
    if j >= n {
        return None;
    }
    if src[j] == b'>' {
        return Some(JsxStart::Fragment);
    }
    if !is_tag_name_start(src[j]) {
        return None;
    }
    let mut k = j;
    while k < n && (is_ident_byte(src[k]) || src[k] == b'.' || src[k] == b':') {
        k += 1;
    }
    match src.get(k) {
        Some(b'>') | Some(b'/') | Some(b' ') | Some(b'\t') | Some(b'\r') | Some(b'\n') => {
            Some(JsxStart::Tag)
        }
        _ => None,
    }
}

/// May an expression begin at byte `i`?
///
/// Reads backwards over the *masked* text, which is why comments and literals
/// need no special case: they are already spaces, so the scan sees through them
/// to the token that actually precedes.
fn expression_can_start(out: &[u8], i: usize) -> bool {
    let mut j = i;
    while j > 0 {
        j -= 1;
        let c = out[j];
        if matches!(c, b' ' | b'\t' | b'\r' | b'\n') {
            continue;
        }
        if is_ident_byte(c) {
            let mut start = j;
            while start > 0 && is_ident_byte(out[start - 1]) {
                start -= 1;
            }
            return REGEX_KEYWORDS.contains(&&out[start..j + 1]);
        }
        // `a++ / b` and `a-- / b` are division; a lone `+`/`-` is a binary
        // operator, so a regex may follow. Parity separates the two.
        if c == b'+' || c == b'-' {
            let mut start = j;
            while start > 0 && out[start - 1] == c {
                start -= 1;
            }
            return (j - start + 1) % 2 == 1;
        }
        return matches!(
            c,
            b'(' | b'['
                | b'{'
                | b','
                | b';'
                | b':'
                | b'?'
                | b'='
                | b'!'
                | b'&'
                | b'|'
                | b'*'
                | b'%'
                | b'^'
                | b'~'
                | b'<'
                | b'>'
        );
    }
    true
}

/// End of the string literal starting at `i` (on its opening quote).
fn string_end(src: &[u8], i: usize) -> usize {
    let quote = src[i];
    let n = src.len();
    let mut j = i + 1;
    while j < n {
        match src[j] {
            b'\\' => j = (j + 2).min(n),
            c if c == quote => return j + 1,
            // Unterminated: stop at the newline so one stray quote cannot blank
            // the rest of the file.
            b'\n' => return j,
            _ => j += 1,
        }
    }
    n
}

/// End of the regular-expression literal starting at `i`, if it is one.
///
/// `None` when the line ends first, which the caller treats as "not a regex": an
/// unterminated regex literal is nearly always a division sign.
fn regex_end(src: &[u8], i: usize) -> Option<usize> {
    let n = src.len();
    let mut j = i + 1;
    let mut in_class = false;
    while j < n {
        match src[j] {
            b'\\' => j = (j + 2).min(n),
            b'\n' => return None,
            b'[' => {
                in_class = true;
                j += 1;
            }
            b']' => {
                in_class = false;
                j += 1;
            }
            b'/' if !in_class => {
                j += 1;
                while j < n && is_ident_byte(src[j]) {
                    j += 1;
                }
                return Some(j);
            }
            _ => j += 1,
        }
    }
    None
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b >= 0x80
}

fn is_tag_name_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$' || b >= 0x80
}

fn starts_column0_decl(src: &[u8], at: usize) -> bool {
    let rest = &src[at..];
    JSX_RESYNC.iter().any(|kw| match rest.strip_prefix(*kw) {
        Some(after) => {
            // A keyword must be a whole word: `className` is not `class`, and
            // reading it as one would resynchronise out of a live JSX block.
            !matches!(after.first(), Some(c) if is_ident_byte(*c))
        }
        None => false,
    })
}

fn unblank(out: &mut [u8], src: &[u8], start: usize, end: usize) {
    let lo = start.min(out.len());
    let hi = end.min(src.len());
    if lo < hi {
        out[lo..hi].copy_from_slice(&src[lo..hi]);
    }
}

// ---- Rust masking ----

/// Mask for Rust source: `//`, nested `/* */`, strings, raw strings, and the
/// char-literal / lifetime ambiguity.
///
/// Rust is lexically gentler than C in one respect and harder in three:
///
/// * **Block comments nest.** `/* a /* b */ c */` is one comment, unlike C. A
///   non-nesting scanner stops at the inner `*/` and then reads ` c */` as
///   code, which is exactly where a doc example like `impl Foo for Bar` lives.
/// * **Raw strings have a hash count.** `r"…"` ends at the next `"`, but
///   `r#"…"#` ends only at `"#`, and `br##"…"##` at `"##`. Treating `r#"` as a
///   plain string ends the literal at the first `"` inside it, which in practice
///   is the first doc example's quote — after which the remainder is scanned as
///   code. And the count is not always non-zero: `r#"…"#` and `r"…"` are
///   different literals, so the count has to be *read*, not assumed.
/// * **`'` is a char literal or a lifetime.** `'a'` is a literal and is
///   blanked; `'a` in `&'a str` is a lifetime and must survive. This is the same
///   trap class as Haskell primes, and it is solved the same way: look for the
///   closing quote before deciding. A lifetime has no `'` two bytes on, so
///   `&'a str` and `Foo<'_>` cannot be mistaken for literals — while `'a'`,
///   `'\n'` and `'🙂'` all can.
///
/// Nothing else is special-cased. Generic parameters (`Vec<Option<T>>`) and
/// comparison operators both stay in the masked text and are told apart by the
/// summarizer, which has the declaration grammar needed to do it. Blanking is
/// the unrecoverable direction: a `>` inside a blanked region cannot be counted.
fn rust_mask(text: &str) -> Mask {
    let src = text.as_bytes();
    let n = src.len();
    let mut out = src.to_vec();
    let mut literals: Vec<Span> = Vec::new();
    let mut comments: Vec<Comment> = Vec::new();
    let mut i = 0usize;

    while i < n {
        // A literal prefix (`r`, `b`, `c`, `br`) is only a prefix at a token
        // boundary, which `rust_literal_at` checks. A bare `'` never is one.
        if let Some((start, end, kind)) = rust_literal_at(src, i) {
            blank(&mut out, start, end);
            literals.push(Span::new(start, end));
            debug_assert!(matches!(kind, RustLiteral::Quoted | RustLiteral::Raw));
            i = end.max(i + 1);
            continue;
        }
        match src[i] {
            b'/' if i + 1 < n && src[i + 1] == b'/' => {
                let start = i;
                while i < n && src[i] != b'\n' {
                    i += 1;
                }
                comments.push(Comment {
                    span: Span::new(start, i),
                    inner: src.get(start + 2) == Some(&b'!'),
                });
                blank(&mut out, start, i);
            }
            b'/' if i + 1 < n && src[i + 1] == b'*' => {
                // Nested: `/* /* */ */` is one comment. The depth count is the
                // whole difference from C, and getting it wrong leaves the tail
                // of a commented-out doc example being scanned as code.
                let start = i;
                let mut depth = 1usize;
                i += 2;
                while i < n {
                    if src[i] == b'/' && i + 1 < n && src[i + 1] == b'*' {
                        depth += 1;
                        i += 2;
                    } else if src[i] == b'*' && i + 1 < n && src[i + 1] == b'/' {
                        depth -= 1;
                        i += 2;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
                comments.push(Comment {
                    span: Span::new(start, i),
                    inner: src.get(start + 2) == Some(&b'!'),
                });
                blank(&mut out, start, i);
            }
            b'\'' => match rust_char_end(src, i) {
                Some(end) => {
                    blank(&mut out, i, end);
                    i = end;
                }
                // A lifetime or a loop label: real code, kept.
                None => i += 1,
            },
            _ => i += 1,
        }
    }

    literals.sort();
    Mask {
        masked: String::from_utf8(out)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
        pragmas: Vec::new(),
        literals,
        comments,
    }
}

/// Which flavour of literal a Rust span is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RustLiteral {
    /// `"…"` and its `b` / `c` prefixed forms.
    Quoted,
    /// `r"…"`, `r#"…"#`, `br##"…"##`.
    Raw,
}

/// The string literal starting at `i`, if one does.
///
/// Returns the span and its flavour. The prefix recognition is the load-bearing
/// part: `r"#"` is a raw string whose hash count is *zero*, so it ends at the
/// next `"` — a scanner that saw `r#` and demanded `"#` would blank the rest of
/// the file.
fn rust_literal_at(src: &[u8], i: usize) -> Option<(usize, usize, RustLiteral)> {
    let n = src.len();
    // A prefix only counts at a token boundary: `attr`, `char` and `bytes` all
    // contain the prefix letters, and none of them opens a literal.
    if i > 0 && is_ident_byte(src[i - 1]) {
        return None;
    }
    let mut j = i;
    match src.get(j) {
        Some(b'b') | Some(b'c') => match src.get(j + 1) {
            // `br"…"` / `cr"…"` continue into the raw path below.
            Some(b'r') => j += 1,
            // `b"…"` / `c"…"` are ordinary quoted strings.
            Some(b'"') => j += 1,
            // `b'a'` is a byte literal, which the char path owns; anything else
            // is just an identifier beginning with `b` or `c`.
            _ => return None,
        },
        _ => {}
    }

    if src.get(j) == Some(&b'r') {
        let mut k = j + 1;
        // The hash count decides the terminator, so it is read, not assumed.
        let mut hashes = 0usize;
        while src.get(k) == Some(&b'#') {
            hashes += 1;
            k += 1;
        }
        if src.get(k) != Some(&b'"') {
            // Not a raw string after all: `r`, `r#ty`, a lone `br` at the end of
            // a token.
            return None;
        }
        let body = k + 1;
        let mut p = body;
        let mut resync: Option<usize> = None;
        while p < n {
            if src[p] == b'\n' && resync.is_none() && rust_resync(src, p + 1) {
                resync = Some(p);
            }
            if src[p] != b'"' {
                p += 1;
                continue;
            }
            let mut h = 0usize;
            while h < hashes && src.get(p + 1 + h) == Some(&b'#') {
                h += 1;
            }
            if h == hashes {
                return Some((i, p + 1 + hashes, RustLiteral::Raw));
            }
            // Too few hashes: this `"` is content, not the terminator.
            p += 1 + h;
        }
        // Unterminated. A raw string may legally contain newlines, so the only
        // recovery point is the first column-0 declaration; see [`rust_resync`]
        // and [`rust_quoted`] for why that point is a fallback rather than a
        // stop condition.
        return Some((i, resync.unwrap_or(n), RustLiteral::Raw));
    }

    if src.get(j) != Some(&b'"') {
        return None;
    }
    let mut p = j + 1;
    let mut resync: Option<usize> = None;
    while p < n {
        match src[p] {
            b'\\' => p = (p + 2).min(n),
            b'"' => return Some((i, p + 1, RustLiteral::Quoted)),
            // A Rust string may contain newlines — SQL, JSON fixtures, and a
            // test's expected output all do — so a newline never ends one. But a
            // column-0 declaration keyword is where an *unterminated* string
            // should stop, so the first such line is remembered and used only if
            // the literal never closes. See [`rust_resync`].
            b'\n' if resync.is_none() && rust_resync(src, p + 1) => {
                resync = Some(p);
                p += 1;
            }
            _ => p += 1,
        }
    }
    Some((i, resync.unwrap_or(n), RustLiteral::Quoted))
}

/// Keywords that can only begin a declaration, used to resynchronise out of an
/// unterminated string.
///
/// A Rust string may legitimately span lines, so a newline cannot end one. But an
/// *unterminated* string — a file mid-edit, a stray quote in a doc example —
/// would otherwise blank the rest of the module, and blanking real structure is
/// a far worse failure than a slightly short span. A column-0 declaration
/// keyword is proof that the literal ended at the previous line.
const RUST_RESYNC: &[&[u8]] = &[
    b"use",
    b"mod",
    b"pub",
    b"struct",
    b"enum",
    b"trait",
    b"impl",
    b"fn",
    b"type",
    b"const",
    b"static",
    b"extern",
    b"macro_rules",
];

/// Does a column-0 declaration begin at `at`?
fn rust_resync(src: &[u8], at: usize) -> bool {
    let rest = &src[at.min(src.len())..];
    RUST_RESYNC.iter().any(|kw| match rest.strip_prefix(*kw) {
        Some(after) => match after.first() {
            // A keyword must be a whole word: `module` is not `mod`, and
            // `function` is not `fn`.
            Some(c) => !is_ident_byte(*c),
            None => true,
        },
        None => false,
    })
}

/// End offset of the char literal at `i`, or `None` when it is a lifetime.
///
/// The `'a` ambiguity from the issue, resolved the way Haskell primes are: a
/// char literal is *closed*. `'a'` has a quote two bytes on; `&'a str` does not,
/// and neither does `'_` in `Foo<'_>`. Looking for the closing quote is enough
/// to tell them apart without any grammar.
///
/// Three shapes, in the order they are tried: an escape (`'\n'`, `'\''`,
/// `'\u{1F600}'`), a single ASCII byte (`'a'`, `'.'`), and one multi-byte scalar
/// (`'é'`, `'🙂'`).
fn rust_char_end(src: &[u8], i: usize) -> Option<usize> {
    let n = src.len();
    match src.get(i + 1).copied() {
        Some(b'\\') => {
            // An escape sequence, then a quote. Bounded so a stray backslash
            // cannot scan far; a real escape is short even in its `\u{…}` form.
            let limit = n.min(i + 12);
            let mut j = i + 2;
            while j < limit {
                match src[j] {
                    b'\'' => return Some(j + 1),
                    // An escape cannot cross a newline, so an unterminated one
                    // is lifetime-shaped and stays as code.
                    b'\n' => return None,
                    _ => j += 1,
                }
            }
            None
        }
        Some(first) if first < 0x80 => {
            // One byte, then the closing quote. `'\''` reaches here only
            // through the escape branch above, so a bare `'''` is not a literal.
            if first != b'\n' && src.get(i + 2) == Some(&b'\'') {
                Some(i + 3)
            } else {
                None
            }
        }
        Some(first) => {
            // One multi-byte scalar, then the closing quote. `utf8_len` gives
            // the sequence length, so the quote is at a known offset rather than
            // searched for — `'é'` is three bytes of char, and searching for the
            // next `'` would walk into the following lifetime.
            let after = i + 1 + utf8_len(first);
            if after < n && src[after] == b'\'' {
                Some(after + 1)
            } else {
                None
            }
        }
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- Rust ----

    #[test]
    fn rust_masks_line_and_nested_block_comments() {
        let src = "// fn fake() {}\n/* outer /* inner impl X for Y */ still */\nfn real() {}\n";
        let m = Mask::rust(src);
        assert!(!m.masked().contains("fake"), "{}", m.masked());
        // The nesting rule: a non-nesting scanner stops at the inner `*/` and
        // leaves ` still */` behind, which is exactly where a doc example sits.
        assert!(!m.masked().contains("inner"), "{}", m.masked());
        assert!(!m.masked().contains("still"), "{}", m.masked());
        assert!(m.masked().contains("fn real"), "{}", m.masked());
        assert_eq!(m.masked().len(), src.len(), "masking must preserve length");
    }

    #[test]
    fn rust_masks_raw_strings_by_hash_count() {
        // The hash count decides the terminator. `r#"…"#` must not end at the
        // first `"` inside it, and `r"…"` must not demand a `#` that is not
        // there.
        let src = "let a = r#\"struct Fake { x: \" }\"#;\nlet b = br##\"fn AlsoFake \"##;\nlet c = r\"fn PlainFake\";\nfn real() {}\n";
        let m = Mask::rust(src);
        for fake in ["Fake", "AlsoFake", "PlainFake"] {
            assert!(!m.masked().contains(fake), "{fake} leaked: {}", m.masked());
        }
        assert!(m.masked().contains("fn real"), "{}", m.masked());
        assert_eq!(m.literals().len(), 3);
    }

    #[test]
    fn rust_raw_string_with_zero_hashes() {
        // `r"#"` is a raw string containing one hash, not a hash-prefixed
        // literal. A scanner that treats `r#` as the prefix blanks the file.
        let src = "let s = r\"#\";\nfn real() {}\n";
        let m = Mask::rust(src);
        assert!(m.masked().contains("fn real"), "{}", m.masked());
    }

    #[test]
    fn rust_char_literal_versus_lifetime() {
        // The issue's `'a` trap, the same class as Haskell primes.
        let src = "fn f<'a>(x: &'a str) -> char { 'q' }\nfn g(c: char) -> bool { c == '\\n' }\n";
        let m = Mask::rust(src);
        assert!(m.masked().contains("'a"), "lifetimes must survive: {}", m.masked());
        assert!(!m.masked().contains("'q'"), "{}", m.masked());
        assert!(!m.masked().contains("'\\n'"), "{}", m.masked());
        assert!(m.masked().contains("fn f"), "{}", m.masked());
        assert!(m.masked().contains("fn g"), "{}", m.masked());
    }

    #[test]
    fn rust_char_literal_versus_label() {
        // `'outer: loop` is a loop label, not a char literal.
        let src = "'outer: loop { break 'outer; }\nfn real() {}\n";
        let m = Mask::rust(src);
        assert!(m.masked().contains("'outer"), "{}", m.masked());
        assert!(m.masked().contains("fn real"), "{}", m.masked());
    }

    #[test]
    fn rust_multibyte_char_literal_is_masked() {
        let src = "let e = 'é';\nlet s = '🙂';\nfn real() {}\n";
        let m = Mask::rust(src);
        assert!(!m.masked().contains("'é'"), "{}", m.masked());
        assert!(!m.masked().contains("'🙂'"), "{}", m.masked());
        assert!(m.masked().contains("fn real"), "{}", m.masked());
    }

    #[test]
    fn rust_identifiers_ending_in_r_are_not_raw_strings() {
        // `char` ends in `r`, `attr` contains `r`: neither opens a literal.
        let src = "fn f(attr: char) {}\nfn real() {}\n";
        let m = Mask::rust(src);
        assert!(m.masked().contains("fn f(attr: char)"), "{}", m.masked());
        assert!(m.masked().contains("fn real"), "{}", m.masked());
    }

    #[test]
    fn rust_a_terminated_multiline_string_keeps_its_fixture_code() {
        // A string whose *content* is Rust source is common in tests. The
        // column-0 resync point must not truncate a literal that does close:
        // doing so ends the string early and scans the rest of the expected
        // output as real code, which mis-nests every bracket after it.
        let src = "fn t() {\n    let s = \"\\nfn fake() {}\nfn fake2() {}\n\";\n    assert!(s.len() > 0);\n}\nfn real() {}\n";
        let m = Mask::rust(src);
        assert!(!m.masked().contains("fake"), "the literal leaked: {}", m.masked());
        assert!(m.masked().contains("fn real"), "{}", m.masked());
    }

    #[test]
    fn rust_an_unterminated_string_resyncs_at_a_column0_declaration() {
        // The other direction: a string that never closes must not blank the
        // rest of the module, so the first column-0 declaration ends it.
        let src = "fn a() {\n    let s = \"open\n\nfn after_the_break() {}\n";
        let m = Mask::rust(src);
        assert!(m.masked().contains("fn after_the_break"), "{}", m.masked());
    }

    #[test]
    fn rust_literal_spans_are_recorded() {
        let src = "use crate::x;\nconst A: &str = \"hello\";\n";
        let m = Mask::rust(src);
        assert_eq!(m.literals().len(), 1);
        assert_eq!(&src[m.literals()[0].start..m.literals()[0].end], "\"hello\"");
    }

    // ---- JavaScript / TypeScript ----

    #[test]
    fn js_masks_comments_and_strings() {
        let src = "const a = 'interface Fake';\n// interface AlsoFake\nconst b = 1;\n";
        let m = Mask::javascript(src, false);
        assert!(!m.masked().contains("Fake"), "{}", m.masked());
        assert!(m.masked().contains("const b"));
        assert_eq!(m.masked().len(), src.len(), "masking must preserve length");
        assert_eq!(m.literals().len(), 1);
    }

    #[test]
    fn js_template_text_is_data_but_substitutions_are_code() {
        // The whole point of the `${}` rule: the words around it are data, the
        // expression inside it is real code and must survive masking.
        let src = "const s = `interface NotThis ${class RealCode}`;\n";
        let m = Mask::javascript(src, false);
        assert!(!m.masked().contains("NotThis"), "{}", m.masked());
        assert!(m.masked().contains("class RealCode"), "{}", m.masked());
    }

    #[test]
    fn js_nested_template_substitutions_are_tracked() {
        // Three levels deep: legal JavaScript, common inside template-driven
        // code generation, and impossible for a single scan position to track.
        let src = "const s = `one${ `two${ `three` }` }four`;\nconst after = 1;\n";
        let m = Mask::javascript(src, false);
        for text in ["one", "two", "three", "four"] {
            assert!(!m.masked().contains(text), "{text} leaked: {}", m.masked());
        }
        assert!(m.masked().contains("const after"), "{}", m.masked());
    }

    #[test]
    fn js_regex_is_masked_after_an_operator_but_division_is_not() {
        // `= /re/` is a regex; `a / b` is division. Distinguishing them is what
        // keeps a regex body from being read as code.
        let src = "const re = /class Fake/gi;\nconst d = a / b;\n";
        let m = Mask::javascript(src, false);
        assert!(!m.masked().contains("Fake"), "{}", m.masked());
        assert!(m.masked().contains("a / b"), "{}", m.masked());
    }

    #[test]
    fn js_regex_after_return_and_paren() {
        let src = "function f() { return /x/.test(s); }\nconst y = (/z/);\n";
        let m = Mask::javascript(src, false);
        assert!(!m.masked().contains("x/"), "{}", m.masked());
        assert!(!m.masked().contains("z/"), "{}", m.masked());
    }

    #[test]
    fn js_unterminated_string_stops_at_the_newline() {
        let src = "const a = \"open\nconst b = 1;\n";
        let m = Mask::javascript(src, false);
        assert!(m.masked().contains("const b"), "{}", m.masked());
    }

    #[test]
    fn jsx_text_is_prose_not_code() {
        // The hard case from the issue. The apostrophe in the children must not
        // open a string, and the words must not be read as code.
        let src = "<p>Don't panic // not a comment</p>;\nconst after = 1;\n";
        let m = Mask::javascript(src, true);
        assert!(!m.masked().contains("panic"), "{}", m.masked());
        assert!(m.masked().contains("const after"), "{}", m.masked());
    }

    #[test]
    fn jsx_expression_children_are_code() {
        let src = "<div>{items.map(i => <span>{i}</span>)}</div>;\nconst after = 1;\n";
        let m = Mask::javascript(src, true);
        assert!(m.masked().contains("items.map"), "{}", m.masked());
        assert!(m.masked().contains("const after"), "{}", m.masked());
    }

    #[test]
    fn comparisons_are_not_jsx() {
        // `a<b` must not open an element; otherwise everything after it is
        // blanked as children text.
        let src = "const ok = a<b && c>d;\nconst after = 1;\n";
        let m = Mask::javascript(src, true);
        assert!(m.masked().contains("a<b"), "{}", m.masked());
        assert!(m.masked().contains("const after"), "{}", m.masked());
    }

    #[test]
    fn generic_call_is_not_jsx() {
        // `useState<Foo>(x)` in a `.tsx` file: the `<` is a type argument, not
        // an element. `(` cannot appear in an attribute list, so the tag frame
        // restores itself.
        let src = "const [v, setV] = useState<Foo>(initial);\nconst after = 1;\n";
        let m = Mask::javascript(src, true);
        assert!(m.masked().contains("useState"), "{}", m.masked());
        assert!(m.masked().contains("const after"), "{}", m.masked());
    }

    // ---- Python ----

    #[test]
    fn python_masks_comments_and_strings() {
        let src = "x = 1  # def fake(): pass\ny = 'class AlsoFake'\nz = 2\n";
        let m = Mask::python(src);
        assert!(!m.masked().contains("fake"), "{}", m.masked());
        assert!(!m.masked().contains("AlsoFake"), "{}", m.masked());
        assert!(m.masked().contains("z = 2"), "{}", m.masked());
        assert_eq!(m.masked().len(), src.len(), "masking must preserve length");
        assert_eq!(m.literals().len(), 1);
    }

    #[test]
    fn python_triple_quotes_span_lines() {
        // The case masking exists for: a docstring holding a column-0 `def`.
        let src = "def f():\n    \"\"\"Doc.\n\ndef fake(): pass\n\"\"\"\n    return 1\n";
        let m = Mask::python(src);
        assert!(!m.masked().contains("fake"), "{}", m.masked());
        assert!(m.masked().contains("def f"), "{}", m.masked());
        assert!(m.masked().contains("return 1"), "{}", m.masked());
        assert_eq!(
            m.masked().matches('\n').count(),
            src.matches('\n').count(),
            "newlines must survive so offsets do not shift"
        );
    }

    #[test]
    fn python_raw_and_prefixed_strings_are_literals() {
        // A raw string's backslash is literal, so the scan must not treat `\` as
        // an escape of the closing quote — and `f"…"` is a literal too, even
        // though its substitution is an expression.
        let src = "a = r\"C:\\new\\def\"\nb = f\"def {name}(): pass\"\nc = rb'\\x00'\nd = 1\n";
        let m = Mask::python(src);
        for leaked in ["def\\", "{name}", "\\x00"] {
            assert!(
                !m.masked().contains(leaked),
                "{leaked} leaked: {}",
                m.masked()
            );
        }
        assert!(m.masked().contains("d = 1"), "{}", m.masked());
        assert_eq!(m.literals().len(), 3);
    }

    #[test]
    fn python_hash_inside_a_string_is_not_a_comment() {
        let src = "s = \"value # not a comment\"\nt = 1\n";
        let m = Mask::python(src);
        assert!(!m.masked().contains("not a comment"), "{}", m.masked());
        assert!(m.masked().contains("t = 1"), "{}", m.masked());
    }

    #[test]
    fn python_unterminated_single_quote_stops_at_the_newline() {
        // A stray apostrophe must not blank the rest of the file.
        let src = "x = 'open\ndef after(): pass\n";
        let m = Mask::python(src);
        assert!(m.masked().contains("def after"), "{}", m.masked());
    }

    #[test]
    fn python_triple_quoted_literal_records_its_span() {
        // The summarizer needs the boundaries, not just the blanking: a line
        // inside a literal is not a dedent.
        let src = "a = \"\"\"one\ntwo\"\"\"\nb = 1\n";
        let m = Mask::python(src);
        assert_eq!(m.literals().len(), 1);
        let span = m.literals()[0];
        assert_eq!(&src[span.start..span.end], "\"\"\"one\ntwo\"\"\"");
    }

    #[test]
    fn jsx_resyncs_on_a_column0_declaration() {
        // An unterminated element must not blank the rest of the module.
        let src = "const App = () => (\n  <div>\n    <p>hi\n\nexport function after() {}\n";
        let m = Mask::javascript(src, true);
        assert!(m.masked().contains("export function after"), "{}", m.masked());
    }

    #[test]
    fn jsx_attribute_strings_are_literals() {
        let src = "const a = <Foo bar=\"baz\" />;\n";
        let m = Mask::javascript(src, true);
        assert!(!m.masked().contains("baz"), "{}", m.masked());
        assert_eq!(m.literals().len(), 1);
    }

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
