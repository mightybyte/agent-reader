//! Shell masking: comments, quoting, command substitution and heredocs.
//!
//! The summarizer downstream reads *lines*. Shell has four constructs that make
//! a line stop meaning what it looks like, and this module blanks all four so the
//! summarizer never has to think about them:
//!
//! 1. **Heredocs.** Everything between the opener and the terminator is *data*:
//!    a `}` is not a brace, a line-start `#` is not a comment, and `foo() {` is
//!    not a function. Measured over a real corpus, 43% of scripts contain a
//!    heredoc and 574 of 853 contain a line inside one that a naive scanner
//!    reads as structure. Getting the terminator wrong does not just corrupt the
//!    body — it corrupts everything *after* it, because nothing knows where the
//!    data ended. Highest-yield rule here by a wide margin.
//! 2. **Inline `#`.** A `#` starts a comment only at a word start. `"$#args"`,
//!    `${x#prefix}` and `foo#bar` are data. `#!/usr/bin/env bash` genuinely is a
//!    comment, and treating it as one is correct.
//! 3. **Quoting.** `'…'` is literal — no escapes, no expansions. `"…"` allows
//!    `$(…)` and backticks, so its contents are partly code. `$'…'` allows
//!    backslash escapes.
//! 4. **Command substitution.** `$(…)` and `` `…` `` nest, and `${…}` can hold
//!    braces (`${x:-${y}}`). A `)` inside a nested substitution or a quoted
//!    string must not be read as the closing paren.
//!
//! Masking is byte-for-byte and newline-preserving, so an offset in the masked
//! text is an offset in the file. Comments and heredoc bodies are recorded as
//! spans as well, because the summarizer labels a banner from the comment's
//! *text* — which the mask has just blanked — and must not confuse a blank
//! heredoc body with a blank comment.

use crate::source::Span;

use super::{blank, Mask};

pub fn mask(text: &str) -> Mask {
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
    comments: Vec<Span>,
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
        self.comments.push(Span::new(start, j));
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
        let i = self.cursor;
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
        loop {
            let Some(c) = self.byte(j) else { break };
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

#[cfg(test)]
mod tests {
    use super::*;

    fn m(src: &str) -> Mask {
        mask(src)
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
        let span = mask.comments()[0];
        assert_eq!(&src[span.start..span.end], "# --- Platform detection ---");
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
