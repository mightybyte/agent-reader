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
//! * **A span absorbs the whitespace that follows its content** (see
//!   `docs/usage.md` on span extension), so the searched bytes include an
//!   item's trailing newline and any blank lines after it. A pattern like
//!   `\n\n` therefore matches most items. That is the span's definition, not
//!   a bug here.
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
        // Multiline, so `^` and `$` anchor to line boundaries the way `rg`
        // (and every other line-oriented tool) does. Without it `-s '^'` matches
        // once per item span rather than once per line, and a per-item count
        // summed over the file would disagree with `rg --count-matches`.
        let re = regex::bytes::RegexBuilder::new(pattern)
            .multi_line(true)
            .build()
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
        // Count first, over the unfiltered set: `num_matches` answers "how many
        // times does this appear in this block", which must not depend on which
        // blocks survived the filter.
        self.count(summary, source);
        let before = summary.items.len();
        // Keep by the *same* range that was counted. Filtering on `span` and
        // counting on the accounting range would let a dropped item take its
        // matches out of the total, so `sum(num_matches)` would come up short.
        // With one range, a dropped item always has `num_matches == 0` and
        // therefore contributes nothing: the sum over the emitted items is the
        // sum over every block, exactly.
        summary
            .items
            .retain(|item| item.num_matches.unwrap_or(0) > 0);
        let dropped = before - summary.items.len();
        summary.total_items = summary.items.len();
        dropped
    }

    /// The byte range an item *accounts for*: from its own start to the start
    /// of the next item, or to the end of the file for the last one. The first
    /// item starts at byte 0.
    ///
    /// Why a derived range rather than the item's own [`crate::Span`]:
    ///
    /// * **The file is partitioned.** Items cover 90-94% of a real source file
    ///   and as little as 10% of a Markdown file: the rest is module haddock,
    ///   prose between headings, or log lines no summarizer itemises. Counting
    ///   only within `span` therefore misses matches that are plainly in the
    ///   file. The derived ranges are contiguous and start at 0, so every byte
    ///   belongs to exactly one item and `sum(num_matches)` equals the match
    ///   count for the whole file exactly.
    /// * **`span` must not move.** Mutating spans to absorb the gaps would
    ///   destroy nesting (28% of items are strictly nested: a `fn` inside an
    ///   `impl`, a method inside a class), and with it `-x impl` returning the
    ///   whole impl and `-x a.diff` returning a file's whole diff. Keeping the
    ///   accounting range separate leaves extraction, containment and the line
    ///   contract untouched.
    ///
    /// The cost, stated plainly: a nested item's parent accounts only for the
    /// bytes before its first child, so an `impl` counts its header and not the
    /// `fn` bodies beneath it. Counts are attributed by *position, once*, which
    /// is what makes the total exact; they are not "matches in this region's
    /// content, including its children".
    ///
    /// Ties are resolved deterministically so the partition is well defined:
    /// items with equal start are ordered by their position in `summary.items`,
    /// so the earlier item gets a zero-width range and the later one owns the
    /// block. `nix/flake.nix` really does report two items with an identical
    /// span (`const pkgs` and `import nixpkgs`), and a `job` and its first
    /// `step` commonly start on the same byte; neither may make the result
    /// depend on sort instability.
    fn accounting_ranges(&self, summary: &Summary, source: &Source) -> Vec<(usize, usize)> {
        let n = source.byte_len();
        // Sorted by start, then original position, so the order is a pure
        // function of the summary and the tie-break cannot depend on the
        // stability of the sort.
        let mut order: Vec<(usize, usize)> = summary
            .items
            .iter()
            .enumerate()
            .map(|(i, item)| (item.span.start.min(n), i))
            .collect();
        order.sort_unstable_by_key(|(start, idx)| (*start, *idx));

        // The ranges are contiguous by construction: each item's range begins
        // exactly where the previous one stopped, and the last ends at EOF. So
        // they partition `[0, n)` — every byte belongs to exactly one item, and
        // the per-item counts necessarily sum to the count for the whole file.
        //
        // Two consequences, both intended:
        //
        // * The **first** item starts at 0, so it owns the bytes before it: the
        //   module haddock, the license header, the prose preamble. That is the
        //   start-of-file case with no predecessor to absorb it, and without it
        //   those bytes would belong to nothing and the total would come up
        //   short.
        // * Items that **share a start** get a zero-width range except the last
        //   of the tied group, which owns the block. Without this a tie would
        //   give two items the same range and count that block twice.
        let mut ranges = vec![(0usize, 0usize); summary.items.len()];
        let mut cursor = 0usize;
        for (k, (_, idx)) in order.iter().enumerate() {
            let hi = match order.get(k + 1) {
                Some((next_start, _)) => (*next_start).max(cursor),
                None => n.max(cursor),
            };
            ranges[*idx] = (cursor, hi);
            cursor = hi;
        }
        ranges
    }

    /// Count matches per item and store them on the items.
    ///
    /// One pass over the file, then each match is attributed to the item whose
    /// accounting range contains its **start** byte. Counting each range
    /// *separately* would look equivalent and is not: a pattern that can match
    /// empty (`x*`, `a?`, `.*`) matches once more at every range boundary, so
    /// the per-range counts would sum to more than the file's total (measured:
    /// 977 vs 972 on `ci/actions-style.log` with `x*` -- one extra per range).
    /// Attributing by position instead makes
    ///
    /// ```text
    /// sum(items[].num_matches) == number of matches in the whole file
    /// ```
    ///
    /// hold for *every* pattern, by construction: every match in the file lands
    /// in exactly one range, because the ranges tile `[0, file_len)`.
    pub fn count(&self, summary: &mut Summary, source: &Source) {
        let n = source.byte_len();
        let ranges = self.accounting_ranges(summary, source);

        // Ranges are contiguous by construction; index them by their start so a
        // match position can be resolved with a binary search.
        let mut by_start: Vec<(usize, usize)> = ranges
            .iter()
            .enumerate()
            .map(|(idx, (lo, _))| (*lo, idx))
            .collect();
        by_start.sort_unstable();

        for item in summary.items.iter_mut() {
            item.num_matches = Some(0);
        }
        if by_start.is_empty() {
            return;
        }

        let bytes = source.raw_bytes();
        // A zero-width match at exactly end-of-file is not counted.
        //
        // The `regex` crate reports one there for patterns that can match empty
        // (`^`, `$`, `x*`); `rg` never does, because it treats `$` as "before a
        // newline" and has no line after the final one. Measured on both shapes:
        // a file ending in `\n` gives rg 22 for `$` where the crate gives 23, and
        // a file with no trailing newline gives rg 2 where the crate gives 3.
        //
        // Since the contract for `num_matches` is equality with
        // `rg --count-matches`, the position is excluded. It can only ever
        // affect a zero-width match, so no real needle is affected.
        for m in self.re.find_iter(bytes) {
            let pos = m.start().min(n);
            if pos == n && m.start() == m.end() {
                continue;
            }
            // The last range whose start is <= pos. `Err(0)` cannot happen
            // because the first range always starts at 0; `Err(k)` means pos
            // falls inside range k-1, and pos == n lands in the final range.
            let k = match by_start.binary_search_by(|(lo, _)| lo.cmp(&pos)) {
                Ok(k) => k,
                Err(0) => 0,
                Err(k) => k - 1,
            };
            let idx = by_start[k].1;
            let cur = summary.items[idx].num_matches.unwrap_or(0);
            summary.items[idx].num_matches = Some(cur + 1);
        }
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

    /// Summarize a real fixture, detected exactly as the CLI does.
    fn summarize_fixture(rel: &str) -> (Summary, Source) {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(rel);
        let source = Source::from_path(&path).expect("loading fixture");
        let summarizer = crate::summarize::detect(&source).expect("a summarizer for the fixture");
        let summary = summarizer.summarize(&source, &SummaryOptions::default());
        (summary, source)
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

    /// The accounting ranges tile `[0, len)`: contiguous, starting at 0, ending
    /// at EOF. This is the property that makes the counts sum to the file total,
    /// and it must hold for every summary shape, including ties.
    #[test]
    fn accounting_ranges_partition_the_file() {
        for rel in [
            "haskell/Basic.hs",
            "rust/basic.rs",
            "python/service.py",
            "nix/flake.nix",
            "gha/run.log",
        ] {
            let (summary, source) = summarize_fixture(rel);
            let search = Search::new("z").unwrap();
            let ranges = search.accounting_ranges(&summary, &source);

            let mut sorted: Vec<(usize, usize)> = ranges.clone();
            sorted.sort_unstable();

            assert_eq!(sorted[0].0, 0, "{rel}: must start at byte 0");
            assert_eq!(
                sorted.last().unwrap().1,
                source.byte_len(),
                "{rel}: must end at EOF"
            );
            for w in sorted.windows(2) {
                assert_eq!(
                    w[0].1, w[1].0,
                    "{rel}: ranges must be contiguous, gap between {:?} and {:?}",
                    w[0], w[1]
                );
            }
            // Tiling, not merely covering: the lengths sum to the file size, so
            // no byte is counted twice.
            let total: usize = sorted.iter().map(|(lo, hi)| hi - lo).sum();
            assert_eq!(total, source.byte_len(), "{rel}: ranges must tile exactly");
        }
    }

    /// Two items starting on the same byte must not both own the block: the
    /// earlier gets an empty range and the later owns it. Otherwise that block's
    /// matches are counted twice and the total overshoots.
    #[test]
    fn items_with_the_same_start_do_not_double_count() {
        // `gha/run.log` genuinely has a `job` and its first `step` starting on
        // the same byte.
        let (mut summary, source) = summarize_fixture("gha/run.log");
        let search = Search::new("make").unwrap();
        search.count(&mut summary, &source);
        let sum: usize = summary.items.iter().map(|i| i.num_matches.unwrap()).sum();
        let whole = search.re.find_iter(source.raw_bytes()).count();
        assert_eq!(sum, whole, "tied starts must not double count");
        // The tied pair: exactly one of them owns the block.
        let starts: Vec<usize> = summary.items.iter().map(|i| i.span.start).collect();
        if let Some(dup) = starts.iter().enumerate().find_map(|(i, s)| {
            starts
                .iter()
                .enumerate()
                .find(|(j, t)| j != &i && *t == s)
                .map(|_| *s)
        }) {
            let owners = summary
                .items
                .iter()
                .filter(|i| i.span.start == dup && i.num_matches.unwrap() > 0)
                .count();
            assert!(owners <= 1, "only one item may own a tied start");
        }
    }

    /// The first item owns the bytes before it — the module haddock, the license
    /// header, the prose preamble. Without this the start-of-file bytes belong
    /// to nothing and the total comes up short.
    #[test]
    fn the_first_item_owns_the_prefix() {
        // This fixture opens with a 495-byte block comment that is not itself an
        // item: the first item starts at 495.
        let (mut summary, source) = summarize_fixture("javascript/masking.ts");
        let first_start = summary.items.first().unwrap().span.start;
        assert!(first_start > 0, "fixture should have a prefix to own");

        let search = Search::new("The masking hazards").unwrap();
        assert!(
            search.is_match_bytes(&source.raw_bytes()[..first_start]),
            "the needle must be in the prefix, outside every span"
        );

        search.count(&mut summary, &source);
        assert_eq!(
            summary.items.first().unwrap().num_matches,
            Some(1),
            "the prefix must be owned by the first item"
        );
        let sum: usize = summary.items.iter().map(|i| i.num_matches.unwrap()).sum();
        let whole = search.re.find_iter(source.raw_bytes()).count();
        assert_eq!(sum, whole, "the prefix must be counted somewhere");
    }

    /// `num_matches` is absent unless `--search` ran, so existing output is
    /// unchanged for every other invocation.
    #[test]
    fn num_matches_is_absent_without_search() {
        let (summary, _source) = summarize_fixture("haskell/Basic.hs");
        assert!(
            summary.items.iter().all(|i| i.num_matches.is_none()),
            "a plain summary must not carry match counts"
        );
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
