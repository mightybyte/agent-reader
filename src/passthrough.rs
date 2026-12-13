//! Under a size threshold, printing the file beats summarizing it.
//!
//! `agr` exists to make a *large* file cheap to read: a header, a kind count,
//! one line per item, and the caller jumps to what matters. Every part of that
//! is overhead on a small file. A 300-byte source file summarized as a header
//! plus three section lines can easily cost more tokens than the file itself,
//! and the reader has learned nothing it could not have read directly.
//!
//! That matters because the shape this tool is built for is a caller that pipes
//! *every* read through it — an agent harness replacing `FILE_READ`. Such a
//! caller does not choose per file whether a summary pays off; the format does,
//! and so does the reader's own token accounting. So the crossover point is
//! stated by the caller via `--passthrough-below <BYTES>`, and this module
//! implements the two answers it implies: is this file under the limit, and
//! what does "print it instead" mean.
//!
//! ## Exactly `cat`
//!
//! A passed-through file contributes its own bytes to stdout and nothing else:
//! no header, no kind count, no trailing newline the file did not have, no
//! re-encoding. The bytes are [`Source::raw_bytes`], the coordinate space every
//! [`Span`](crate::Span) indexes, so the output is byte-identical to the file
//! even when the file is not valid UTF-8. Printing the *decoded* text instead
//! would substitute U+FFFD for each bad byte and turn a 7-byte file into a
//! 9-byte one, which is not what `cat` would have done.
//!
//! ## What is compared, and what is excluded
//!
//! The comparison is the file's length in bytes, and it is **exclusive**: a
//! file of exactly `BYTES` is summarized. That lets a caller state "smaller
//! than N" without off-by-one reasoning.
//!
//! Binary files never pass through. `agr`'s contract is that what it writes to
//! stdout is text (`-o json` is JSON, `-o labels` is records) and never a
//! binary blob, and a 200-byte PNG is still a PNG. Those files keep the
//! behaviour they have without this flag: `skipped: binary` on stderr, exit 1.

use crate::source::Source;
use crate::summarize::looks_like_text;

/// Is `source` under `limit` and plausible text, so it should be printed
/// verbatim rather than summarized?
///
/// `None` (the flag was not given) is always `false`, which is what keeps the
/// tool's behaviour unchanged for callers that do not opt in.
pub fn applies(source: &Source, limit: Option<usize>) -> bool {
    match limit {
        // Strictly less than: a file of exactly `limit` bytes is summarized.
        Some(limit) if source.byte_len() < limit => looks_like_text(source.raw_bytes()),
        _ => false,
    }
}

/// Write `source`'s bytes to `out`, exactly as `cat` would.
///
/// Byte-for-byte, from the raw file bytes: this is the whole point of the flag,
/// so it must not go through the decoded text.
pub fn emit(source: &Source, out: &mut impl std::io::Write) -> std::io::Result<()> {
    out.write_all(source.raw_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_limit_never_applies() {
        let source = Source::from_text("module M where\n");
        assert!(!applies(&source, None));
    }

    #[test]
    fn limit_is_exclusive() {
        let source = Source::from_text("abc\n");
        assert_eq!(source.byte_len(), 4);
        assert!(
            !applies(&source, Some(4)),
            "exactly the limit is summarized"
        );
        assert!(
            applies(&source, Some(5)),
            "below the limit is passed through"
        );
    }

    #[test]
    fn zero_limit_passes_nothing_through() {
        let source = Source::from_text("");
        assert!(!applies(&source, Some(0)));
        assert!(
            applies(&source, Some(1)),
            "an empty file is under any limit > 0"
        );
    }

    #[test]
    fn binary_is_never_passed_through() {
        // A tiny binary file is still binary: `cat` would copy it, but `agr`'s
        // stdout is text by contract. It stays on the "skipped: binary" path.
        let bytes = [0x89, b'P', b'N', b'G', 0x00, 0x01];
        let source = Source::from_bytes(Some("icon.png".into()), &bytes);
        assert!(!applies(&source, Some(4096)));
    }

    #[test]
    fn output_is_byte_identical_including_invalid_utf8() {
        // Invalid UTF-8 is the case that catches a decoded-text implementation:
        // lossy decoding turns each bad byte into a 3-byte U+FFFD, so the
        // printed bytes would not be the file's bytes.
        let bytes = b"fn main() {\n    let s = \"\xff\xfe\";\n}\n";
        let source = Source::from_bytes(Some("x.rs".into()), bytes);
        assert!(applies(&source, Some(1024)));

        let mut out: Vec<u8> = Vec::new();
        emit(&source, &mut out).unwrap();
        assert_eq!(out, bytes, "passthrough must not re-encode");
    }

    #[test]
    fn output_is_byte_identical_with_no_trailing_newline() {
        // The "no newline the file did not have" half of the promise. A
        // `println!`-shaped implementation appends one here and silently changes
        // the file it claims to be copying.
        let bytes = b"(a=1)";
        let source = Source::from_bytes(Some("x.nix".into()), bytes);
        let mut out: Vec<u8> = Vec::new();
        emit(&source, &mut out).unwrap();
        assert_eq!(out, bytes);
    }
}
