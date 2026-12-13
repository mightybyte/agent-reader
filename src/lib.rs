//! Library entry point.
//!
//! ```
//! use agent_reader::{Source, SummaryOptions, summarize::all};
//!
//! let source = Source::from_text("module M where\nfoo :: Int\nfoo = 1\n");
//! let hs = &all()[0];
//! let summary = hs.summarize(&source, &SummaryOptions::default());
//! assert!(summary.items.iter().any(|i| i.label == "foo"));
//! ```

pub mod item;
pub mod lang;
pub mod output;
pub mod passthrough;
pub mod scan;
pub mod search;
pub mod select;
pub mod source;
pub mod summarize;
pub mod walk;

pub use item::{Item, ItemKind, Severity};
pub use search::Search;
pub use source::{Source, Span};
pub use summarize::{Summarize, SummaryOptions};

/// The result of summarizing a file: a list of addressable items plus
/// file-level metadata.
#[derive(Clone, Debug)]
pub struct Summary {
    pub path: String,
    pub format: String,
    pub total_lines: usize,
    pub total_bytes: usize,
    pub items: Vec<Item>,
    pub metadata: std::collections::BTreeMap<String, String>,
    pub truncated: bool,
    pub total_items: usize,
}

impl Summary {
    pub fn new(source: &Source, format: &str, items: Vec<Item>) -> Summary {
        Summary {
            path: source.display_name(),
            format: format.to_owned(),
            total_lines: source.line_count(),
            total_bytes: source.byte_len(),
            total_items: items.len(),
            items,
            metadata: Default::default(),
            truncated: false,
        }
    }

    pub fn with_metadata(mut self, key: &str, value: impl Into<String>) -> Summary {
        let v = value.into();
        if !v.is_empty() {
            self.metadata.insert(key.to_owned(), v);
        }
        self
    }

    /// Distinct bytes covered by item spans.
    pub fn covered_bytes(&self) -> usize {
        let mut spans: Vec<Span> = self
            .items
            .iter()
            .flat_map(|i| i.all_spans())
            .filter(|s| !s.is_empty())
            .collect();
        if spans.is_empty() {
            return 0;
        }
        spans.sort();
        let (mut total, mut cur) = (0, spans[0]);
        for s in spans.into_iter().skip(1) {
            if s.start <= cur.end {
                cur.end = cur.end.max(s.end);
            } else {
                total += cur.len();
                cur = s;
            }
        }
        total + cur.len()
    }

    /// Item counts per kind, most frequent first.
    pub fn kind_counts(&self) -> Vec<(ItemKind, usize)> {
        let mut counts: std::collections::BTreeMap<ItemKind, usize> = Default::default();
        for item in &self.items {
            *counts.entry(item.kind).or_default() += 1;
        }
        let mut v: Vec<(ItemKind, usize)> = counts.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        v
    }
}
