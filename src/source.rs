//! Source text plus a line index.
//!
//! Every item a summarizer reports carries a byte span into the *original file
//! bytes*. Line numbers are derived from that span, so the two can never drift
//! apart.
//!
//! ## Byte offsets are into the raw file, not the decoded text
//!
//! A file that is not valid UTF-8 cannot be held in a `String`. The obvious
//! shortcut — keep `String::from_utf8_lossy` and index that — silently corrupts
//! every span after the first invalid byte, because each bad byte becomes a
//! three-byte U+FFFD in the decoded text but occupies one byte on disk. Spans
//! would then index a string that does not correspond to the file, and
//! `file[span]` would read the wrong bytes.
//!
//! So [`Source`] keeps the raw bytes as the coordinate space and builds a
//! bidirectional map to the decoded text:
//!
//! * [`Source::text`] — the decoded text, for scanning and matching. Same byte
//!   length as the file when the file is valid UTF-8.
//! * [`Source::slice`] — the decoded text a span covers, for display.
//! * [`Source::bytes`] / [`Source::slice_bytes`] — the raw file bytes, which is
//!   what a span actually addresses.
//!
//! The decoded text and the raw bytes are identical for valid UTF-8, so the map
//! is empty and costs nothing in the common case.
//!
//! ## The common case holds the file once
//!
//! Because those two are the same bytes, the valid-UTF-8 case stores only the
//! text: `raw` is empty and [`Source::file_bytes`] hands back the text's own
//! buffer. Keeping both was a second full copy of every file, resident for the
//! whole run, which for a tool that replaces `cat` is the wrong shape — a 50 MB
//! file cost 196 MB before any summary was built. A file that is *not* valid
//! UTF-8 still needs both, since a `String` cannot hold its bytes, and such files
//! are rare enough that the extra copy is the right trade there.
//!
//! This bounds the copy count, not the read: the file is still read whole, and
//! the offsets in every [`Span`] are into that buffer. Streaming a file that does
//! not fit in memory is a larger change than this one, and it belongs to the
//! summarizers that consume the text rather than to the container.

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

/// Maps raw-file offsets to decoded-text offsets.
///
/// Only the differing stretches are recorded: `run.raw` is the offset in the
/// original bytes, `run.text` the corresponding offset in the decoded string,
/// and `run.len` the number of raw bytes the stretch occupies. Valid UTF-8
/// files have no runs at all.
#[derive(Debug, Default)]
struct OffsetMap {
    /// `(raw_start, text_start, raw_len)`, sorted by `raw_start`.
    runs: Vec<(usize, usize, usize)>,
}

impl OffsetMap {
    /// Build the map by walking the lossy decode.
    fn build(raw: &[u8]) -> OffsetMap {
        let mut runs: Vec<(usize, usize, usize)> = Vec::new();
        let mut raw_pos = 0usize;
        let mut text_pos = 0usize;
        let mut i = 0usize;

        while i < raw.len() {
            // Fast path: count a stretch of valid UTF-8 without allocating.
            match std::str::from_utf8(&raw[i..]) {
                Ok(s) => {
                    raw_pos += s.len();
                    text_pos += s.len();
                    i = raw.len();
                }
                Err(e) => {
                    let valid = e.valid_up_to();
                    raw_pos += valid;
                    text_pos += valid;
                    i += valid;

                    // The invalid sequence decodes to one or more U+FFFD, each
                    // three bytes in the output. `from_utf8_lossy` replaces the
                    // whole maximal invalid subsequence per the Unicode rules,
                    // so take its answer rather than guessing the length.
                    let rest = &raw[i..];
                    let lossy = String::from_utf8_lossy(&rest[..rest.len().min(4)]);
                    let first_char = lossy.chars().next().unwrap_or('\u{fffd}');
                    debug_assert_eq!(first_char, '\u{fffd}');
                    let replaced_len = invalid_prefix_len(rest);
                    let text_len = '\u{fffd}'.len_utf8();

                    runs.push((raw_pos, text_pos, replaced_len));
                    raw_pos += replaced_len;
                    text_pos += text_len;
                    i += replaced_len;
                }
            }
        }

        OffsetMap { runs }
    }

    fn is_identity(&self) -> bool {
        self.runs.is_empty()
    }

    /// Raw offset -> decoded-text offset.
    fn to_text(&self, raw: usize) -> usize {
        if self.runs.is_empty() {
            return raw;
        }
        match self.runs.binary_search_by_key(&raw, |(r, _, _)| *r) {
            // Exactly at the start of an invalid run: the decoded position is
            // the run's text start.
            Ok(i) => self.runs[i].1,
            Err(0) => raw,
            Err(i) => {
                let (rs, ts, rl) = self.runs[i - 1];
                if raw < rs + rl {
                    // Inside a replaced stretch: clamp to its text position.
                    ts
                } else {
                    // After it: shift by the cumulative delta. Because the
                    // replaced stretch always grows (1-3 raw bytes -> 3 text),
                    // the delta at this point is exactly this run's.
                    raw + (ts + '\u{fffd}'.len_utf8()).saturating_sub(rs + rl)
                }
            }
        }
    }
}

/// Round `at` up to the next char boundary of `text`, never past its end.
fn clamp_up(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while at < text.len() && !text.is_char_boundary(at) {
        at += 1;
    }
    at
}

/// Round `at` down to the previous char boundary of `text`.
fn clamp_down(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while at > 0 && !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// Number of bytes `String::from_utf8_lossy` consumes for the invalid sequence
/// starting at `bytes[0]`.
///
/// Follows the same maximal-subpart rule as the standard library: the length is
/// taken from the first byte's class, then trimmed while the continuation bytes
/// do not match.
fn invalid_prefix_len(bytes: &[u8]) -> usize {
    let first = bytes[0];
    let expected = match first {
        0x00..=0x7f => 1,
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        // Continuation byte or an impossible lead: one byte.
        _ => 1,
    };
    let mut len = 1;
    while len < expected && len < bytes.len() && (bytes[len] & 0xc0) == 0x80 {
        len += 1;
    }
    // An overlong or out-of-range sequence is still consumed as one unit by
    // `from_utf8_lossy`; the loop above reproduces its extent for the ordinary
    // cases, and a single byte is a safe floor for the rest.
    len
}

/// Raw offset of the first byte of each line, while building a [`Source`].
///
/// Line starts index the *raw* bytes, because that is what spans address. Both
/// constructors use this, so they cannot disagree about what a line is.
fn line_starts(bytes: &[u8]) -> Vec<usize> {
    let mut starts = Vec::with_capacity(128);
    starts.push(0);
    for (i, b) in bytes.iter().enumerate() {
        if *b == b'\n' {
            starts.push(i + 1);
        }
    }
    starts
}

/// File contents with a line index.
#[derive(Debug)]
pub struct Source {
    path: Option<PathBuf>,
    /// The raw bytes of the file, when they are not also the text. This is the
    /// coordinate space every [`Span`] addresses.
    ///
    /// Empty for a valid UTF-8 file, where `text` is the same bytes — see
    /// [`Source::file_bytes`]. Keeping both was a second full copy of every file
    /// `agr` read, resident for the whole run.
    raw: Vec<u8>,
    /// The decoded text. Equals `raw` for valid UTF-8, and is the file's only
    /// stored copy when it is valid.
    text: String,
    /// Raw offset of the first byte of each line.
    line_starts: Vec<usize>,
    /// Raw <-> text offset mapping, empty when the file is valid UTF-8.
    map: OffsetMap,
}

impl Source {
    pub fn from_path(path: &Path) -> Result<Source> {
        let bytes = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        Ok(Source::from_owned(Some(path.to_path_buf()), bytes))
    }

    pub fn from_stdin() -> Result<Source> {
        let mut bytes = Vec::new();
        std::io::stdin()
            .read_to_end(&mut bytes)
            .context("reading stdin")?;
        Ok(Source::from_owned(None, bytes))
    }

    pub fn from_text(text: &str) -> Source {
        Source::from_bytes(None, text.as_bytes())
    }

    /// Build a source from bytes the caller already owns, without copying them.
    ///
    /// This is the path every real file takes, and the reason it exists is that
    /// a copy here is not a transient: it doubles the resident cost of reading a
    /// file for the whole run. A valid UTF-8 buffer is moved into `text` and
    /// `raw` is left empty, because the two are the same bytes; only a file that
    /// is not valid UTF-8 needs both, since a `String` cannot hold its bytes.
    fn from_owned(path: Option<PathBuf>, bytes: Vec<u8>) -> Source {
        let line_starts = line_starts(&bytes);
        match String::from_utf8(bytes) {
            // The common case, and the whole point: the file's one buffer
            // becomes the text, with no second allocation anywhere.
            Ok(text) => Source {
                path,
                raw: Vec::new(),
                text,
                line_starts,
                map: OffsetMap::default(),
            },
            // Not valid UTF-8: the text is a lossy decode, and the bytes are
            // kept because they are what spans address. `err.into_bytes` gives
            // the original buffer back rather than re-reading it.
            Err(err) => {
                let bytes = err.into_bytes();
                let text = String::from_utf8_lossy(&bytes).into_owned();
                let map = OffsetMap::build(&bytes);
                Source {
                    path,
                    raw: bytes,
                    text,
                    line_starts,
                    map,
                }
            }
        }
    }

    /// Build a source from bytes already in hand.
    ///
    /// `path` is only a label for diagnostics and extension-based detection;
    /// nothing is read from it. Passing `None` names the source `<stdin>`.
    pub(crate) fn from_bytes(path: Option<PathBuf>, bytes: &[u8]) -> Source {
        // A borrowed buffer cannot become the `String` in place, so this path
        // copies — it is the test and fixture path, not the file path.
        match std::str::from_utf8(bytes) {
            Ok(s) => Source {
                path,
                raw: Vec::new(),
                text: s.to_owned(),
                line_starts: line_starts(bytes),
                map: OffsetMap::default(),
            },
            Err(_) => Source {
                path,
                raw: bytes.to_vec(),
                text: String::from_utf8_lossy(bytes).into_owned(),
                line_starts: line_starts(bytes),
                map: OffsetMap::build(bytes),
            },
        }
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// The decoded text. Use this for scanning and matching; spans index the
    /// raw bytes, so use [`Source::slice`] to read a span.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Length of the file in bytes.
    pub fn byte_len(&self) -> usize {
        self.file_bytes().len()
    }

    /// The file's bytes, whichever field holds them.
    ///
    /// A valid UTF-8 file keeps only `text`, so everything that needs the bytes
    /// asks here: `raw` is empty for such a file, by design.
    fn file_bytes(&self) -> &[u8] {
        if self.raw.is_empty() {
            self.text.as_bytes()
        } else {
            &self.raw
        }
    }

    /// True when the file is valid UTF-8, so [`Source::text`] is its bytes.
    ///
    /// The decoded text is identical to the file exactly when the offset map is
    /// the identity, which is what this reports. Callers that hand `text` to
    /// something that cannot carry a byte string — JSON, which is Unicode by
    /// definition — check this first rather than substituting U+FFFD for each bad
    /// byte and calling the result "the file".
    pub fn is_valid_utf8(&self) -> bool {
        self.map.is_identity()
    }

    /// The raw file bytes, as read from disk.
    ///
    /// This is the coordinate space every [`Span`] indexes. Exposed so that
    /// format detection can ask byte-level questions (is this text?) without
    /// going through the decoded copy, which is longer than the file whenever
    /// the file is not valid UTF-8.
    pub fn raw_bytes(&self) -> &[u8] {
        self.file_bytes()
    }

    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    /// 1-based line number containing byte `offset`.
    pub fn line_of(&self, offset: usize) -> usize {
        let offset = offset.min(self.file_bytes().len());
        match self.line_starts.binary_search(&offset) {
            Ok(i) => i + 1,
            Err(i) => i,
        }
    }

    /// Raw byte offset where `line` (1-based) starts.
    pub fn line_start(&self, line: usize) -> usize {
        if line == 0 {
            return 0;
        }
        match self.line_starts.get(line - 1) {
            Some(&s) => s,
            None => self.file_bytes().len(),
        }
    }

    /// Raw byte offset of the terminator of `line` (1-based), excluding any
    /// `\r`.
    pub fn line_end(&self, line: usize) -> usize {
        if line == 0 || line > self.line_count() {
            return self.file_bytes().len();
        }
        let start = self.line_starts[line - 1];
        // The terminator of a non-final line is the `\n` that precedes the next
        // line's start. The final line has no terminator to back off.
        let raw_end = if line < self.line_count() {
            self.line_starts[line] - 1
        } else {
            self.file_bytes().len()
        };
        if raw_end > start && self.file_bytes()[raw_end - 1] == b'\r' {
            raw_end - 1
        } else {
            raw_end
        }
    }

    /// Decoded text of `line` (1-based), without its terminator.
    ///
    /// Invalid bytes become U+FFFD. For the exact file bytes use
    /// [`Source::line_bytes`].
    pub fn line_text(&self, line: usize) -> &str {
        self.slice(self.span_of_lines(line, line))
    }

    /// Raw bytes of `line` (1-based), without its terminator.
    pub fn line_bytes(&self, line: usize) -> &[u8] {
        self.slice_bytes(self.span_of_lines(line, line))
    }

    /// Span covering lines `a..=b` (1-based, inclusive), terminators included
    /// for every line but the last.
    pub fn span_of_lines(&self, a: usize, b: usize) -> Span {
        Span::new(self.line_start(a.max(1)), self.line_end(b))
    }

    /// Extend `span` forward over the separator whitespace that follows it: any
    /// trailing spaces on its own last line, that line's terminator, and every
    /// blank line after it.
    ///
    /// ## Why
    ///
    /// Item spans delimit *meaningful* bytes: the line of a heading, the lines
    /// of a declaration. The newline and blank lines that separate one item from
    /// the next therefore belong to no item, so a reader walking spans in order
    /// sees gaps of pure whitespace between them. Absorbing that whitespace makes
    /// the items contiguous up to the next piece of real content, so a consumer
    /// can iterate spans without computing what sits between them.
    ///
    /// ## The bound
    ///
    /// The extension stops at the **start of the first non-blank line**. That
    /// bound is load-bearing, and it is the reason the rule is not simply "the
    /// first non-whitespace byte":
    ///
    /// * A Markdown heading stops at the prose beneath it rather than running to
    ///   the next heading, so `-x` on a heading still returns the heading.
    /// * A line's *leading indentation* is whitespace but belongs to that line.
    ///   Absorbing it would put an item's end inside the next item, which is a
    ///   partial span overlap -- exactly what [`crate::Summary`] forbids. Two
    ///   adjacent indented job lines are the case that caught this: the first
    ///   job's span ran two bytes into the second's indentation.
    ///
    /// Stopping at a line start means adjacent items *touch* (`A.end ==
    /// B.start`); touching spans do not overlap. The cost is the blank lines
    /// between items -- a handful of bytes, which a consumer ignores by trimming.
    pub fn extend_span_over_trailing_whitespace(&self, span: Span) -> Span {
        let bytes = self.file_bytes();
        let mut end = span.end;

        // Trailing spaces/tabs on the item's own last line.
        while end < bytes.len() && matches!(bytes[end], b' ' | b'\t') {
            end += 1;
        }
        // That line's terminator. Reaching end of file, or a byte that is not a
        // terminator, means there is nothing more to absorb.
        if end < bytes.len() && bytes[end] == b'\r' {
            end += 1;
        }
        if end >= bytes.len() || bytes[end] != b'\n' {
            return Span::new(span.start, end);
        }
        end += 1;

        // Whole blank lines, stopping at the start of the first non-blank line.
        loop {
            let mut probe = end;
            while probe < bytes.len() && matches!(bytes[probe], b' ' | b'\t' | b'\r') {
                probe += 1;
            }
            if probe >= bytes.len() {
                // Trailing whitespace at end of file: absorb all of it.
                end = bytes.len();
                break;
            }
            if bytes[probe] != b'\n' {
                break;
            }
            // A blank line: absorb it, terminator included.
            end = probe + 1;
        }

        Span::new(span.start, end)
    }

    /// The raw file bytes a span covers.
    ///
    /// This is what a span *means*: `bytes[span.start..span.end]` is exactly the
    /// bytes the item describes, whatever the file's encoding.
    pub fn slice_bytes(&self, span: Span) -> &[u8] {
        let start = span.start.min(self.file_bytes().len());
        let end = span.end.min(self.file_bytes().len());
        if start >= end {
            &[]
        } else {
            &self.file_bytes()[start..end]
        }
    }

    /// The decoded text a span covers, for display.
    ///
    /// Byte-identical to [`Source::slice_bytes`] when the file is valid UTF-8.
    pub fn slice(&self, span: Span) -> &str {
        let len = self.text.len();
        // Every end is rounded out to a char boundary. A span that begins inside
        // a character — which happens whenever a caller derives offsets from the
        // *raw* bytes of a file that is not valid UTF-8, and always happens for a
        // span inside a multi-byte character in such a file — would otherwise
        // panic on `&self.text[a..b]`. Returning the whole character is the
        // honest answer: the item's region includes those bytes.
        let start = clamp_up(&self.text, span.start.min(len));
        let end = clamp_up(&self.text, span.end.min(len));
        if self.map.is_identity() {
            let start = start.min(len);
            let end = end.min(len);
            return if start >= end {
                ""
            } else {
                &self.text[start..end]
            };
        }
        let ts = self.map.to_text(span.start.min(self.file_bytes().len()));
        let te = self.map.to_text(span.end.min(self.file_bytes().len()));
        let ts = clamp_up(&self.text, ts.min(len));
        let te = clamp_down(&self.text, te.min(len));
        if ts >= te {
            ""
        } else {
            &self.text[ts..te]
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

    // ---- span extension over separator whitespace ----

    #[test]
    fn extends_over_newline_and_blank_lines() {
        let s = Source::from_text("abc\n\n\ndef\n");
        // `abc` spans 0..3; the two blank lines and the newline are absorbed,
        // stopping at the start of `def`.
        let span = s.extend_span_over_trailing_whitespace(Span::new(0, 3));
        assert_eq!(span, Span::new(0, 6));
        assert_eq!(s.slice(span), "abc\n\n\n");
    }

    #[test]
    fn does_not_extend_past_a_non_blank_line() {
        let s = Source::from_text("abc\ndef\n");
        let span = s.extend_span_over_trailing_whitespace(Span::new(0, 3));
        assert_eq!(span, Span::new(0, 4), "only the terminator is absorbed");
    }

    #[test]
    fn does_not_absorb_the_next_lines_indentation() {
        // The failure that produced a partial overlap: absorbing the two spaces
        // of `  second` would run the first item into the second.
        let s = Source::from_text("first\n  second\n");
        let span = s.extend_span_over_trailing_whitespace(Span::new(0, 5));
        assert_eq!(span, Span::new(0, 6), "stop at the start of line 2");
        assert!(!s.slice(span).contains("  second"));
    }

    #[test]
    fn absorbs_trailing_spaces_on_the_last_line() {
        let s = Source::from_text("abc   \ndef\n");
        let span = s.extend_span_over_trailing_whitespace(Span::new(0, 3));
        assert_eq!(span, Span::new(0, 7));
    }

    #[test]
    fn absorbs_to_end_of_file() {
        let s = Source::from_text("abc\n\n\n");
        let span = s.extend_span_over_trailing_whitespace(Span::new(0, 3));
        assert_eq!(span, Span::new(0, 6));
    }

    #[test]
    fn handles_crlf() {
        let s = Source::from_text("abc\r\n\r\ndef\r\n");
        let span = s.extend_span_over_trailing_whitespace(Span::new(0, 3));
        // Absorbs `\r\n`, then the blank line's `\r\n` (bytes 5..7), and
        // stops at `def`.
        assert_eq!(span, Span::new(0, 7));
        assert_eq!(s.slice(span), "abc\r\n\r\n");
    }

    #[test]
    fn adjacent_items_touch_without_overlapping() {
        // Items begin at line starts, so the case that matters is two items on
        // consecutive lines with no blank line between them.
        let s = Source::from_text("aaa\nbbb\n");
        let first = s.extend_span_over_trailing_whitespace(Span::new(0, 3));
        let second = s.extend_span_over_trailing_whitespace(Span::new(4, 7));
        assert_eq!(first.end, second.start, "touching, not overlapping");
    }

    #[test]
    fn next_lines_indentation_is_left_to_the_next_item() {
        // An item's span starts at its line start, indentation included, so the
        // extension must not steal it: doing so was the partial-overlap bug.
        let s = Source::from_text("first\n  second\n");
        let first = s.extend_span_over_trailing_whitespace(Span::new(0, 5));
        let second = s.extend_span_over_trailing_whitespace(Span::new(6, 14));
        assert_eq!(first.end, 6);
        assert_eq!(second.start, 6);
        assert_eq!(s.slice(second), "  second\n");
    }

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

    // ---- invalid UTF-8: spans must address raw file bytes ----

    fn source_from_bytes(bytes: &[u8]) -> Source {
        Source::from_bytes(None, bytes)
    }

    #[test]
    fn invalid_utf8_offset_is_raw_not_decoded() {
        // `bar` begins at raw byte 42. The two bad bytes before it each grow to
        // a 3-byte U+FFFD, so a span into the decoded text would say 46.
        let bytes = b"module M where\n-- caf\xe9 (\xe9 = bad)\nbar :: Int\nbar = 1\n";
        let s = source_from_bytes(bytes);
        // Start of line 3, which is where `bar :: Int` begins.
        let needle: &[u8] = b"bar :: Int";
        let raw_bar = bytes
            .windows(needle.len())
            .position(|w| w == needle)
            .expect("fixture contains the declaration");

        let span = s.span_of_lines(3, 4);
        assert_eq!(span.start, raw_bar);
        // The invariant that was broken: slicing the raw file at the span must
        // yield exactly the item's bytes.
        assert_eq!(s.slice_bytes(span), b"bar :: Int\nbar = 1");
        assert_eq!(&bytes[span.start..span.end], b"bar :: Int\nbar = 1");
    }

    #[test]
    fn invalid_utf8_every_line_start_is_raw() {
        let bytes = b"a\xffb\nc\xfed\ne\n";
        let s = source_from_bytes(bytes);
        for line in 1..=s.line_count() {
            let start = s.line_start(line);
            let end = s.line_end(line);
            assert!(
                end <= bytes.len(),
                "line {line} end {end} past buffer {}",
                bytes.len()
            );
            assert!(
                start == 0 || bytes.get(start.wrapping_sub(1)) == Some(&b'\n'),
                "line {line} start {start} is not at a line boundary"
            );
        }
        assert_eq!(s.slice_bytes(s.span_of_lines(3, 3)), b"e");
    }

    #[test]
    fn decoded_slice_replaces_invalid_bytes() {
        let bytes = b"abc\xffdef";
        let s = source_from_bytes(bytes);
        let all = Span::new(0, bytes.len());
        // Raw is exact.
        assert_eq!(s.slice_bytes(all), bytes);
        // Decoded shows U+FFFD in place of the bad byte.
        assert_eq!(s.slice(all), "abc\u{fffd}def");
    }

    #[test]
    fn byte_len_is_raw_length() {
        let bytes = b"abc\xffdef";
        let s = source_from_bytes(bytes);
        assert_eq!(s.byte_len(), bytes.len());
        // The decoded text is longer; byte_len must not report that.
        assert!(s.text().len() > s.byte_len());
    }

    #[test]
    fn valid_utf8_multibyte_is_identity() {
        // Valid multi-byte text must not perturb offsets: raw == text.
        let text = "héllo → wörld\nzweite zeile\n";
        let s = Source::from_text(text);
        assert_eq!(s.byte_len(), text.len());
        assert_eq!(s.slice(Span::new(0, s.byte_len())), text);
        assert_eq!(s.line_start(2), text.find("zweite").unwrap());
    }

    #[test]
    fn span_of_lines_covers_raw_bytes_with_invalid_input() {
        let bytes = b"one\xff\ntwo\n";
        let s = source_from_bytes(bytes);
        let span = s.span_of_lines(1, 2);
        assert_eq!(s.slice_bytes(span), b"one\xff\ntwo");
    }
}
