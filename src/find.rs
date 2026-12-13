//! Content search over file bytes.
//!
//! Search is a lower-level operation than summarization: the user supplies data
//! **and a needle**, and the answer is "here is where your needle occurs". A
//! match is reported as a half-open byte span `[start, end)` into the original
//! file bytes, so `file_bytes[start..end]` yields exactly the matched bytes.
//!
//! See `docs/requirements/search-requirements.md` for the full design.

use regex::bytes::Regex as ByteRegex;

use crate::source::{Source, Span};

/// A compiled search needle.
#[derive(Debug)]
pub enum Needle {
    /// Case-sensitive literal substring.
    Literal { bytes: Vec<u8>, case_insensitive: bool },
    /// A compiled regex over raw bytes.
    Regex(ByteRegex),
}

impl Needle {
    /// Parse a needle specification.
    ///
    /// `re:<pattern>` compiles a regex; `lit:<text>` is a literal; anything else
    /// is a case-sensitive literal. An empty needle is rejected.
    pub fn parse(spec: &str, case_insensitive: bool) -> Result<Needle, String> {
        if spec.is_empty() {
            return Err("empty needle".to_owned());
        }
        if let Some(pattern) = spec.strip_prefix("re:") {
            let mut builder = regex::bytes::RegexBuilder::new(pattern);
            builder.case_insensitive(case_insensitive);
            let re = builder
                .build()
                .map_err(|e| format!("invalid regex {pattern:?}: {e}"))?;
            return Ok(Needle::Regex(re));
        }
        if let Some(text) = spec.strip_prefix("lit:") {
            return Ok(Needle::Literal {
                bytes: text.as_bytes().to_vec(),
                case_insensitive,
            });
        }
        Ok(Needle::Literal {
            bytes: spec.as_bytes().to_vec(),
            case_insensitive,
        })
    }
}

/// One match: a byte span into the original file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    pub span: Span,
}

/// Find all non-overlapping matches of `needle` in `source`'s raw bytes.
///
/// Matches are returned in ascending byte order. Literal search uses a
/// first-byte scan then compare (memchr-shaped); regex uses `regex::bytes`.
pub fn find(source: &Source, needle: &Needle) -> Vec<Match> {
    let bytes = source.raw_bytes();
    match needle {
        Needle::Literal {
            bytes: pat,
            case_insensitive,
        } => {
            if pat.is_empty() {
                return Vec::new();
            }
            if *case_insensitive {
                find_literal_ci(bytes, pat)
            } else {
                find_literal(bytes, pat)
            }
        }
        Needle::Regex(re) => {
            let mut out = Vec::new();
            for m in re.find_iter(bytes) {
                out.push(Match {
                    span: Span::new(m.start(), m.end()),
                });
            }
            out
        }
    }
}

/// Case-sensitive literal search: scan for the first byte, then compare.
fn find_literal(bytes: &[u8], pat: &[u8]) -> Vec<Match> {
    let mut out = Vec::new();
    if pat.is_empty() || bytes.len() < pat.len() {
        return out;
    }
    let first = pat[0];
    let mut i = 0;
    while i + pat.len() <= bytes.len() {
        if bytes[i] == first && &bytes[i..i + pat.len()] == pat {
            out.push(Match {
                span: Span::new(i, i + pat.len()),
            });
            i += pat.len();
        } else {
            i += 1;
        }
    }
    out
}

/// Case-insensitive literal search (ASCII fold only).
fn find_literal_ci(bytes: &[u8], pat: &[u8]) -> Vec<Match> {
    let mut out = Vec::new();
    if pat.is_empty() || bytes.len() < pat.len() {
        return out;
    }
    let lower_pat: Vec<u8> = pat.iter().map(|b| b.to_ascii_lowercase()).collect();
    let mut i = 0;
    while i + lower_pat.len() <= bytes.len() {
        let candidate: Vec<u8> = bytes[i..i + lower_pat.len()]
            .iter()
            .map(|b| b.to_ascii_lowercase())
            .collect();
        if candidate == lower_pat {
            out.push(Match {
                span: Span::new(i, i + lower_pat.len()),
            });
            i += lower_pat.len();
        } else {
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_finds_all_occurrences() {
        let src = Source::from_text("hello world hello\n");
        let needle = Needle::parse("hello", false).unwrap();
        let matches = find(&src, &needle);
        assert_eq!(matches.len(), 2);
        assert_eq!(matches[0].span, Span::new(0, 5));
        assert_eq!(matches[1].span, Span::new(12, 17));
    }

    #[test]
    fn literal_is_case_sensitive() {
        let src = Source::from_text("Hello hello HELLO\n");
        let needle = Needle::parse("hello", false).unwrap();
        let matches = find(&src, &needle);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].span, Span::new(6, 11));
    }

    #[test]
    fn case_insensitive_folds_ascii() {
        let src = Source::from_text("Hello hello HELLO\n");
        let needle = Needle::parse("hello", true).unwrap();
        let matches = find(&src, &needle);
        assert_eq!(matches.len(), 3);
    }

    #[test]
    fn regex_finds_matches() {
        let src = Source::from_text("foo123 bar456 baz\n");
        let needle = Needle::parse(r"re:\d+", false).unwrap();
        let matches = find(&src, &needle);
        assert_eq!(matches.len(), 2);
        assert_eq!(&src.raw_bytes()[matches[0].span.start..matches[0].span.end], b"123");
        assert_eq!(&src.raw_bytes()[matches[1].span.start..matches[1].span.end], b"456");
    }

    #[test]
    fn empty_needle_is_rejected() {
        assert!(Needle::parse("", false).is_err());
        // `re:` compiles as a valid empty-matching regex, which is a valid
        // (if surprising) needle — not rejected.
        assert!(Needle::parse("re:", false).is_ok());
    }

    #[test]
    fn lit_prefix_is_literal() {
        let src = Source::from_text("re:hello\n");
        let needle = Needle::parse("lit:re:hello", false).unwrap();
        let matches = find(&src, &needle);
        assert_eq!(matches.len(), 1);
    }

    #[test]
    fn matches_are_non_overlapping() {
        let src = Source::from_text("aaaa\n");
        let needle = Needle::parse("aa", false).unwrap();
        let matches = find(&src, &needle);
        assert_eq!(matches.len(), 2);
        assert_eq!(matches[0].span, Span::new(0, 2));
        assert_eq!(matches[1].span, Span::new(2, 4));
    }
}
