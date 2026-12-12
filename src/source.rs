//! Source text plus a byte-offset index.
//!
//! Every item a summarizer reports carries a byte span into the *original file
//! bytes*. Line numbers are derived from that span, so the two can never drift
//! apart.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// A half-open byte range `[start, end)` into a [`Source`]'s text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Span {
        Span {
            start,
            end: end.max(start),
        }
    }

    /// A span covering both inputs, from the earliest start to the latest end.
    pub fn merge(self, other: Span) -> Span {
        Span {
            start: self.start.min(other.start),
            end: self.end.max(other.end),
        }
    }

    pub fn len(self) -> usize {
        self.end - self.start
    }

    pub fn is_empty(self) -> bool {
        self.end == self.start
    }
}

/// File contents with a line index.
#[derive(Debug)]
pub struct Source {
    path: Option<PathBuf>,
    text: String,
    /// Byte offset of the first character of each line. Always non-empty; the
    /// empty file has one (empty) line.
    line_starts: Vec<usize>,
}

impl Source {
    pub fn from_path(path: &Path) -> Result<Source> {
        let bytes = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        Ok(Source::from_bytes(Some(path.to_path_buf()), &bytes))
    }

    pub fn from_stdin() -> Result<Source> {
        let mut bytes = Vec::new();
        std::io::stdin()
            .read_to_end(&mut bytes)
            .context("reading stdin")?;
        Ok(Source::from_bytes(None, &bytes))
    }

    pub fn from_text(text: &str) -> Source {
        Source::from_bytes(None, text.as_bytes())
    }

    fn from_bytes(path: Option<PathBuf>, bytes: &[u8]) -> Source {
        // Lossy conversion: byte offsets stay meaningful even when the file is
        // not valid UTF-8, which matters for real-world build logs.
        let text = match std::str::from_utf8(bytes) {
            Ok(s) => s.to_owned(),
            Err(_) => String::from_utf8_lossy(bytes).into_owned(),
        };
        let mut line_starts = Vec::with_capacity(128);
        line_starts.push(0);
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push(i + 1);
            }
        }
        Source {
            path,
            text,
            line_starts,
        }
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn byte_len(&self) -> usize {
        self.text.len()
    }

    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    /// 1-based line number containing `offset`.
    pub fn line_of(&self, offset: usize) -> usize {
        let offset = offset.min(self.text.len());
        match self.line_starts.binary_search(&offset) {
            Ok(i) => i + 1,
            Err(i) => i,
        }
    }

    /// Byte offset where `line` (1-based) starts.
    pub fn line_start(&self, line: usize) -> usize {
        if line == 0 {
            return 0;
        }
        match self.line_starts.get(line - 1) {
            Some(&s) => s,
            None => self.text.len(),
        }
    }

    /// Byte offset of the terminator of `line` (1-based), excluding any `\r`.
    pub fn line_end(&self, line: usize) -> usize {
        if line == 0 || line > self.line_count() {
            return self.text.len();
        }
        let start = self.line_starts[line - 1];
        // The terminator of a non-final line is the `\n` that precedes the
        // next line's start. The final line has no terminator to back off.
        let raw_end = if line < self.line_count() {
            self.line_starts[line] - 1
        } else {
            self.text.len()
        };
        if raw_end > start && self.text.as_bytes()[raw_end - 1] == b'\r' {
            raw_end - 1
        } else {
            raw_end
        }
    }

    /// Text of `line` (1-based) without its line terminator.
    pub fn line_text(&self, line: usize) -> &str {
        if line == 0 || line > self.line_count() {
            return "";
        }
        let start = self.line_start(line);
        let end = self.line_end(line);
        &self.text[start..end]
    }

    /// Span covering lines `a..=b` (1-based, inclusive), terminators included
    /// for every line but the last.
    pub fn span_of_lines(&self, a: usize, b: usize) -> Span {
        Span::new(self.line_start(a.max(1)), self.line_end(b))
    }

    pub fn slice(&self, span: Span) -> &str {
        let start = span.start.min(self.text.len());
        let end = span.end.min(self.text.len());
        if start >= end {
            ""
        } else {
            &self.text[start..end]
        }
    }

    /// 1-based inclusive line range covered by `span`.
    pub fn lines_of(&self, span: Span) -> (usize, usize) {
        let start = self.line_of(span.start);
        let last_byte = if span.end > span.start {
            span.end - 1
        } else {
            span.start
        };
        (start, self.line_of(last_byte).max(start))
    }

    /// A short human label for the source.
    pub fn display_name(&self) -> String {
        match &self.path {
            Some(p) => p.display().to_string(),
            None => "<stdin>".to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_index_and_offsets() {
        let s = Source::from_text("alpha\nbeta\r\ngamma");
        assert_eq!(s.line_count(), 3);
        assert_eq!(s.line_text(1), "alpha");
        assert_eq!(s.line_text(2), "beta");
        assert_eq!(s.line_text(3), "gamma");
        assert_eq!(s.line_start(2), 6);
        assert_eq!(s.line_of(6), 2);
        assert_eq!(s.line_of(7), 2);
        // Offset 11 is the `\n` that terminates line 2, so it still belongs
        // to line 2.
        assert_eq!(s.line_of(11), 2);
        assert_eq!(s.line_of(12), 3);
        assert_eq!(s.slice(s.span_of_lines(2, 2)), "beta");
        assert_eq!(s.lines_of(s.span_of_lines(2, 3)), (2, 3));
    }

    #[test]
    fn trailing_newline_does_not_add_a_line() {
        let s = Source::from_text("a\nb\n");
        assert_eq!(s.line_count(), 3);
        assert_eq!(s.line_text(3), "");
        assert_eq!(s.line_text(2), "b");
    }

    #[test]
    fn empty_source() {
        let s = Source::from_text("");
        assert_eq!(s.line_count(), 1);
        assert_eq!(s.line_text(1), "");
        assert_eq!(s.line_of(0), 1);
    }

    #[test]
    fn crlf_spans_exclude_carriage_return() {
        let s = Source::from_text("ab\r\ncd\r\n");
        assert_eq!(s.span_of_lines(1, 1), Span::new(0, 2));
        assert_eq!(s.span_of_lines(2, 2), Span::new(4, 6));
    }
}
