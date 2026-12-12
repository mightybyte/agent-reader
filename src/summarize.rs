//! Format detection and dispatch.

use std::path::Path;

use crate::item::ItemKind;
use crate::lang::{ci, gha, haskell, markdown};
use crate::source::Source;
use crate::Summary;

/// Options that steer every summarizer.
#[derive(Clone, Debug)]
pub struct SummaryOptions {
    /// Drop items whose kind is not wanted. Empty means "everything".
    pub kinds: Vec<ItemKind>,
    /// Keep at most this many items. `None` means unlimited.
    pub max_items: Option<usize>,
    /// Include low-signal items (imports in Haskell, info lines in logs).
    pub include_noise: bool,
    /// Hard cap on context lines attached to a summary item.
    pub context_lines: usize,
    /// Minimum severity for items that carry one. `None` keeps everything.
    pub min_severity: Option<crate::item::Severity>,
    /// Report only failures and the structure leading to them. For a CI log
    /// this drops passing steps, job headers and runner boilerplate, leaving
    /// the job → step → diagnostic path.
    pub failures_only: bool,
}

impl Default for SummaryOptions {
    fn default() -> SummaryOptions {
        SummaryOptions {
            kinds: Vec::new(),
            max_items: None,
            include_noise: true,
            context_lines: 2,
            min_severity: None,
            failures_only: false,
        }
    }
}

impl SummaryOptions {
    pub fn wants_kind(&self, kind: ItemKind) -> bool {
        if self.kinds.is_empty() {
            return true;
        }
        if self.kinds.contains(&kind) {
            return true;
        }
        // Asking for `function` implies its signature is relevant.
        kind == ItemKind::Signature && self.kinds.contains(&ItemKind::Function)
    }

    /// True when an item passes the severity filter. Items with no severity
    /// (structure, headings, declarations) always pass: they are not
    /// diagnostics competing for attention.
    pub fn wants_severity(&self, item: &crate::Item) -> bool {
        match (self.min_severity, item.severity) {
            (Some(min), Some(sev)) => sev >= min,
            _ => true,
        }
    }

    /// Apply the item filters: severity and `--failures-only`.
    ///
    /// Kept separate from [`SummaryOptions::apply_limit`] because selection by
    /// selector must see every *filtered* item but must not be truncated by
    /// `--max-items`. Selecting an item the cap hid is a bug: `-x foo -n 2`
    /// would report "no item matches" for an item that plainly exists.
    pub fn apply_filters(&self, summary: &mut Summary) {
        summary.items.retain(|i| self.wants_severity(i));
        // `--failures-only` must mean the same thing for every summarizer; a
        // flag that is silently ignored by some formats is worse than no flag.
        if self.failures_only {
            summary.items.retain(|i| {
                matches!(
                    i.kind,
                    // `Step` is kept: it is the "which step broke" half of the
                    // job -> step -> diagnostic path the flag promises to
                    // preserve. Without it the path is broken precisely where
                    // it is most useful, and the `gha-job` shape loses the
                    // answer while the `gha` shape keeps it.
                    ItemKind::Error
                        | ItemKind::Warning
                        | ItemKind::Failure
                        | ItemKind::Step
                ) || i.extras.contains_key("step")
            });
        }
        summary.total_items = summary.items.len();
        summary.truncated = false;
    }

    /// Apply the filters and the `max_items` cap.
    ///
    /// `total_items` is recomputed after filtering so a truncated report says
    /// "8 of 106" rather than "8 of 3817": the count a reader cares about is
    /// the one that survived their own filter.
    pub fn apply_limit(&self, summary: &mut Summary) {
        self.apply_filters(summary);
        if let Some(max) = self.max_items {
            if summary.items.len() > max {
                summary.items.truncate(max);
                summary.truncated = true;
            }
        }
    }
}

/// A file-type summarizer.
pub trait Summarize {
    /// Stable identifier, also used as the summary's `format`.
    fn name(&self) -> &'static str;

    /// Produce items for `source`. Implementations must not panic on malformed
    /// input; a partial summary beats an error.
    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary;
}

/// The formats this build knows about.
pub fn all() -> Vec<Box<dyn Summarize>> {
    vec![
        Box::new(haskell::Haskell),
        Box::new(gha::GithubActions),
        Box::new(ci::CiLog),
        Box::new(markdown::Markdown),
    ]
}

/// Look up a summarizer by name.
pub fn by_name(name: &str) -> Option<Box<dyn Summarize>> {
    all().into_iter().find(|s| s.name() == name)
}

/// Recognise a format from a path's extension, falling back to content
/// sniffing. Returns `None` when the file does not look like anything we know.
pub fn detect(source: &Source) -> Option<Box<dyn Summarize>> {
    // Unambiguous extensions win outright.
    if let Some(path) = source.path() {
        if let Some(fmt) = detect_by_exact_path(path) {
            return Some(fmt);
        }
    }
    // Everything else — including `.log`/`.txt`, where the extension says
    // "some kind of log" but not which — is decided by content.
    detect_by_content(source).or_else(|| source.path().and_then(detect_by_path))
}

/// Extensions that identify a format without inspecting the content.
fn detect_by_exact_path(path: &Path) -> Option<Box<dyn Summarize>> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())?
        .to_ascii_lowercase();
    match ext.as_str() {
        "hs" | "lhs" | "hs-boot" | "hsig" => Some(Box::new(haskell::Haskell)),
        "md" | "markdown" | "mdx" | "mdown" | "mkd" => Some(Box::new(markdown::Markdown)),
        "gha" => Some(Box::new(gha::GithubActions)),
        _ => None,
    }
}

pub fn detect_by_path(path: &Path) -> Option<Box<dyn Summarize>> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())?
        .to_ascii_lowercase();
    match ext.as_str() {
        "hs" | "lhs" | "hs-boot" | "hsig" => Some(Box::new(haskell::Haskell)),
        "md" | "markdown" | "mdx" | "mdown" | "mkd" => Some(Box::new(markdown::Markdown)),
        // `.log`/`.txt` need a content check before we know *which* log
        // summarizer applies: a GitHub Actions run log and a single job's raw
        // step output are different documents, distinguished by content not
        // extension. Return the generic one here so path-based discovery still
        // finds these files; `detect` sniffs content first (see
        // `detect_by_content`), and `detect_by_path` is only the walk filter.
        "log" | "out" | "txt" => Some(Box::new(ci::CiLog)),
        "gha" => Some(Box::new(gha::GithubActions)),
        _ => None,
    }
}

/// Content sniffing for extension-less or misleadingly named files.
pub fn detect_by_content(source: &Source) -> Option<Box<dyn Summarize>> {
    let text = source.text();
    let head: &str = &text[..text.len().min(8192)];

    let first_word = head
        .lines()
        .find(|l| {
            let t = l.trim_start();
            !t.is_empty() && !t.starts_with("--") && !t.starts_with("{-")
        })
        .map(|l| l.split_whitespace().next().unwrap_or(""))
        .unwrap_or("");

    if matches!(
        first_word,
        "module" | "import" | "data" | "newtype" | "class" | "instance"
    ) && head.contains("where")
    {
        return Some(Box::new(haskell::Haskell));
    }

    // A GitHub Actions *run* log has a job list and per-job sections; check it
    // before the generic step-log path, because both contain `##[group]` and
    // the generic summarizer flattens away exactly the structure that makes a
    // run log readable.
    if gha::looks_like_gha(source) {
        return Some(Box::new(gha::GithubActions));
    }

    // Any other Actions-style log announces itself with `##[group]` /
    // `##[error]` markers or timestamped lines.
    if head.contains("##[group]") || head.contains("##[error]") {
        return Some(Box::new(ci::CiLog));
    }
    let timestamped = head
        .lines()
        .take(40)
        .filter(|l| {
            l.len() > 20
                && l.as_bytes().get(4) == Some(&b'-')
                && l.as_bytes().get(10) == Some(&b'T')
        })
        .count();
    if timestamped >= 3 {
        return Some(Box::new(ci::CiLog));
    }

    // Markdown: at least two ATX headings.
    let headings = head
        .lines()
        .filter(|l| l.trim_start().starts_with('#') && l.contains(' '))
        .count();
    if headings >= 2 {
        return Some(Box::new(markdown::Markdown));
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::haskell::Haskell;
    use crate::lang::gha::GithubActions;
    use crate::Source;

    fn hs(src: &str) -> (Summary, Source) {
        let source = Source::from_text(src);
        let summary = Haskell.summarize(&source, &SummaryOptions::default());
        (summary, source)
    }

    const FOUR: &str = "module M where\n\nalpha :: Int\nalpha = 1\n\nbeta :: Int\nbeta = 2\n\ngamma :: Int\ngamma = 3\n\ndelta :: Int\ndelta = 4\n";

    #[test]
    fn limit_truncates_for_display() {
        let (mut s, _) = hs(FOUR);
        // Five items: the module declaration plus four functions.
        assert_eq!(s.items.len(), 5);
        let opts = SummaryOptions {
            max_items: Some(2),
            ..Default::default()
        };
        opts.apply_limit(&mut s);
        assert_eq!(s.items.len(), 2);
        assert!(s.truncated);
        assert_eq!(s.total_items, 5);
    }

    #[test]
    fn filters_alone_do_not_truncate() {
        // Selection runs after `apply_filters` but before `apply_limit`, so the
        // filter stage must leave the item list whole.
        let (mut s, _) = hs(FOUR);
        let opts = SummaryOptions {
            max_items: Some(2),
            ..Default::default()
        };
        opts.apply_filters(&mut s);
        assert_eq!(s.items.len(), 5, "filters must not apply the cap");
        assert!(!s.truncated);
        assert_eq!(s.total_items, 5);
    }

    #[test]
    fn last_item_is_selectable_despite_the_cap() {
        // The bug: `-x delta -n 2` reported "no item matches" because the cap
        // ran before selection and hid `delta`.
        let (mut s, _) = hs(FOUR);
        let opts = SummaryOptions {
            max_items: Some(2),
            ..Default::default()
        };
        opts.apply_filters(&mut s);
        let sel = crate::select::Selector::Substring("delta".into());
        let hits = crate::select::resolve_one(&sel, &s);
        assert_eq!(hits.len(), 1, "delta must survive selection under a cap");
        assert_eq!(hits[0].1.label, "delta");
    }

    #[test]
    fn severity_filter_still_applies_before_selection() {
        // Filtering is different from truncation: an item filtered out by
        // severity genuinely should not be selectable.
        let (mut s, _) = hs(FOUR);
        let opts = SummaryOptions {
            min_severity: Some(crate::item::Severity::Error),
            ..Default::default()
        };
        opts.apply_filters(&mut s);
        // Haskell functions carry no severity, so all survive.
        assert_eq!(s.items.len(), 5);
    }

    #[test]
    fn failures_only_still_applies_before_selection() {
        let src = "\
================================================================================
GitHub Actions CI log
================================================================================
Repository : a/b
Workflow   : CI
Run number : 1
Conclusion : failure
================================================================================

JOBS
  [1] Build  FAILURE  job 1

================================================================================
JOB LOG: 1_Build _ Build.txt
================================================================================
2026-01-01T00:00:00.0000000Z ##[group]Run make
2026-01-01T00:00:01.0000000Z DRIFT: a is not a copy of b
2026-01-01T00:00:02.0000000Z ##[endgroup]
2026-01-01T00:00:03.0000000Z ##[error]Process completed with exit code 1.
";
        let source = Source::from_text(src);
        let mut s = GithubActions.summarize(&source, &SummaryOptions::default());
        let opts = SummaryOptions {
            failures_only: true,
            max_items: Some(1),
            ..Default::default()
        };
        opts.apply_filters(&mut s);
        // Filtering kept the failure; the cap has not run yet.
        assert!(
            s.items.iter().any(|i| i.label.contains("drift")),
            "{:?}",
            s.items.iter().map(|i| &i.label).collect::<Vec<_>>()
        );
        assert!(!s.truncated);
    }
}
