//! Item selection.
//!
//! A summary is only half a tool. The other half is turning an item back into
//! the bytes it points at, so the loop closes: summarize cheaply, pick one
//! thing, read only that.
//!
//! Selectors are deliberately small and unambiguous:
//!
//! | Selector | Matches |
//! | --- | --- |
//! | `#3` | the item at index 3 (0-based) |
//! | `3` | same, when unambiguous |
//! | `foo` | items whose label is exactly `foo` |
//! | `label:foo` | same, explicit |
//! | `kind:error` | every item of that kind |
//! | `line:42` | items whose span contains line 42 |
//! | `@5` | the item whose span starts at byte 5 |
//!
//! Unprefixed text matches labels first (exact, then substring). Every
//! selector can be comma-separated to select several items at once.

use crate::item::{Item, ItemKind};
use crate::Summary;

/// A parsed selector.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selector {
    /// Item by position in the summary.
    Index(usize),
    /// Exact label.
    Label(String),
    /// Exact label, or any label containing it.
    Substring(String),
    /// Every item of a given kind.
    Kind(ItemKind),
    /// Items whose span covers this line (1-based).
    Line(usize),
    /// Items whose span starts at this byte offset.
    Byte(usize),
    /// Items whose label matches this regex.
    Regex(String),
    /// Items whose `extras` contain this key with this value (`job:3`).
    Extra(String, String),
}

/// Parse one selector.
pub fn parse(text: &str, kinds: impl Fn(&str) -> Option<ItemKind>) -> Result<Selector, String> {
    let t = text.trim();
    if t.is_empty() {
        return Err("empty selector".to_owned());
    }
    if let Some(rest) = t.strip_prefix('#') {
        return rest
            .parse()
            .map(Selector::Index)
            .map_err(|_| format!("expected a number after '#', got {rest:?}"));
    }
    if let Some(rest) = t.strip_prefix('@') {
        return rest
            .parse()
            .map(Selector::Byte)
            .map_err(|_| format!("expected a byte offset after '@', got {rest:?}"));
    }
    if let Some((prefix, rest)) = t.split_once(':') {
        let rest = rest.trim();
        match prefix {
            "label" => return Ok(Selector::Label(rest.to_owned())),
            "line" => {
                return rest
                    .parse()
                    .map(Selector::Line)
                    .map_err(|_| format!("expected a line number, got {rest:?}"));
            }
            "kind" => {
                return kinds(rest)
                    .map(Selector::Kind)
                    .ok_or_else(|| format!("unknown item kind {rest:?}"));
            }
            "re" | "regex" => return Ok(Selector::Regex(rest.to_owned())),
            // Any other `key:value` that is not a reserved prefix selects on an
            // extras field. This is what makes summarizer metadata usable:
            // `job:1` finds everything attributed to job 1, `step:make test`
            // finds what that step produced.
            other if !other.is_empty() => {
                return Ok(Selector::Extra(other.to_owned(), rest.to_owned()));
            }
            _ => {}
        }
    }
    // A bare number is an index; anything else is a label.
    if let Ok(n) = t.parse::<usize>() {
        return Ok(Selector::Index(n));
    }
    Ok(Selector::Substring(t.to_owned()))
}

/// Parse a comma-separated selector list.
pub fn parse_list(
    text: &str,
    kinds: impl Fn(&str) -> Option<ItemKind>,
) -> Result<Vec<Selector>, String> {
    text.split(',')
        .filter(|s| !s.trim().is_empty())
        .map(|s| parse(s, &kinds))
        .collect()
}

/// Does `item` match `sel`?
pub fn matches(sel: &Selector, item: &Item, index: usize) -> bool {
    match sel {
        Selector::Index(n) => index == *n,
        Selector::Label(l) => &item.label == l,
        Selector::Substring(s) => item.label == *s || item.label.contains(s.as_str()),
        Selector::Kind(k) => item.kind == *k,
        Selector::Line(n) => *n >= item.first_line && *n <= item.last_line,
        Selector::Byte(b) => item.span.start == *b,
        Selector::Regex(r) => match regex::Regex::new(r) {
            Ok(re) => re.is_match(&item.label),
            Err(_) => false,
        },
        Selector::Extra(k, v) => item.extras.get(k).map(|x| x == v).unwrap_or(false),
    }
}

/// Resolve a single selector, preferring an exact label match over a
/// substring one so `agr --extract main Foo.hs` does not pick
/// `mainLoop`.
pub fn resolve_one<'a>(sel: &Selector, summary: &'a Summary) -> Vec<(usize, &'a Item)> {
    let direct: Vec<(usize, &Item)> = summary
        .items
        .iter()
        .enumerate()
        .filter(|(i, item)| matches(sel, item, *i))
        .collect();

    if let Selector::Substring(s) = sel {
        let exact: Vec<(usize, &Item)> = direct
            .iter()
            .copied()
            .filter(|(_, item)| &item.label == s)
            .collect();
        if !exact.is_empty() {
            return exact;
        }
    }
    direct
}

/// Resolve every selector, deduplicated and in summary order.
pub fn resolve<'a>(sels: &[Selector], summary: &'a Summary) -> Vec<(usize, &'a Item)> {
    let mut hits: Vec<(usize, &Item)> = Vec::new();
    for sel in sels {
        for (idx, item) in resolve_one(sel, summary) {
            if !hits.iter().any(|(i, _)| *i == idx) {
                hits.push((idx, item));
            }
        }
    }
    hits.sort_by_key(|(i, _)| *i);
    hits
}

/// Render selected items as the file text they cover, with a `==>` header per
/// item when more than one is selected.
pub fn extract_text(_summary: &Summary, source: &crate::Source, hits: &[(usize, &Item)]) -> String {
    let mut out = String::new();
    let multiple = hits.len() > 1;
    for (_, item) in hits {
        if multiple {
            out.push_str(&format!(
                "==> {} [{}-{}] {} <==\n",
                item.kind.as_str(),
                item.first_line,
                item.last_line,
                item.label
            ));
        }
        out.push_str(source.slice(item.span));
        if !out.ends_with('\n') {
            out.push('\n');
        }
        if multiple {
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::haskell::Haskell;
    use crate::summarize::{Summarize, SummaryOptions};

    fn summary() -> (Summary, crate::Source) {
        let src = "module M where\n\nmain :: IO ()\nmain = pure ()\n\nhelper :: Int\nhelper = 1\n";
        let source = crate::Source::from_text(src);
        let s = Haskell.summarize(&source, &SummaryOptions::default());
        (s, source)
    }

    fn kind_lookup(name: &str) -> Option<ItemKind> {
        [ItemKind::Function, ItemKind::Module, ItemKind::Error]
            .into_iter()
            .find(|k| k.as_str() == name)
    }

    #[test]
    fn selector_forms_parse() {
        assert_eq!(parse("#3", kind_lookup).unwrap(), Selector::Index(3));
        assert_eq!(parse("3", kind_lookup).unwrap(), Selector::Index(3));
        assert_eq!(parse("@40", kind_lookup).unwrap(), Selector::Byte(40));
        assert_eq!(
            parse("label:foo", kind_lookup).unwrap(),
            Selector::Label("foo".into())
        );
        assert_eq!(parse("line:12", kind_lookup).unwrap(), Selector::Line(12));
        assert_eq!(
            parse("kind:error", kind_lookup).unwrap(),
            Selector::Kind(ItemKind::Error)
        );
        assert_eq!(
            parse("foo", kind_lookup).unwrap(),
            Selector::Substring("foo".into())
        );
        assert!(parse("kind:nope", kind_lookup).is_err());
        assert!(parse("#x", kind_lookup).is_err());
    }

    #[test]
    fn exact_label_wins_over_substring() {
        let (s, _) = summary();
        let sel = parse("main", kind_lookup).unwrap();
        let hits = resolve_one(&sel, &s);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].1.label, "main");
    }

    #[test]
    fn select_by_line_and_extract_bytes() {
        let (s, source) = summary();
        let sel = parse("line:3", kind_lookup).unwrap();
        let hits = resolve_one(&sel, &s);
        assert_eq!(hits.len(), 1);
        let text = extract_text(&s, &source, &hits);
        assert!(text.contains("main :: IO ()"), "{text:?}");
        assert!(text.contains("main = pure ()"), "{text:?}");
    }

    #[test]
    fn select_by_byte_offset() {
        let (s, _) = summary();
        for (idx, item) in s.items.iter().enumerate() {
            let sel = Selector::Byte(item.span.start);
            let hits = resolve_one(&sel, &s);
            assert!(hits.iter().any(|(i, _)| *i == idx));
        }
    }

    #[test]
    fn list_selects_and_dedups_in_order() {
        let (s, _) = summary();
        let sels = parse_list("main,helper,main", kind_lookup).unwrap();
        assert_eq!(sels.len(), 3);
        let hits = resolve(&sels, &s);
        let labels: Vec<&str> = hits.iter().map(|(_, i)| i.label.as_str()).collect();
        assert_eq!(labels, vec!["main", "helper"]);
    }

    #[test]
    fn kind_selector_takes_all() {
        let (s, _) = summary();
        let sel = Selector::Kind(ItemKind::Function);
        let hits = resolve_one(&sel, &s);
        assert_eq!(hits.len(), 2);
    }

    #[test]
    fn extra_selector_matches_metadata() {
        // `key:value` on an item's extras is what makes summarizer attribution
        // usable from the CLI: `job:1`, `record:annotation`, `step:make test`.
        let (s, _) = summary();
        let sel = parse("bytes:99", kind_lookup).unwrap();
        assert_eq!(sel, Selector::Extra("bytes".into(), "99".into()));
        // Non-matching key selects nothing rather than erroring.
        let sel = parse("nosuchkey:value", kind_lookup).unwrap();
        assert!(resolve_one(&sel, &s).is_empty());
    }

    #[test]
    fn unknown_prefix_is_not_an_error() {
        // Reserved prefixes take precedence; anything else is an extras key.
        assert_eq!(
            parse("job:3", kind_lookup).unwrap(),
            Selector::Extra("job".into(), "3".into())
        );
        assert!(matches!(
            parse("kind:error", kind_lookup).unwrap(),
            Selector::Kind(_)
        ));
        assert_eq!(
            parse("re:x", kind_lookup).unwrap(),
            Selector::Regex("x".into())
        );
    }

    #[test]
    fn regex_selector() {
        let (s, _) = summary();
        let sel = Selector::Regex("^hel".into());
        let hits = resolve_one(&sel, &s);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].1.label, "helper");
    }

    #[test]
    fn extract_roundtrips_exact_bytes() {
        let (s, source) = summary();
        let item = s.items.iter().find(|i| i.label == "helper").unwrap();
        let text = extract_text(&s, &source, &[(0, item)]);
        assert_eq!(text, "helper :: Int\nhelper = 1\n");
    }
}
