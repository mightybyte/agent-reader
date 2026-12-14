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
//! stated by `-b` / `--cat-below <BYTES>`, and this module implements the two
//! answers it implies: is this file under the limit, and what does "print it
//! instead" mean.
//!
//! The limit has a **default** ([`DEFAULT_LIMIT`]) rather than being opt-in, and
//! that is the same argument one step further. A harness that pipes every read
//! through `agr` does not pass a flag per read; if the cheap path were opt-in it
//! would never be taken, and every short file would pay more for its summary than
//! for its contents. `-b 0` turns the default off for a caller that wants the tool
//! as it was.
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

/// The size below which a file is printed instead of summarized, unless `-b`
/// says otherwise.
///
/// Chosen from measurement, not taste. Across 1,057 real source and documentation
/// files, the summary's size divided by the file's size is:
///
/// | file size | mean summary/file | summaries larger than the file |
/// | ---: | ---: | ---: |
/// | 100-150 B | 1.55 | 100% |
/// | 150-200 B | 1.25 | 79% |
/// | 200-250 B | 0.99 | 38% |
/// | 250-300 B | 0.87 | 20% |
/// | 300-350 B | 0.82 | 25% |
/// | 350-400 B | 0.69 | 8% |
/// | 400-450 B | 0.60 | 0% |
///
/// The crossover -- the point past which the summary is reliably the cheaper
/// answer -- is around 400 bytes, and 512 is a round number with a margin over
/// it. Below that a summary is not merely useless, it is a *loss*: the header
/// alone (marker, path, format, line and item counts, metadata, kind counts) is
/// on the order of a hundred bytes, which is half of a 250-byte file before a
/// single item is listed.
///
/// The floor is low on purpose. A file under 512 bytes costs less than 150 tokens
/// to read whole, so passing it through can never be the expensive mistake; a
/// larger default would spend real tokens to save none. `-b 0` restores the old
/// behaviour of summarizing everything.
pub const DEFAULT_LIMIT: usize = 512;

/// Is `source` under `limit` and plausible text, so it should be printed
/// verbatim rather than summarized?
///
/// `None` is always `false`. The CLI passes the flag's value, or `None` when an
/// explicit item-level request outranks the default limit (see `main.rs`); the
/// library has no default and no opinion, so a caller that does not want
/// passthrough simply does not ask for it.
///
/// The `limit == 0` case falls through to `false` too: "print files smaller than
/// nothing" is a way of turning the feature off, which is why `-b 0` summarizes
/// everything.
pub fn applies(source: &Source, limit: Option<usize>) -> bool {
    match limit {
        // Strictly less than: a file of exactly `limit` bytes is summarized.
        Some(limit) if source.byte_len() < limit => looks_like_text(source.raw_bytes()),
        _ => false,
    }
}

/// Is `source` under `limit` and also representable as a JSON string?
///
/// The same question as [`applies`], plus the one constraint `-o json` adds: a
/// JSON string is Unicode, so a file that is not valid UTF-8 cannot round-trip
/// through one. Passing it through as `"contents"` would mean substituting U+FFFD
/// for each bad byte and calling the result the file — a wrapper that lies about
/// its contents.
///
/// So the text format, which can carry any byte, uses [`applies`]; the JSON format
/// uses this and summarizes such a file instead. A summary of an invalid-UTF-8
/// file is correct output — its spans index the raw bytes, and `source_bytes`
/// reads exactly those — so the caller still learns the file's structure, which is
/// the whole job. The alternative, refusing the file in a JSON stream, would make
/// one bad byte somewhere in a tree break a parseable run.
pub fn applies_to_json(source: &Source, limit: Option<usize>) -> bool {
    applies(source, limit) && source.is_valid_utf8()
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
    fn the_default_limit_is_the_documented_constant() {
        // The constant is part of the CLI's contract (`--help` prints it), so it
        // is pinned rather than left to drift with an edit to this module.
        assert_eq!(DEFAULT_LIMIT, 512);
        // And it is used the way every other limit is: strictly below.
        let under = Source::from_text(&"x".repeat(DEFAULT_LIMIT - 1));
        let at = Source::from_text(&"x".repeat(DEFAULT_LIMIT));
        assert!(applies(&under, Some(DEFAULT_LIMIT)));
        assert!(!applies(&at, Some(DEFAULT_LIMIT)));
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
