//! Markdown summarizer.
//!
//! Reports the document outline: H1s if the document has them, otherwise the
//! highest heading level present, otherwise every heading. `--all-headings`
//! relaxes that to the full outline.
//!
//! Setext headings (`Title` underlined with `===` / `---`) and ATX headings
//! (`## Title`) are both supported. Headings inside fenced code blocks are
//! ignored, which is the one thing naive markdown line scanners get wrong on
//! real READMEs.

use crate::item::{Item, ItemKind};
use crate::scan::{collapse, truncate};
use crate::source::{Source, Span};
use crate::summarize::{Summarize, SummaryOptions};
use crate::Summary;

pub struct Markdown;

/// A heading found in the document.
#[derive(Debug, Clone)]
struct Heading {
    level: u8,
    text: String,
    span: Span,
    line: usize,
    /// Line of the heading under the text for setext headings.
    end_line: usize,
}

impl Summarize for Markdown {
    fn name(&self) -> &'static str {
        "markdown"
    }

    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary {
        let mut headings = scan_headings(source);
        let levels: Vec<u8> = headings.iter().map(|h| h.level).collect();
        let min_level = levels.iter().copied().min();
        let h1_count = levels.iter().filter(|&&l| l == 1).count();

        // Default: top-level outline. Explicit kinds or all-headings opt out.
        let selecting_by_level = opts.kinds.is_empty() || !opts.kinds.contains(&ItemKind::Heading);
        if selecting_by_level {
            if let Some(min) = min_level {
                headings.retain(|h| h.level == min);
            }
        }

        let items: Vec<Item> = headings
            .into_iter()
            .filter(|_| opts.wants_kind(ItemKind::Heading))
            .map(|h| {
                let mut item = Item::new(ItemKind::Heading, truncate(&h.text, 120), h.span)
                    .with_depth(h.level as u16)
                    .with_extra("level", h.level.to_string());
                if h.end_line > h.line {
                    item = item.with_extra("setext", "true");
                }
                item.anchor(source);
                item
            })
            .collect();

        let mut summary = Summary::new(source, self.name(), items)
            .with_metadata("headings_total", scan_headings(source).len().to_string())
            .with_metadata("h1_count", h1_count.to_string());
        if let Some(min) = min_level {
            summary = summary.with_metadata("min_level", min.to_string());
            summary = summary.with_metadata(
                "selection",
                if h1_count > 0 { "h1" } else { "highest-level" },
            );
        }
        summary
    }
}

/// Mask fenced and indented code blocks so their `#` lines are not headings.
fn mask_code_blocks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut fence: Option<String> = None;

    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let marker: Option<String> = if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let ch = &trimmed[..3];
            let run = trimmed
                .chars()
                .take_while(|c| *c == ch.chars().next().unwrap())
                .count();
            Some(
                std::iter::repeat(ch.chars().next().unwrap())
                    .take(run)
                    .collect(),
            )
        } else {
            None
        };

        match (&fence, marker) {
            (None, Some(m)) => {
                fence = Some(m);
                out.push_str(&blank_line(line));
            }
            (Some(_), Some(m)) => {
                // A closing fence must be the same character and at least as
                // long as the opening one.
                let open = fence.as_ref().unwrap();
                if m.len() >= open.len() && m.starts_with(open) {
                    fence = None;
                }
                out.push_str(&blank_line(line));
            }
            (Some(_), None) => out.push_str(&blank_line(line)),
            (None, None) => out.push_str(line),
        }
    }
    out
}

fn blank_line(line: &str) -> String {
    line.chars()
        .map(|c| if c == '\n' { '\n' } else { ' ' })
        .collect()
}

fn scan_headings(source: &Source) -> Vec<Heading> {
    let masked = mask_code_blocks(source.text());
    let lines: Vec<&str> = masked.split_inclusive('\n').collect();
    let raw: Vec<&str> = source.text().split_inclusive('\n').collect();
    let mut out = Vec::new();
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i].trim_end_matches(['\n', '\r']);
        let trimmed = line.trim_start();

        // ATX: up to three leading spaces, 1-6 '#', then space or EOL.
        if trimmed.starts_with('#') {
            let level = trimmed.chars().take_while(|c| *c == '#').count();
            if level <= 6 && line.len() - trimmed.len() <= 3 {
                let after = &trimmed[level..];
                if after.is_empty() || after.starts_with(' ') || after.starts_with('\t') {
                    let text = clean_atx(after);
                    let start = source.line_start(i + 1);
                    let end = source.line_end(i + 1);
                    out.push(Heading {
                        level: level as u8,
                        text,
                        span: Span::new(start, end),
                        line: i + 1,
                        end_line: i + 1,
                    });
                    i += 1;
                    continue;
                }
            }
        }

        // Setext: a non-blank text line followed by `===` or `---`.
        if i + 1 < lines.len() && !trimmed.is_empty() && !is_block_start(trimmed) {
            let next = lines[i + 1].trim_end_matches(['\n', '\r']).trim();
            let level = if !next.is_empty() && next.chars().all(|c| c == '=') {
                Some(1)
            } else if !next.is_empty()
                && next.chars().all(|c| c == '-')
                && next.len() >= 2
                && !trimmed.starts_with('-')
            {
                Some(2)
            } else {
                None
            };
            if let Some(level) = level {
                // The underline must be the paragraph's immediate next line and
                // the text must look like prose, not a table or list row.
                let text = raw
                    .get(i)
                    .map(|s| s.trim_end_matches(['\n', '\r']).trim())
                    .unwrap_or("");
                if !text.is_empty() && !text.contains('|') {
                    out.push(Heading {
                        level,
                        text: collapse(text),
                        span: source.span_of_lines(i + 1, i + 2),
                        line: i + 1,
                        end_line: i + 2,
                    });
                    i += 2;
                    continue;
                }
            }
        }

        i += 1;
    }

    out
}

/// Strip closing hashes and surrounding whitespace from ATX heading text.
fn clean_atx(after: &str) -> String {
    let t = after.trim();
    let stripped = t.trim_end_matches('#').trim_end();
    collapse(stripped)
}

fn is_block_start(trimmed: &str) -> bool {
    trimmed.starts_with('#')
        || trimmed.starts_with('>')
        || trimmed.starts_with('-')
        || trimmed.starts_with('*')
        || trimmed.starts_with('+')
        || trimmed.starts_with('|')
        || trimmed.starts_with("```")
        || trimmed.starts_with("~~~")
        || trimmed
            .chars()
            .next()
            .map(|c| c.is_ascii_digit())
            .unwrap_or(false)
            && trimmed.contains('.')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headings(src: &str) -> Vec<(u8, String, usize)> {
        let source = Source::from_text(src);
        let s = Markdown.summarize(&source, &SummaryOptions::default());
        s.items
            .into_iter()
            .map(|i| {
                let level: u8 = i.extras.get("level").unwrap().parse().unwrap();
                (level, i.label, i.first_line)
            })
            .collect()
    }

    #[test]
    fn h1_only_when_h1_present() {
        let src = "# One\n\ntext\n\n## Sub\n\nmore\n\n# Two\n";
        assert_eq!(
            headings(src),
            vec![(1, "One".to_owned(), 1), (1, "Two".to_owned(), 9)]
        );
    }

    #[test]
    fn falls_back_to_highest_level() {
        let src = "## Two\n\ntext\n\n### Three\n\n## Two B\n";
        assert_eq!(
            headings(src),
            vec![(2, "Two".to_owned(), 1), (2, "Two B".to_owned(), 7)]
        );
    }

    #[test]
    fn setext_headings() {
        let src = "Title\n=====\n\nbody\n\nSub\n---\n";
        assert_eq!(headings(src), vec![(1, "Title".to_owned(), 1)]);
    }

    #[test]
    fn closing_hashes_stripped() {
        let src = "# Title #\n";
        assert_eq!(headings(src), vec![(1, "Title".to_owned(), 1)]);
    }

    #[test]
    fn fenced_code_headings_ignored() {
        let src = "# Real\n\n```sh\n# not a heading\n```\n";
        assert_eq!(headings(src), vec![(1, "Real".to_owned(), 1)]);
    }

    #[test]
    fn tilde_fence_ignored() {
        let src = "~~~\n# nope\n~~~\n# yes\n";
        assert_eq!(headings(src), vec![(1, "yes".to_owned(), 4)]);
    }

    #[test]
    fn hash_without_space_is_not_a_heading() {
        let src = "#hashtag\n# Real\n";
        assert_eq!(headings(src), vec![(1, "Real".to_owned(), 2)]);
    }

    #[test]
    fn hr_is_not_setext() {
        let src = "text\n\n---\n\n# Real\n";
        // `---` after a blank line is a thematic break, and `text` is only
        // setext when the underline is its immediate next line.
        assert_eq!(headings(src), vec![(1, "Real".to_owned(), 5)]);
    }

    #[test]
    fn all_headings_when_kinds_requested() {
        let src = "# One\n\n## Two\n\n### Three\n";
        let source = Source::from_text(src);
        let opts = SummaryOptions {
            kinds: vec![ItemKind::Heading],
            ..Default::default()
        };
        let s = Markdown.summarize(&source, &opts);
        assert_eq!(s.items.len(), 3);
    }

    #[test]
    fn span_covers_heading_text() {
        let src = "# Hello World\n\nbody\n";
        let source = Source::from_text(src);
        let s = Markdown.summarize(&source, &SummaryOptions::default());
        // `anchor` extends the span over the newline and the blank line that
        // follow the heading, so consecutive items leave no whitespace-only gap
        // between them. The heading itself is still the whole content.
        assert_eq!(
            source.slice(s.items[0].span).trim_end(),
            "# Hello World",
            "the span must still cover exactly the heading text"
        );
        assert_eq!(source.slice(s.items[0].span), "# Hello World\n\n");
    }
}
