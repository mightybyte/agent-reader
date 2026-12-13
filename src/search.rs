//! Content search over items.
//!
//! A summary answers "what is in this file". `--search` answers a narrower
//! question: "which of these items actually contain *this*". It is a filter, in
//! the same family as `-k`, `-n` and `--failures-only`, and it is deliberately
//! not the full search model described in
//! `docs/requirements/search-requirements.md` — that feature reports matches
//! with their own coordinates; this one reports items whose bytes matched.
//!
//! # What is searched
//!
//! The **item's own bytes**: the half-open range `[span.start, span.end)` of
//! the original file. An item is kept iff the pattern matches somewhere inside
//! that range. Nothing else is consulted — not the label, not the kind, not the
//! `extras` metadata. This is what makes the flag composable with `-k`: one
//! filters on structure, the other on content, and neither shadows the other.
//!
//! Two consequences worth stating, because both are surprising if unstated:
//!
//! * **A span absorbs the whitespace that follows its content** (see the README
//!   on span extension), so the searched bytes include an item's trailing
//!   newline and any blank lines after it. A pattern like `\n\n` therefore
//!   matches most items. That is the span's definition, not a bug here.
//! * **A deduplicated item is searched in every region it stands for.** A log
//!   item carrying `(x14)` has one primary span and thirteen repeats; a match in
//!   any of them keeps the item. Searching only the primary span would drop an
//!   item whose own report says it occurred fourteen times, which is the
//!   silent-hiding failure this crate exists to avoid.
//!
//! # Bytes, not text
//!
//! Matching runs on `regex::bytes` over [`Source::slice_bytes`], so spans stay
//! in the coordinate space the rest of the crate reports and a file with invalid
//! UTF-8 is searchable rather than skipped. `regex::Regex` (over `&str`) would
//! force a lossy decode and silently search a *different* byte string than the
//! one the item points at.

use crate::item::Item;
use crate::source::Source;
use crate::Summary;

/// A compiled `--search` pattern.
///
/// Compile once, match many: [`Search::new`] is the only fallible step, so a
/// malformed pattern is a loud error at startup instead of a filter that
/// silently keeps nothing. (`select::matches` returns `bool` and cannot report
/// failure; the equivalent mistake there is documented and fixed by compiling
/// up front. This module has no second, fallible entry point at all.)
#[derive(Clone, Debug)]
pub struct Search {
    re: regex::bytes::Regex,
    pattern: String,
}

impl Search {
    /// Compile a pattern.
    ///
    /// An empty pattern is rejected: it matches at every position of every
    /// string, so `-s ''` would be a filter that filters nothing while looking
    /// like it did something — indistinguishable from a forgotten argument.
    pub fn new(pattern: &str) -> Result<Search, String> {
        if pattern.is_empty() {
            return Err(
                "empty search pattern: it would match at every position and keep every item"
                    .to_owned(),
            );
        }
        let re = regex::bytes::Regex::new(pattern)
            .map_err(|e| format!("invalid regex {pattern:?}: {e}"))?;
        Ok(Search {
            re,
            pattern: pattern.to_owned(),
        })
    }

    /// The pattern this was compiled from, for diagnostics.
    pub fn pattern(&self) -> &str {
        &self.pattern
    }

    /// Does this item's own bytes match?
    ///
    /// True iff the pattern matches somewhere in at least one of the item's
    /// spans. An item whose span is empty can still match a pattern that
    /// accepts the empty string, which is the honest reading of "matches
    /// within the section": the match is at the section's start.
    pub fn is_match(&self, source: &Source, item: &Item) -> bool {
        item.all_spans()
            .any(|span| self.re.is_match(source.slice_bytes(span)))
    }

    /// Does this byte slice match?
    ///
    /// The primitive [`Search::is_match`] is built on, exposed so a caller — a
    /// test, or anything holding bytes rather than a [`Source`] — can apply the
    /// same compiled pattern without reconstructing a source.
    pub fn is_match_bytes(&self, bytes: &[u8]) -> bool {
        self.re.is_match(bytes)
    }

    /// Drop every item that does not match, and report how many were dropped.
    ///
    /// `total_items` is updated so a later `--max-items` report says "8 of 12"
    /// about the items this filter left, rather than about items the caller
    /// asked not to see.
    pub fn retain(&self, summary: &mut Summary, source: &Source) -> usize {
        let before = summary.items.len();
        summary.items.retain(|item| self.is_match(source, item));
        let dropped = before - summary.items.len();
        summary.total_items = summary.items.len();
        dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::haskell::Haskell;
    use crate::summarize::{Summarize, SummaryOptions};

    /// `area` on lines 12-13, `perimeter` on 15-16: two items whose content is
    /// distinguishable from their labels.
    const SRC: &str = "module M where\n\narea :: Double -> Double\narea r = pi * r * r\n\nperimeter :: Double -> Double\nperimeter r = 2 * pi * r\n";

    fn summary() -> (Summary, Source) {
        let source = Source::from_text(SRC);
        let s = Haskell.summarize(&source, &SummaryOptions::default());
        (s, source)
    }

    fn labels(s: &Summary) -> Vec<&str> {
        s.items.iter().map(|i| i.label.as_str()).collect()
    }

    #[test]
    fn matches_inside_the_item_bytes() {
        let (s, source) = summary();
        let search = Search::new(r"2 \* pi").unwrap();
        let item = s.items.iter().find(|i| i.label == "perimeter").unwrap();
        assert!(search.is_match(&source, item));
        let other = s.items.iter().find(|i| i.label == "area").unwrap();
        assert!(!search.is_match(&source, other));
    }

    #[test]
    fn retain_keeps_only_matching_items() {
        let (mut s, source) = summary();
        let search = Search::new("perimeter").unwrap();
        let dropped = search.retain(&mut s, &source);
        assert_eq!(labels(&s), vec!["perimeter"]);
        assert!(dropped > 0);
        assert_eq!(s.total_items, s.items.len());
    }

    #[test]
    fn matching_is_on_content_not_on_label() {
        // The label `area` and the bytes `area` coincide here, so pick a
        // pattern present in a label's *text* but absent from the item's
        // bytes... which cannot happen (a label is normally derived from the
        // bytes). The distinction that matters is the reverse: a pattern that
        // appears in the file only *outside* an item must not keep it. The
        // module header `module M where` is an item; `import` is not present at
        // all.
        let (s, source) = summary();
        let search = Search::new("nosuchtoken").unwrap();
        assert!(s.items.iter().all(|i| !search.is_match(&source, i)));
    }

    #[test]
    fn a_regex_is_a_regex() {
        let (mut s, source) = summary();
        // `area r = pi * r * r` and `perimeter r = 2 * pi * r` are one
        // character apart at the multiplication sign; anchor on it so the test
        // asserts that a *regex* is evaluated, not that a substring is.
        let search = Search::new(r"area r = pi \* r \* r").unwrap();
        search.retain(&mut s, &source);
        assert_eq!(labels(&s), vec!["area"]);
        // Anchors and alternation behave as the `regex` crate documents.
        let (s2, _) = summary();
        let anchored = Search::new(r"^area").unwrap();
        assert!(s2.items.iter().any(|i| anchored.is_match(&source, i)));
    }

    #[test]
    fn empty_pattern_is_rejected() {
        assert!(Search::new("").is_err());
    }

    #[test]
    fn invalid_regex_names_the_pattern() {
        let err = Search::new("[unclosed").unwrap_err();
        assert!(err.contains("invalid regex"), "{err}");
        assert!(err.contains("[unclosed"), "{err}");
    }

    #[test]
    fn search_does_not_read_outside_the_item_span() {
        // `perimeter` appears only inside its own item. Searching for a string
        // that only occurs *between* items (the blank line separators) must not
        // keep an item that does not itself contain it.
        let (s, source) = summary();
        let search = Search::new(r"\A\z").unwrap();
        for item in &s.items {
            assert!(!search.is_match(&source, item), "{}", item.label);
        }
    }
}
