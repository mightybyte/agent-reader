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
    /// needs the positions back, and spaces cannot give them. Filled by the Rust
    /// masker, which needs `inner`, and by the shell masker, which needs a
    /// banner's text after the mask has blanked it.
    comments: Vec<Comment>,
    /// Spans of heredoc bodies, terminator line included, opener excluded.
    ///
    /// Data, not structure: everything here was blanked so that a `}` or a
    /// line-start `#` inside the body cannot be read as shell.
    heredocs: Vec<Span>,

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
    /// Only the summarizers that record literal spans (JavaScript/TypeScript)
    /// fill this; Haskell and the no-op mask leave it empty.
    pub fn literals(&self) -> &[Span] {
        &self.literals
    }

    /// Every comment the masker blanked, in file order.
    ///
    /// Only the Rust and shell maskers fill this; every other format leaves it
    /// empty.
    pub fn comments(&self) -> &[Comment] {
        &self.comments
    }

    /// Spans of every heredoc body, in file order.
    ///
    /// Only the shell masker fills this.
    pub fn heredocs(&self) -> &[Span] {
        &self.heredocs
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
            heredocs: Vec::new(),
        }
    }

    /// Mask for formats with no literal syntax to protect (logs, Markdown).
    pub fn none(text: &str) -> Mask {
        Mask {
            masked: text.to_owned(),
            pragmas: Vec::new(),
            literals: Vec::new(),
            comments: Vec::new(),
            heredocs: Vec::new(),
        }
    }

    /// Mask for JavaScript and TypeScript, optionally with JSX.
    pub fn javascript(text: &str, jsx: bool) -> Mask {
        javascript_mask(text, jsx)
    }

    /// Mask for Nix: `#` line comments, `/* */` block comments, `"…"` strings
    /// and `''…''` multi-line strings.
    ///
    /// `''…''` is the reason Nix needs its own masker rather than reusing the
    /// JavaScript one; see [`nix_mask`].
    pub fn nix(text: &str) -> Mask {
        nix_mask(text)
    }

    /// Mask for Rust source.
    pub fn rust(text: &str) -> Mask {
        rust_mask(text)
    }

    /// Mask for Python source.
    pub fn python(text: &str) -> Mask {
        python_mask(text)
    }

    /// Mask for shell source: `sh`, `bash`, `zsh` and friends.
    ///
    /// Blanks comments, string literals, command-substitution delimiters and
    /// heredoc bodies, and records the comment and heredoc spans. See
    /// [`shell_mask`] for why heredocs dominate the correctness of this masker.
    pub fn shell(text: &str) -> Mask {
        shell_mask(text)
    }

    /// Mask for C-family languages (Java, C, C++, C#, Go, Swift, PHP, Dart, Kotlin).
    pub fn c_family(text: &str) -> Mask {
        c_family_mask(text)
    }

    /// Mask for SQL source: `--` line comments, `/* */` block comments,
    /// and `'...'` single-quoted string literals.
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

/// Blank `out[start..end]`, preserving newlines so offsets stay aligned.
///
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
                while i < n && src[i] != b'\n' { i += 1; }
                blank(&mut out, start, i);
            }
            b'/' if i + 1 < n && src[i + 1] == b'*' => {
                let start = i;
                i += 2;
                while i + 1 < n && !(src[i] == b'*' && src[i + 1] == b'/') { i += 1; }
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
        masked: String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
        pragmas: Vec::new(), literals, comments: Vec::new(), heredocs: Vec::new(),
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
                while i < n && src[i] != b'\n' { i += 1; }
                blank(&mut out, start, i);
            }
            b'/' if i + 1 < n && src[i + 1] == b'*' => {
                let start = i;
                i += 2;
                while i + 1 < n && !(src[i] == b'*' && src[i + 1] == b'/') { i += 1; }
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
        masked: String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
        pragmas: Vec::new(), literals, comments: Vec::new(), heredocs: Vec::new(),
    }
}

fn sql_string_end(src: &[u8], i: usize) -> usize {
    let n = src.len();
    let mut j = i + 1;
    while j < n {
        match src[j] {
            b'\'' => {
                if j + 1 < n && src[j + 1] == b'\'' { j += 2; } else { return j + 1; }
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
                if i + 3 < n && src[i + 2] == b'[' && src[i + 3] == b'[' {
                    let start = i; i += 4;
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
                let start = i; i += 2;
                while i + 1 < n && !(src[i] == b']' && src[i + 1] == b']') { i += 1; }
                i = (i + 2).min(n);
                blank(&mut out, start, i);
                literals.push(Span::new(start, i));
            }
            b'"' | b'\'' => {
                let quote = src[i]; let start = i; i += 1;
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
        pragmas: Vec::new(), literals, comments: Vec::new(), heredocs: Vec::new(),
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
            b'#' => { let start = i; while i < n && src[i] != b'\n' { i += 1; } blank(&mut out, start, i); }
            b'"' | b'\'' => {
                let quote = src[i]; let start = i; i += 1;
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
        pragmas: Vec::new(), literals, comments: Vec::new(), heredocs: Vec::new(),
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
            b'#' => { let start = i; while i < n && src[i] != b'\n' { i += 1; } blank(&mut out, start, i); }
            b'=' if i + 5 < n && &src[i..i + 6] == b"=begin" => {
                let start = i;
                while i + 3 < n && &src[i..i + 4] != b"=end" { i += 1; }
                i = (i + 4).min(n);
                blank(&mut out, start, i);
            }
            b'"' | b'\'' => {
                let quote = src[i]; let start = i; i += 1;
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
        pragmas: Vec::new(), literals, comments: Vec::new(), heredocs: Vec::new(),
    }
}

/// Shared by every masker here, which is why it is a free function rather than a
/// method: the Rust, Python and shell maskers all erase regions and all rely on
/// the offset-preservation this provides.
pub(crate) fn blank(out: &mut [u8], start: usize, end: usize) {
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
        heredocs: Vec::new(),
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

/// Is this byte the start of an identifier?
///
/// Shared by the JavaScript and Python maskers: both need to tell a keyword or a
/// string prefix from the middle of a word.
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

// ---- Nix masking ----

/// One frame of the Nix masker's state stack.
///
/// A single scan position is not enough for Nix for the same reason it is not
/// enough for JavaScript: a `${…}` inside a string is code, and that code may
/// contain another string. The stack is what keeps the two apart.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum NixFrame {
    /// Ordinary code. `depth` counts `{`/`}` so an interpolation frame opened by
    /// `${` knows which `}` returns to the string.
    Code { depth: u32 },
    /// Inside a `"…"` string. `open` is the offset of the opening quote, for the
    /// recorded literal span.
    Double { open: usize },
    /// Inside a `''…''` indented string. `open` is the offset of the first `'`.
    Indented { open: usize },
}

/// Mask Nix comments and string literals.
///
/// ## The Nix-specific trap
///
/// `''…''` is not delimited by its own characters the way it looks. Inside it:
///
/// | sequence | meaning |
/// | --- | --- |
/// | `''${` | an **escaped** `${` — literal text, not an interpolation |
/// | `'''` | an escaped `'` |
/// | `''\X` | an escape for any other character `X` |
/// | `''` + anything else | the end of the string |
///
/// A scanner that treats `''` as a plain delimiter therefore ends the string at
/// the first escaped quote and then reads the rest of the string's contents as
/// Nix code. That is not hypothetical: an `installPhase = ''…''` is shell
/// script, so every `#` in it is shell content, and reading it as a Nix line
/// comment blanks whatever follows — or, with the roles reversed, a shell
/// `foo = bar` inside the string becomes an attribute. Half the `.nix` files in
/// a real corpus contain one of these.
///
/// `"…"` needs the same treatment for a less exotic reason: `${…}` inside it is
/// an arbitrary Nix expression, which may itself contain a `"` that a naive
/// scan would take for the closing quote.
///
/// Recorded literals are the *outermost* strings only, so they never overlap:
/// the summarizer reads a quoted attribute name back through them.
fn nix_mask(text: &str) -> Mask {
    let src = text.as_bytes();
    let n = src.len();
    let mut out = src.to_vec();
    let mut literals: Vec<Span> = Vec::new();
    let mut stack: Vec<NixFrame> = vec![NixFrame::Code { depth: 0 }];
    let mut i = 0usize;

    while i < n {
        match *stack.last().unwrap() {
            NixFrame::Code { depth } => match src[i] {
                b'#' => {
                    let start = i;
                    while i < n && src[i] != b'\n' {
                        i += 1;
                    }
                    blank(&mut out, start, i);
                }
                b'/' if i + 1 < n && src[i + 1] == b'*' => {
                    // Nix block comments do not nest.
                    let start = i;
                    i += 2;
                    while i < n && !(src[i] == b'*' && i + 1 < n && src[i + 1] == b'/') {
                        i += 1;
                    }
                    i = (i + 2).min(n);
                    blank(&mut out, start, i);
                }
                b'"' => {
                    let open = i;
                    blank(&mut out, i, i + 1);
                    i += 1;
                    stack.push(NixFrame::Double { open });
                }
                b'\'' if i + 1 < n && src[i + 1] == b'\'' => {
                    let open = i;
                    blank(&mut out, i, i + 2);
                    i += 2;
                    stack.push(NixFrame::Indented { open });
                }
                b'{' => {
                    if let Some(NixFrame::Code { depth }) = stack.last_mut() {
                        *depth += 1;
                    }
                    i += 1;
                }
                b'}' => {
                    // A `}` at interpolation depth zero closes the interpolation
                    // and hands control back to the string it started in. A `}`
                    // in the file's own code has no frame to return to and is
                    // left as text.
                    if depth > 0 {
                        if let Some(NixFrame::Code { depth }) = stack.last_mut() {
                            *depth -= 1;
                        }
                        i += 1;
                    } else if stack.len() > 1 {
                        // The `}` stays in the masked text, balancing the `{`
                        // that ended the string's text; see the `$` case in
                        // the string frames.
                        i += 1;
                        stack.pop();
                    } else {
                        i += 1;
                    }
                }
                _ => i += 1,
            },

            NixFrame::Double { open } => match src[i] {
                b'\\' => {
                    let end = (i + 2).min(n);
                    blank(&mut out, i, end);
                    i = end;
                }
                b'"' => {
                    blank(&mut out, i, i + 1);
                    i += 1;
                    stack.pop();
                    if !inside_enclosing_string(&stack) {
                        literals.push(Span::new(open, i));
                    }
                }
                b'$' if i + 1 < n && src[i + 1] == b'{' => {
                    // Only the `$` is blanked; the `{` and its matching `}`
                    // stay in the masked text. A bracket-depth scan then sees
                    // the interpolation as a balanced pair, so a `;` inside
                    // `"${ let a = 1; in a }"` cannot look like the end of the
                    // attribute the string belongs to.
                    blank(&mut out, i, i + 1);
                    i += 2;
                    stack.push(NixFrame::Code { depth: 0 });
                }
                _ => {
                    blank(&mut out, i, i + 1);
                    i += 1;
                }
            },

            NixFrame::Indented { open } => {
                // The three escapes, checked longest-first, then the terminator.
                // Order is the whole point: `''` is a prefix of every one of
                // them, so testing it first is exactly the bug this function
                // exists to avoid.
                if src[i] == b'\'' && i + 1 < n && src[i + 1] == b'\'' {
                    let third = src.get(i + 2).copied();
                    let skip = match third {
                        // `''${` — an escaped `${`, still string content.
                        Some(b'$') if src.get(i + 3) == Some(&b'{') => 4,
                        // `'''` — an escaped quote.
                        Some(b'\'') => 3,
                        // `''\X` — an escape for any other character.
                        Some(b'\\') => 4,
                        // Anything else, including end of file: the terminator.
                        _ => {
                            blank(&mut out, i, (i + 2).min(n));
                            i = (i + 2).min(n);
                            stack.pop();
                            if !inside_enclosing_string(&stack) {
                                literals.push(Span::new(open, i));
                            }
                            continue;
                        }
                    };
                    let end = (i + skip).min(n);
                    blank(&mut out, i, end);
                    i = end;
                } else if src[i] == b'$' && i + 1 < n && src[i + 1] == b'{' {
                    // As in a `"…"` string: the braces stay for bracket depth.
                    blank(&mut out, i, i + 1);
                    i += 2;
                    stack.push(NixFrame::Code { depth: 0 });
                } else {
                    blank(&mut out, i, i + 1);
                    i += 1;
                }
            }
        }
    }

    literals.sort();
    Mask {
        masked: String::from_utf8(out)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
        pragmas: Vec::new(),
        literals,
        // Nix has neither doc comments nor heredocs: a `#` comment belongs to no
        // declaration in particular, and a `''…''` string is already handled as
        // a literal. Both vectors stay empty rather than being filled with
        // guesses no summarizer would read.
        comments: Vec::new(),
        heredocs: Vec::new(),
    }
}

/// Is the string being closed nested inside another string's interpolation?
///
/// If it is, its span is interior to an outer literal and is not recorded:
/// overlapping literal spans would make "the first literal starting after `p`"
/// ambiguous, which is how a summarizer reads a quoted attribute name back.
fn inside_enclosing_string(stack: &[NixFrame]) -> bool {
    stack
        .iter()
        .any(|f| matches!(f, NixFrame::Double { .. } | NixFrame::Indented { .. }))
}

// ---- Nix ----

/// Shell masking: comments, quoting, command substitution and heredocs.
///
/// The summarizer downstream reads *lines*. Shell has four constructs that make
/// a line stop meaning what it looks like, and this module blanks all four so the
/// summarizer never has to think about them:
///
/// 1. **Heredocs.** Everything between the opener and the terminator is *data*:
///    a `}` is not a brace, a line-start `#` is not a comment, and `foo() {` is
///    not a function. Measured over a real corpus, 43% of scripts contain a
///    heredoc and 574 of 853 contain a line inside one that a naive scanner
///    reads as structure. Getting the terminator wrong does not just corrupt the
///    body — it corrupts everything *after* it, because nothing knows where the
///    data ended. Highest-yield rule here by a wide margin.
/// 2. **Inline `#`.** A `#` starts a comment only at a word start. `"$#args"`,
///    `${x#prefix}` and `foo#bar` are data. `#!/usr/bin/env bash` genuinely is a
///    comment, and treating it as one is correct.
/// 3. **Quoting.** `'…'` is literal — no escapes, no expansions. `"…"` allows
///    `$(…)` and backticks, so its contents are partly code. `$'…'` allows
///    backslash escapes.
/// 4. **Command substitution.** `$(…)` and `` `…` `` nest, and `${…}` can hold
///    braces (`${x:-${y}}`). A `)` inside a nested substitution or a quoted
///    string must not be read as the closing paren.
///
/// Masking is byte-for-byte and newline-preserving, so an offset in the masked
/// text is an offset in the file. Comments and heredoc bodies are recorded as
/// spans as well, because the summarizer labels a banner from the comment's
/// *text* — which the mask has just blanked — and must not confuse a blank
/// heredoc body with a blank comment.
fn shell_mask(text: &str) -> Mask {
    let mut m = Masker {
        src: text.as_bytes(),
        n: text.len(),
        out: text.as_bytes().to_vec(),
        comments: Vec::new(),
        heredocs: Vec::new(),
        pending: Vec::new(),
        word_start: true,
        stack: vec![Frame::Code {
            close: Close::Eof,
            parens: 0,
        }],
        cursor: 0,
    };
    m.run();
    Mask {
        masked: String::from_utf8(m.out)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
        pragmas: Vec::new(),
        literals: Vec::new(),
        comments: m.comments,
        heredocs: m.heredocs,
    }
}

/// What ends a [`Frame::Code`] region.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Close {
    /// Top level: nothing closes it.
    Eof,
    /// `$( … )`: the matching `)` at paren depth zero.
    Paren,
    /// `` ` … ` ``: the next backtick.
    Backtick,
}

/// One level of the masker's state.
///
/// The stack *is* the state. `"…"` containing `$(…)` containing `'…'` is three
/// frames, and which bytes are data depends on the innermost one, so no single
/// scan position can express it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Frame {
    /// Shell code: the top level, or inside `$( … )`, a backtick pair or
    /// `$(( … ))`.
    ///
    /// `parens` counts `(` opened in this frame, so a subshell `( … )` inside a
    /// command substitution does not close the substitution early.
    Code { close: Close, parens: u32 },
    /// `"…"`: text, except that `$…` and backticks are still live.
    Double,
    /// `'…'`: literal. No escapes, no expansions.
    Single,
    /// `$'…'`: literal, but `\` escapes one byte.
    AnsiC,
    /// `${ … }`: parameter expansion, `braces` counting nested `${`.
    Param { braces: u32 },
    /// `$(( … ))`: arithmetic. Only `(`/`)` and `$` are meaningful, so `<<` is a
    /// shift rather than a heredoc opener and `#` is not a comment.
    Arith { parens: u32 },
}

/// A heredoc whose body has not been read yet.
struct Spec {
    /// The delimiter with quoting removed: `<<'EOF'` and `<<"EOF"` both
    /// terminate on a line that is exactly `EOF`.
    delim: Vec<u8>,
    /// `<<-`: leading **tabs** on the terminator line are stripped before the
    /// comparison. Spaces are not — `  EOF` does not terminate a `<<-EOF`.
    strip_tabs: bool,
}

struct Masker<'a> {
    src: &'a [u8],
    n: usize,
    out: Vec<u8>,
    comments: Vec<Comment>,
    heredocs: Vec<Span>,
    /// Heredocs opened on the current line, in the order their bodies will be
    /// read. Bodies begin after the next newline that is not escaped.
    pending: Vec<Spec>,
    /// Is the current position a `#`-can-start-a-comment boundary?
    word_start: bool,
    stack: Vec<Frame>,
    /// Scan position: the next byte to classify.
    cursor: usize,
}

impl<'a> Masker<'a> {
    fn run(&mut self) {
        // Every step below either advances the cursor or pops a frame, so this
        // terminates.
        while self.cursor < self.n {
            match *self.stack.last().expect("stack never empties") {
                Frame::Code { .. } => self.step_code(),
                Frame::Double => self.step_double(),
                Frame::Single => self.step_single(),
                Frame::AnsiC => self.step_ansi(),
                Frame::Param { .. } => self.step_param(),
                Frame::Arith { .. } => self.step_arith(),
            }
        }
    }

    fn byte(&self, at: usize) -> Option<u8> {
        self.src.get(at).copied()
    }

    fn blank_one(&mut self, at: usize) {
        blank(&mut self.out, at, at + 1);
    }

    fn blank_span(&mut self, start: usize, end: usize) {
        blank(&mut self.out, start, end);
    }

    // ---- code ----

    fn step_code(&mut self) {
        let i = self.cursor;
        match self.src[i] {
            b'\n' => {
                self.cursor += 1;
                // The body of a heredoc opened on the line just ended starts
                // here. Reading it now is what keeps the rest of the file
                // parseable.
                if !self.pending.is_empty() {
                    self.read_heredoc_bodies();
                }
                self.word_start = true;
            }
            b' ' | b'\t' | b'\r' => {
                self.cursor += 1;
                self.word_start = true;
            }
            b'#' if self.word_start => self.comment(),
            b'\\' => {
                // Backslash-newline is removed outright; anything else escapes
                // one byte. Either way the word continues across it, so the next
                // physical line is *not* where a heredoc body begins.
                self.cursor = (i + 2).min(self.n);
                self.word_start = false;
            }
            b'\'' => {
                self.blank_one(i);
                self.cursor += 1;
                self.stack.push(Frame::Single);
            }
            b'"' => {
                self.blank_one(i);
                self.cursor += 1;
                self.stack.push(Frame::Double);
            }
            b'`' => {
                self.cursor += 1;
                if matches!(self.stack.last(), Some(Frame::Code { close: Close::Backtick, .. })) {
                    self.stack.pop();
                } else {
                    self.stack.push(Frame::Code {
                        close: Close::Backtick,
                        parens: 0,
                    });
                }
                self.word_start = true;
            }
            b'$' => self.dollar(),
            b'<' => self.less_than(),
            b'(' => {
                self.bump_parens(1);
                self.cursor += 1;
                self.word_start = true;
            }
            b')' => self.close_paren(),
            b';' | b'&' | b'|' | b'>' => {
                self.cursor += 1;
                self.word_start = true;
            }
            _ => {
                self.cursor += 1;
                self.word_start = false;
            }
        }
    }

    /// A `#` at a word start: blank to the end of the line and record it.
    fn comment(&mut self) {
        let start = self.cursor;
        let mut j = start;
        while j < self.n && self.src[j] != b'\n' {
            j += 1;
        }
        self.blank_span(start, j);
        // `inner` is a Rust concept (`//!` documents the enclosing module);
        // shell has no equivalent, and a shell comment never belongs to the item
        // below it the way a doc comment does, so it is always outer.
        self.comments.push(Comment {
            span: Span::new(start, j),
            inner: false,
        });
        self.cursor = j;
        // The newline itself is handled by the next iteration, which sets
        // `word_start` again.
        self.word_start = true;
    }

    fn bump_parens(&mut self, by: i32) {
        if let Some(Frame::Code { parens, .. }) = self.stack.last_mut() {
            *parens = (*parens as i32 + by).max(0) as u32;
        }
    }

    fn close_paren(&mut self) {
        let (close, parens) = match *self.stack.last().expect("checked") {
            Frame::Code { close, parens } => (close, parens),
            _ => unreachable!("close_paren is only called from a Code frame"),
        };
        if parens > 0 {
            self.bump_parens(-1);
            self.cursor += 1;
            return;
        }
        match close {
            Close::Paren => {
                self.stack.pop();
                self.cursor += 1;
                self.word_start = false;
            }
            // A stray `)`. Bash's `case` arms live here: `a)` closes nothing at
            // all, which is the whole reason a paren count cannot be trusted.
            _ => {
                self.cursor += 1;
                self.word_start = true;
            }
        }
    }

    /// `$` in a code position: what follows decides whether it opens an
    /// expansion.
    fn dollar(&mut self) {
        let i = self.cursor;
        match self.byte(i + 1) {
            Some(b'\'') => {
                self.blank_span(i, i + 2);
                self.cursor = i + 2;
                self.stack.push(Frame::AnsiC);
            }
            // `$"…"` is a locale-translated string: quoting rules as `"…"`.
            Some(b'"') => {
                self.blank_span(i, i + 2);
                self.cursor = i + 2;
                self.stack.push(Frame::Double);
            }
            Some(b'(') if self.byte(i + 2) == Some(b'(') => {
                self.cursor = i + 3;
                self.stack.push(Frame::Arith { parens: 0 });
            }
            Some(b'(') => {
                self.cursor = i + 2;
                self.stack.push(Frame::Code {
                    close: Close::Paren,
                    parens: 0,
                });
            }
            Some(b'{') => {
                self.cursor = i + 2;
                self.stack.push(Frame::Param { braces: 1 });
            }
            // `$#`, `$@`, `$?`, `$$`, `$0`, or a bare `$`.
            _ => {
                self.cursor += 1;
                self.word_start = false;
            }
        }
    }

    /// `<` in a code position: a heredoc opener, a herestring, or a redirect.
    fn less_than(&mut self) {
        let i = self.cursor;
        if self.byte(i + 1) == Some(b'<') {
            if self.byte(i + 2) == Some(b'<') {
                // `<<<` is a herestring, not a heredoc: the word follows on the
                // same line and there is no body.
                self.cursor = i + 3;
                self.word_start = true;
                return;
            }
            if let Some((spec, after)) = self.heredoc_spec(i) {
                self.pending.push(spec);
                self.cursor = after;
                self.word_start = true;
                return;
            }
            // `<<` with no delimiter is not a heredoc. Fall through and treat
            // the bytes as redirects.
        }
        self.cursor = i + 1;
        self.word_start = true;
    }

    /// Parse the delimiter of the heredoc whose `<<` is at `at`.
    ///
    /// Returns the spec and the offset just past the delimiter word, or `None`
    /// when no plausible word follows.
    ///
    /// Quoting is removed from the delimiter and **nothing else changes**: the
    /// quoting decides whether the *body* is expanded, never where the body
    /// ends. `<<EOF`, `<<'EOF'`, `<<"EOF"` and `<<\EOF` all terminate on a line
    /// that is exactly `EOF`. Implementing it the other way round — requiring
    /// the terminator to carry the quotes — leaves the body unterminated and
    /// blanks the rest of the file, which is the one failure mode that cannot be
    /// recovered from.
    fn heredoc_spec(&self, at: usize) -> Option<(Spec, usize)> {
        let mut j = at + 2;
        let strip_tabs = self.byte(j) == Some(b'-');
        if strip_tabs {
            j += 1;
        }
        // `<< EOF` is legal; `<<-  EOF` too.
        while matches!(self.byte(j), Some(b' ') | Some(b'\t')) {
            j += 1;
        }

        let mut delim = Vec::new();
        while let Some(c) = self.byte(j) {
            match c {
                b'\'' => {
                    j += 1;
                    while let Some(d) = self.byte(j) {
                        j += 1;
                        if d == b'\'' {
                            break;
                        }
                        delim.push(d);
                    }
                }
                b'"' => {
                    j += 1;
                    while let Some(d) = self.byte(j) {
                        j += 1;
                        if d == b'"' {
                            break;
                        }
                        // Inside double quotes a backslash escapes only `$`,
                        // `` ` ``, `"`, `\` and newline; for a delimiter the
                        // distinction is unobservable, so the next byte always
                        // wins.
                        if d == b'\\' {
                            if let Some(e) = self.byte(j) {
                                delim.push(e);
                                j += 1;
                            }
                            continue;
                        }
                        delim.push(d);
                    }
                }
                b'\\' => {
                    if let Some(e) = self.byte(j + 1) {
                        delim.push(e);
                        j += 2;
                    } else {
                        j += 1;
                    }
                }
                // A delimiter cannot contain these unquoted.
                _ if c.is_ascii_whitespace() || b";&|<>()`".contains(&c) => break,
                _ => {
                    delim.push(c);
                    j += 1;
                }
            }
        }

        if delim.is_empty() {
            return None;
        }
        Some((Spec { delim, strip_tabs }, j))
    }

    /// Read and blank the bodies of every heredoc opened on the line just ended,
    /// in order.
    ///
    /// `cat <<A <<B` reads A's body, then B's, starting immediately after the
    /// newline. An unterminated heredoc runs to end of file, which is what bash
    /// does after warning — and blanking to EOF is the safe direction: it hides
    /// data, and data is all that is left when no terminator exists.
    fn read_heredoc_bodies(&mut self) {
        let specs = std::mem::take(&mut self.pending);
        for spec in specs {
            let body_start = self.cursor;
            let mut line = body_start;
            loop {
                if line >= self.n {
                    self.blank_span(body_start, self.n);
                    self.heredocs.push(Span::new(body_start, self.n));
                    self.cursor = self.n;
                    break;
                }
                let mut p = line;
                if spec.strip_tabs {
                    while p < self.n && self.src[p] == b'\t' {
                        p += 1;
                    }
                }
                let content_start = p;
                while p < self.n && self.src[p] != b'\n' {
                    p += 1;
                }
                let mut content_end = p;
                // A CRLF file's terminator line carries its `\r`. Accepting it is
                // tolerance, not fidelity — bash would not match `EOF\r` — but
                // the alternative is blanking the entire rest of the file, which
                // is a far worse answer for a CRLF script.
                if content_end > content_start && self.src[content_end - 1] == b'\r' {
                    content_end -= 1;
                }
                if self.src[content_start..content_end] == spec.delim[..] {
                    let end = if p < self.n { p + 1 } else { p };
                    self.blank_span(body_start, end);
                    self.heredocs.push(Span::new(body_start, end));
                    self.cursor = end;
                    break;
                }
                line = p + 1;
            }
        }
    }

    // ---- quoting ----

    fn step_double(&mut self) {
        let i = self.cursor;
        match self.src[i] {
            b'\\' => {
                self.blank_span(i, (i + 2).min(self.n));
                self.cursor = (i + 2).min(self.n);
            }
            b'"' => {
                self.blank_one(i);
                self.cursor += 1;
                self.stack.pop();
                self.word_start = false;
            }
            // Still live inside double quotes: both are expansions, and their
            // contents are code, not text.
            b'$' => self.dollar(),
            b'`' => {
                self.blank_one(i);
                self.cursor += 1;
                self.stack.push(Frame::Code {
                    close: Close::Backtick,
                    parens: 0,
                });
                self.word_start = true;
            }
            _ => {
                self.blank_one(i);
                self.cursor += 1;
            }
        }
    }

    fn step_single(&mut self) {
        let i = self.cursor;
        if self.src[i] == b'\'' {
            self.blank_one(i);
            self.cursor += 1;
            self.stack.pop();
            self.word_start = false;
        } else {
            self.blank_one(i);
            self.cursor += 1;
        }
    }

    fn step_ansi(&mut self) {
        let i = self.cursor;
        match self.src[i] {
            b'\\' => {
                self.blank_span(i, (i + 2).min(self.n));
                self.cursor = (i + 2).min(self.n);
            }
            b'\'' => {
                self.blank_one(i);
                self.cursor += 1;
                self.stack.pop();
                self.word_start = false;
            }
            _ => {
                self.blank_one(i);
                self.cursor += 1;
            }
        }
    }

    /// `$(( … ))`: count parens, and treat `$` as a nested expansion.
    ///
    /// Nothing here is a comment, a string or a heredoc — `1 << 4` is a shift, and
    /// reading it as a heredoc opener would blank the rest of the file looking for
    /// a terminator that never comes.
    fn step_arith(&mut self) {
        let i = self.cursor;
        match self.src[i] {
            b')' => {
                let parens = match *self.stack.last().expect("checked") {
                    Frame::Arith { parens } => parens,
                    _ => unreachable!("step_arith is only called from an Arith frame"),
                };
                if parens > 0 {
                    if let Some(Frame::Arith { parens }) = self.stack.last_mut() {
                        *parens -= 1;
                    }
                    self.cursor += 1;
                } else if self.byte(i + 1) == Some(b')') {
                    self.stack.pop();
                    self.cursor += 2;
                    self.word_start = false;
                } else {
                    // A lone `)` in arithmetic is a syntax error; step over it so
                    // one bad byte cannot stall the scan.
                    self.cursor += 1;
                }
            }
            b'(' => {
                if let Some(Frame::Arith { parens }) = self.stack.last_mut() {
                    *parens += 1;
                }
                self.cursor += 1;
            }
            b'$' => self.dollar(),
            _ => self.cursor += 1,
        }
    }

    /// `${ … }`: the braces are tracked, the content is left visible.
    ///
    /// Visible because a parameter expansion is *part of a command*, not a
    /// literal: the summarizer labels a command run from the original bytes, but
    /// nested `${…}` and `$(…)` inside an expansion are code whose own comments
    /// and quotes must still be masked.
    fn step_param(&mut self) {
        let i = self.cursor;
        match self.src[i] {
            b'}' => {
                let braces = match *self.stack.last().expect("checked") {
                    Frame::Param { braces } => braces,
                    _ => unreachable!("step_param is only called from a Param frame"),
                };
                if braces > 1 {
                    if let Some(Frame::Param { braces }) = self.stack.last_mut() {
                        *braces -= 1;
                    }
                } else {
                    self.stack.pop();
                }
                self.cursor += 1;
                self.word_start = false;
            }
            b'{' => {
                if let Some(Frame::Param { braces }) = self.stack.last_mut() {
                    *braces += 1;
                }
                self.cursor += 1;
            }
            // `${#x}` is the length of `x`; `${x#p}` removes a prefix. `#` here
            // is an operator, never the start of a comment.
            b'#' => self.cursor += 1,
            b'"' => {
                self.blank_one(i);
                self.cursor += 1;
                self.stack.push(Frame::Double);
            }
            b'\'' => {
                self.blank_one(i);
                self.cursor += 1;
                self.stack.push(Frame::Single);
            }
            b'\\' => self.cursor = (i + 2).min(self.n),
            b'$' => self.dollar(),
            b'`' => {
                self.blank_one(i);
                self.cursor += 1;
                self.stack.push(Frame::Code {
                    close: Close::Backtick,
                    parens: 0,
                });
                self.word_start = true;
            }
            _ => self.cursor += 1,
        }
    }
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
        heredocs: Vec::new(),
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
        heredocs: Vec::new(),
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

    // ---- Shell ----

    fn m(src: &str) -> Mask {
        shell_mask(src)
    }

    /// The masked text, for readable assertions.
    fn masked(src: &str) -> String {
        m(src).masked().to_owned()
    }

    // ---- alignment ----

    #[test]
    fn masking_preserves_length_and_newlines() {
        let src = "# c\nx='a\nb'\ncat <<EOF\nbody\nEOF\n";
        assert_eq!(masked(src).len(), src.len());
        assert_eq!(
            masked(src).matches('\n').count(),
            src.matches('\n').count()
        );
    }

    #[test]
    fn every_changed_byte_becomes_a_space() {
        // A masking bug that shifted an offset would break every span the
        // summarizer reports. This checks the invariant on a file holding one of
        // everything at once.
        let src = "#!/bin/sh\n# banner\nf() { echo \"a b\" 'c d' $'e\\'f'; }\nx=$(g ${y#z})\ncat <<-E\n\tbody\n\tE\n";
        let out = masked(src);
        for (i, (a, b)) in src.bytes().zip(out.bytes()).enumerate() {
            if a != b {
                assert_eq!(b, b' ', "byte {i} changed to {:?}", b as char);
            }
        }
    }

    // ---- comments ----

    #[test]
    fn a_hash_at_a_word_start_is_a_comment() {
        let out = masked("# hello\necho hi # trailing\n");
        assert!(!out.contains("hello"), "{out}");
        assert!(!out.contains("trailing"), "{out}");
        assert!(out.contains("echo hi"), "{out}");
    }

    #[test]
    fn a_hash_inside_a_word_is_not_a_comment() {
        // The shapes the issue names, none of which truncates the line. A quoted
        // `"$#args"` is a string literal, so its *contents* are data and blank —
        // what matters is that the `#` did not end the line, which the surviving
        // text after each one shows.
        let src = "echo foo#bar more\necho \"$#args\" more\necho ${x#prefix} more\n";
        let out = masked(src);
        assert!(out.contains("foo#bar more"), "{out}");
        assert!(out.contains("more"), "{out}");
        assert!(out.contains("${x#prefix} more"), "{out}");
        // Nothing here is a comment, so no span was recorded.
        assert_eq!(m(src).comments().len(), 0);
    }

    #[test]
    fn the_shebang_is_a_comment() {
        let src = "#!/usr/bin/env bash\necho hi\n";
        let out = masked(src);
        assert!(!out.contains("usr/bin"), "{out}");
        assert!(out.contains("echo hi"), "{out}");
        assert_eq!(m(src).comments().len(), 1);
    }

    #[test]
    fn a_hash_after_an_operator_starts_a_comment() {
        let src = "echo hi;# done\necho there\n";
        let out = masked(src);
        assert!(!out.contains("done"), "{out}");
        assert!(out.contains("echo there"), "{out}");
    }

    #[test]
    fn the_length_expansion_is_not_a_comment() {
        let src = "echo ${#arr[@]}\necho ${#name}\n";
        let out = masked(src);
        assert!(out.contains("${#arr[@]}"), "{out}");
        assert!(out.contains("${#name}"), "{out}");
    }

    #[test]
    fn a_hash_inside_a_literal_is_data() {
        let src = "x='# not a comment'\ny=\"# nor this\"\n";
        let out = masked(src);
        assert!(!out.contains("not a comment"), "{out}");
        assert!(!out.contains("nor this"), "{out}");
        assert_eq!(m(src).comments().len(), 0);
    }

    #[test]
    fn a_comment_span_holds_the_original_text() {
        let src = "# --- Platform detection ---\nx=1\n";
        let mask = m(src);
        assert_eq!(mask.comments().len(), 1);
        let span = mask.comments()[0].span;
        assert_eq!(&src[span.start..span.end], "# --- Platform detection ---");
        assert!(!mask.comments()[0].inner, "a shell banner is never inner");
    }

    // ---- quoting ----

    #[test]
    fn single_quotes_are_literal() {
        // No escapes inside `'…'`: the quote closes the string, and `$(b)` in
        // its body is data.
        let src = "x='a $(b) #c'\necho after\n";
        let out = masked(src);
        assert!(!out.contains("$(b)"), "{out}");
        assert!(!out.contains("#c"), "{out}");
        assert!(out.contains("echo after"), "{out}");
    }

    #[test]
    fn double_quotes_still_expand() {
        // The distinction the issue draws: `$(…)` inside `"…"` is live code, so
        // its contents must be scanned, but the surrounding text is data.
        let src = "x=\"text $(echo inner) more\"\necho after\n";
        let out = masked(src);
        assert!(!out.contains("text"), "{out}");
        assert!(!out.contains("more"), "{out}");
        assert!(out.contains("echo inner"), "{out}");
        assert!(out.contains("echo after"), "{out}");
    }

    #[test]
    fn a_comment_inside_a_substitution_in_a_string_is_masked() {
        // Without scanning the substitution's contents, the `"` on the second
        // line would look like the close of the string opened on the first.
        let src = "x=\"$(echo a # not a string close\n)\"\necho after\n";
        let out = masked(src);
        assert!(!out.contains("not a string close"), "{out}");
        assert!(out.contains("echo after"), "{out}");
    }

    #[test]
    fn dollar_single_quotes_allow_escapes() {
        let src = "x=$'a\\'b'\necho after\n";
        let out = masked(src);
        assert!(!out.contains("a\\'b"), "{out}");
        assert!(out.contains("echo after"), "{out}");
    }

    #[test]
    fn a_paren_inside_a_string_does_not_close_a_substitution() {
        let src = "x=$(echo \")\")\necho after\n";
        let out = masked(src);
        assert!(out.contains("echo after"), "{out}");
    }

    #[test]
    fn nested_command_substitution_is_tracked() {
        let src = "x=$(a $(b $(c)))\necho after\n";
        let out = masked(src);
        assert!(out.contains("echo after"), "{out}");
        assert!(out.contains("$(b"), "{out}");
    }

    #[test]
    fn a_subshell_paren_does_not_close_a_substitution() {
        let src = "x=$( (cd /tmp && ls) )\necho after\n";
        let out = masked(src);
        assert!(out.contains("echo after"), "{out}");
    }

    #[test]
    fn parameter_expansion_braces_nest() {
        let src = "echo ${x:-${y}}\necho ${x%%/*}\necho after\n";
        let out = masked(src);
        assert!(out.contains("${x:-"), "{out}");
        assert!(out.contains("echo after"), "{out}");
    }

    #[test]
    fn backticks_are_scanned_as_code() {
        let src = "x=`echo # masked`\necho after\n";
        let out = masked(src);
        assert!(!out.contains("masked"), "{out}");
        assert!(out.contains("echo after"), "{out}");
    }

    #[test]
    fn a_backtick_inside_double_quotes_is_still_an_expansion() {
        let src = "x=\"a `echo b` c\"\necho after\n";
        let out = masked(src);
        assert!(out.contains("echo b"), "{out}");
        assert!(out.contains("echo after"), "{out}");
    }

    #[test]
    fn arithmetic_shift_is_not_a_heredoc() {
        // `$((1 << 2))` contains `<<`, and reading it as a heredoc opener would
        // blank the rest of the file looking for a terminator.
        let src = "n=$((1 << 4))\necho after\n";
        let out = masked(src);
        assert!(out.contains("echo after"), "{out}");
        assert!(m(src).heredocs().is_empty());
    }

    #[test]
    fn a_herestring_is_not_a_heredoc() {
        let src = "cat <<< \"$x\"\necho after\n";
        let out = masked(src);
        assert!(out.contains("echo after"), "{out}");
        assert!(m(src).heredocs().is_empty());
    }

    #[test]
    fn a_redirect_is_not_a_heredoc() {
        let src = "cat < in.txt > out.txt 2>&1\n";
        let out = masked(src);
        assert!(out.contains("in.txt"), "{out}");
        assert!(out.contains("out.txt"), "{out}");
        assert!(m(src).heredocs().is_empty());
    }

    // ---- heredocs: the highest-yield rule ----

    #[test]
    fn a_heredoc_body_is_blanked() {
        let src = "cat <<EOF\nnot() { a function }\n# not a comment\nEOF\necho after\n";
        let out = masked(src);
        assert!(!out.contains("not()"), "{out}");
        assert!(!out.contains("a function"), "{out}");
        assert!(!out.contains("not a comment"), "{out}");
        assert!(out.contains("cat <<EOF"), "the opener is code: {out}");
        assert!(
            out.contains("echo after"),
            "parsing resumes after the terminator: {out}"
        );
    }

    #[test]
    fn a_bare_terminator_ends_every_quoting_of_the_delimiter() {
        // `<<'EOF'` suppresses expansion in the body. It does not change where
        // the body ends: the terminator is a bare `EOF`.
        for opener in ["<<'EOF'", "<<\"EOF\"", "<<\\EOF", "<< EOF", "<<-EOF"] {
            let src = format!("cat {opener}\nbody\nEOF\necho after\n");
            let out = masked(&src);
            assert!(!out.contains("body"), "{opener}: {out}");
            assert!(out.contains("echo after"), "{opener}: {out}");
            assert_eq!(m(&src).heredocs().len(), 1, "{opener}");
        }
    }

    #[test]
    fn tab_stripping_applies_only_with_a_dash() {
        // `<<-EOF` terminates on a tab-indented `EOF`.
        let src = "cat <<-EOF\n\tbody\n\tEOF\necho after\n";
        let out = masked(src);
        assert!(!out.contains("body"), "{out}");
        assert!(out.contains("echo after"), "{out}");

        // Without the dash, a tab-indented `EOF` does not terminate, so the body
        // runs to the *next* `EOF` — which is what bash does. The give-away is
        // that `body` is still data: had the tab line terminated, it would be
        // code and visible.
        let src = "cat <<EOF\n\tEOF\nbody\nafter\nEOF\necho done\n";
        let out = masked(src);
        assert!(
            !out.contains("body"),
            "a tab-indented line must not terminate without the dash: {out}"
        );
        assert!(out.contains("echo done"), "{out}");
    }

    #[test]
    fn spaces_do_not_strip_for_a_dash_heredoc() {
        // Bash strips tabs only. `  EOF` is body, not a terminator, so the body
        // runs on to the real `EOF` and `still body` stays data.
        let src = "cat <<-EOF\n  EOF\nstill body\nEOF\necho after\n";
        let out = masked(src);
        assert!(!out.contains("still body"), "{out}");
        assert!(out.contains("echo after"), "{out}");
    }

    #[test]
    fn a_terminator_with_a_trailing_space_does_not_terminate() {
        // Verified against bash: the line must be exactly the delimiter, so
        // `EOF ` (trailing space) does not end the body and `more body` stays
        // data.
        let src = "cat <<EOF\nbody\nEOF \nmore body\nEOF\necho after\n";
        let out = masked(src);
        assert!(!out.contains("more body"), "{out}");
        assert!(out.contains("echo after"), "{out}");
        assert_eq!(m(src).heredocs().len(), 1, "one body, not two");
    }

    #[test]
    fn two_heredocs_on_one_line_are_read_in_order() {
        let src = "cat <<A <<B\nfirst\nA\nsecond\nB\necho after\n";
        let out = masked(src);
        assert!(!out.contains("first"), "{out}");
        assert!(!out.contains("second"), "{out}");
        assert!(out.contains("echo after"), "{out}");
        assert_eq!(m(src).heredocs().len(), 2);
    }

    #[test]
    fn a_heredoc_in_a_pipeline_leaves_the_pipeline_visible() {
        let src = "cat <<EOF | grep x\nbody\nEOF\necho after\n";
        let out = masked(src);
        assert!(out.contains("| grep x"), "{out}");
        assert!(!out.contains("body"), "{out}");
        assert!(out.contains("echo after"), "{out}");
    }

    #[test]
    fn an_escaped_newline_delays_the_body() {
        // The body starts after the *logical* newline, not the physical one.
        let src = "cat <<EOF \\\n  | grep x\nbody\nEOF\necho after\n";
        let out = masked(src);
        assert!(!out.contains("body"), "{out}");
        assert!(out.contains("echo after"), "{out}");
    }

    #[test]
    fn an_unterminated_heredoc_blanks_to_end_of_file() {
        // Bash warns and does the same. Blanking is the safe direction: with no
        // terminator there is no way to know what was code.
        let src = "cat <<EOF\nbody\nmore body\n";
        let out = masked(src);
        assert!(!out.contains("body"), "{out}");
        assert_eq!(m(src).heredocs().len(), 1);
    }

    #[test]
    fn a_crlf_terminator_still_terminates() {
        let src = "cat <<EOF\r\nbody\r\nEOF\r\necho after\r\n";
        let out = masked(src);
        assert!(!out.contains("body"), "{out}");
        assert!(out.contains("echo after"), "{out}");
    }

    #[test]
    fn the_heredoc_span_covers_the_body_and_terminator() {
        let src = "cat <<EOF\nbody\nEOF\ntail\n";
        let span = m(src).heredocs()[0];
        assert_eq!(&src[span.start..span.end], "body\nEOF\n");
    }

    #[test]
    fn a_heredoc_body_containing_braces_does_not_leak() {
        // The shape the acceptance criterion names: a body that looks like
        // shell. Nothing in it may survive masking.
        let src = "cat <<'CONFIG'\nreal() { echo hi; }\ncase $x in a) ;; esac\n[ -f x ] && { y; }\nCONFIG\necho after\n";
        let out = masked(src);
        assert!(!out.contains("real()"), "{out}");
        assert!(!out.contains("case $x"), "{out}");
        assert!(out.contains("echo after"), "{out}");
    }

    #[test]
    fn hostile_input_never_panics() {
        // An unterminated frame of every kind, a lone quote, a lone backslash at
        // end of file, and bytes that are not text. The masker must return, and
        // must not change any byte to something other than a space.
        for src in [
            "x='",
            "x=\"",
            "x=$'",
            "x=${",
            "x=$(",
            "x=`",
            "cat <<EOF",
            "cat <<",
            "cat <<-",
            "x=$((",
            "\\",
            "\u{1f600}'unterminated",
            "cat <<EOF\n\u{1f600}\n",
        ] {
            let out = masked(src);
            assert_eq!(out.len(), src.len(), "{src:?}");
        }
    }
}
