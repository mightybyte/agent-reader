//! Diff / patch summarizer.
//!
//! Four groups, in the order the issue states its acceptance criteria:
//!
//! 1. **One `file` item per `diff --git`, labelled with the path** — not the raw
//!    header line, because the label is the key `-x` and `-o labels` resolve
//!    through.
//! 2. **One `hunk` item per `@@`, labelled with the function context**, with
//!    added/removed line counts in `extras`.
//! 3. **Rename / mode-change / binary headers are their own items**, so a file
//!    with no hunks at all is still legible.
//! 4. **It beats the fallback**, which measures diffs at lines-per-unnamed-
//!    section rather than at files and hunks.
//!
//! The hazards the issue calls out — a `@@` context containing `@@`, `+++`/`---`
//! read as content, added lines containing `diff --git` or `@@`, `\ No newline`,
//! and hunk-less files — are each pinned below against a real fixture, not just a
//! string literal.

mod common;

use agent_reader::item::ItemKind;
use agent_reader::summarize::{by_name, SummaryOptions};
use common::*;

/// `(kind, label)` per item, in summary order.
fn shape(rel: &str) -> Vec<(String, String)> {
    let (summary, _) = summarize_default(rel);
    summary
        .items
        .iter()
        .map(|i| (i.kind.as_str().to_owned(), i.label.clone()))
        .collect()
}

/// The extras value for every item of `kind`, in summary order.
fn extras(rel: &str, kind: ItemKind, key: &str) -> Vec<String> {
    let (summary, _) = summarize_default(rel);
    summary
        .items
        .iter()
        .filter(|i| i.kind == kind)
        .filter_map(|i| i.extras.get(key).cloned())
        .collect()
}

/// **Acceptance 1 — one `file` item per `diff --git`, labelled with the path.**
///
/// Not the `diff --git a/… b/…` line: a reader who wants to open the file types
/// the path, and `-x src/parser.rs` has to resolve.
#[test]
fn one_file_item_per_header_labelled_with_the_path() {
    let (summary, _) = summarize_default("diff/review.diff");
    let files = labels_of(&summary, "file");
    assert_eq!(
        files,
        vec![
            "src/parser.rs",
            "src/lexer.rs",
            "src/new_name.rs",
            "docs/diagram.png",
            "scripts/build.sh",
            "tests/parser_test.rs",
            "tests/golden.rs",
            "README.md",
            "Cargo.toml",
        ]
    );
    for file in &files {
        assert!(
            !file.starts_with("diff --git"),
            "a label must be the path, not the header line: {file:?}"
        );
        assert!(
            !file.starts_with("a/") && !file.starts_with("b/"),
            "{file:?} kept git's a//b/ prefix"
        );
    }
    // Every file item carries its own hunk and line counts.
    assert_eq!(extras("diff/review.diff", ItemKind::File, "hunks"), vec![
        "2", "1", "1", "0", "0", "1", "1", "1", "1"
    ]);
}

/// **Acceptance 2 — one `hunk` item per `@@`, labelled with the function
/// context**, and the counts in `extras`.
///
/// The label is the context after the *closing* `@@` — `use crate::lexer::Token;`
/// — never the `@@` line itself, which is a byte range and tells a reader nothing
/// about what changed.
#[test]
fn one_hunk_item_per_hunk_header_labelled_with_the_context() {
    let (summary, _) = summarize_default("diff/review.diff");
    assert_eq!(
        labels_of(&summary, "hunk"),
        vec![
            "use crate::lexer::Token;",
            "impl Parser {",
            "+1,6",
            "pub fn renamed() {",
            "use crate::parser::Parser;",
            "+1,4",
            "Parsing is a single pass over the token stream.",
            "edition = \"2021\"",
        ],
        "a hunk is labelled with its function context, not its @@ line"
    );
    for hunk in &summary.items {
        if hunk.kind == ItemKind::Hunk {
            assert!(!hunk.label.starts_with("@@"), "{:?}", hunk.label);
        }
    }
    // Counts are per hunk, and they are of *content* lines — the `+++`/`---`
    // headers of a following file are not extra additions.
    assert_eq!(extras("diff/review.diff", ItemKind::Hunk, "added"), vec![
        "6", "1", "6", "1", "6", "4", "1", "1"
    ]);
    assert_eq!(extras("diff/review.diff", ItemKind::Hunk, "removed"), vec![
        "0", "1", "0", "1", "0", "0", "1", "1"
    ]);
}

/// The hunk counts sum to the file counts, which is the property a reader relies
/// on when they read `added=26` on the file and then scan the hunks.
///
/// Each file item's `added`/`removed` must equal the sum over its hunks. Since
/// every hunk of a file follows that file's item and precedes the next one, a
/// single forward walk with a per-file accumulator is enough — no nesting search
/// needed.
#[test]
fn per_file_counts_are_the_sum_of_their_hunks() {
    let (summary, _) = summarize_default("diff/review.diff");
    let mut files_checked = 0usize;
    for (index, file) in summary.items.iter().enumerate() {
        if file.kind != ItemKind::File {
            continue;
        }
        let (mut added, mut removed) = (0usize, 0usize);
        for item in summary.items.iter().skip(index + 1) {
            match item.kind {
                ItemKind::File => break,
                ItemKind::Hunk => {
                    added += extra_number(item, "added");
                    removed += extra_number(item, "removed");
                }
                _ => {}
            }
        }
        assert_eq!(
            (added, removed),
            (extra_number(file, "added"), extra_number(file, "removed")),
            "{}: hunk counts do not add up to the file's",
            file.label
        );
        files_checked += 1;
    }
    assert_eq!(files_checked, 9, "all nine files must balance");
    assert_eq!(
        summary.metadata.get("added").map(String::as_str),
        Some("26"),
        "metadata.added is the diff total"
    );
}

fn extra_number(item: &agent_reader::Item, key: &str) -> usize {
    item.extras
        .get(key)
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

/// **Acceptance 3 — rename, mode-change and binary headers are their own
/// items.**
///
/// A rename has no hunks, and neither does a binary or a mode-only change. If
/// those headers were not items, five of the nine files in this fixture would
/// appear as a path and nothing else — which is exactly the "unnamed section"
/// problem this summarizer exists to remove.
#[test]
fn header_only_files_are_still_legible() {
    assert_eq!(
        shape("diff/review.diff"),
        vec![
            ("file".into(), "src/parser.rs".into()),
            ("hunk".into(), "use crate::lexer::Token;".into()),
            ("hunk".into(), "impl Parser {".into()),
            ("file".into(), "src/lexer.rs".into()),
            ("mode".into(), "new file 100644".into()),
            ("hunk".into(), "+1,6".into()),
            ("file".into(), "src/new_name.rs".into()),
            ("rename".into(), "src/old_name.rs → src/new_name.rs".into()),
            ("hunk".into(), "pub fn renamed() {".into()),
            ("file".into(), "docs/diagram.png".into()),
            ("binary".into(), "docs/diagram.png".into()),
            ("file".into(), "scripts/build.sh".into()),
            ("mode".into(), "100644 → 100755".into()),
            ("file".into(), "tests/parser_test.rs".into()),
            ("hunk".into(), "use crate::parser::Parser;".into()),
            ("file".into(), "tests/golden.rs".into()),
            ("mode".into(), "new file 100644".into()),
            ("hunk".into(), "+1,4".into()),
            ("file".into(), "README.md".into()),
            ("hunk".into(), "Parsing is a single pass over the token stream.".into()),
            ("file".into(), "Cargo.toml".into()),
            ("hunk".into(), "edition = \"2021\"".into()),
        ]
    );
    // The three hunk-less files report zero hunks rather than nothing at all.
    let (summary, _) = summarize_default("diff/review.diff");
    for label in ["docs/diagram.png", "scripts/build.sh"] {
        let file = summary
            .items
            .iter()
            .find(|i| i.kind == ItemKind::File && i.label == label)
            .unwrap_or_else(|| panic!("{label} must be an item"));
        assert_eq!(file.extras.get("hunks").map(String::as_str), Some("0"));
    }
    assert_eq!(
        summary.metadata.get("binary").map(String::as_str),
        Some("1")
    );
    assert_eq!(
        summary.metadata.get("renames").map(String::as_str),
        Some("1")
    );
    assert_eq!(
        summary.metadata.get("mode_changes").map(String::as_str),
        Some("3")
    );
}

/// **Acceptance 4 — it beats the fallback.**
///
/// The fallback has one kind and no vocabulary for a file or a hunk, so its
/// report on a diff is a list of unnamed regions. The assertion is on *direction*
/// — several kinds versus one, paths instead of header fragments — not on
/// numbers, exactly as §4 of `docs/roadmap.md` asks.
#[test]
fn beats_the_fallback_on_kinds_and_labels() {
    for fixture in ["diff/review.diff", "diff/hostile.diff"] {
        let (custom, source) = summarize_default(fixture);
        let fallback = by_name("text")
            .expect("the fallback is registered")
            .summarize(&source, &SummaryOptions::default());

        let custom_kinds: std::collections::BTreeSet<_> =
            custom.items.iter().map(|i| i.kind.as_str()).collect();
        let fallback_kinds: std::collections::BTreeSet<_> =
            fallback.items.iter().map(|i| i.kind.as_str()).collect();
        assert!(
            custom_kinds.len() > 1,
            "{fixture}: expected several kinds, got {custom_kinds:?}"
        );
        assert_eq!(
            fallback_kinds,
            ["section"]
                .into_iter()
                .collect::<std::collections::BTreeSet<_>>(),
            "{fixture}: the fallback should have exactly one kind"
        );

        // Not one custom label is a raw header line or a `@@` line.
        for item in &custom.items {
            assert!(
                !item.label.starts_with("diff --git")
                    && !item.label.starts_with("@@")
                    && !item.label.starts_with("--- ")
                    && !item.label.starts_with("+++ "),
                "{fixture}: {} is labelled with a raw header line {:?}",
                item.kind.as_str(),
                item.label
            );
        }
    }
}

/// The fallback on the same bytes, pinned so the comparison above has a concrete
/// referent: it segments on blank lines, so it labels a region with whatever its
/// first line happens to be.
#[test]
fn the_fallback_labels_regions_with_their_first_line() {
    let (fallback, _) = summarize_as("text", "diff/review.diff", &SummaryOptions::default());
    let labels: Vec<&str> = fallback.items.iter().map(|i| i.label.as_str()).collect();
    assert!(
        labels.iter().any(|l| l.starts_with("diff --git") || l.starts_with("use crate")),
        "the fallback labels a region with its first line: {labels:?}"
    );
    assert!(
        !labels.contains(&"src/parser.rs"),
        "and it cannot name a file at all: {labels:?}"
    );
}

// ------------------------------------------------------------- the hazards

/// The hostile fixture's whole point: every line a naive parser reads as
/// structure is present as hunk *content*.
///
/// `+diff --git a/should-not-exist.rs b/should-not-exist.rs`, `+@@ -1,1 +1,1 @@`,
/// `++++ b/not-a-header-either` and `+--- a/also-not-a-header` are all additions
/// inside one hunk of `src/a.rs`. None of them may start a file, a hunk, or
/// change a label — the header's own counts say the body has six lines, and that
/// is the only authority.
#[test]
fn hunk_content_that_looks_like_a_header_starts_nothing() {
    let (summary, _) = summarize_default("diff/hostile.diff");
    let files = labels_of(&summary, "file");
    assert_eq!(
        files,
        vec!["src/a.rs", "src/b.rs", "src/c.rs", "src/d.rs", "bin/blob", "src/e.rs"],
        "an added line reading `diff --git …` must not invent a file"
    );
    assert!(
        !files.iter().any(|f| f.contains("should-not-exist")),
        "{files:?}"
    );
    // The header declares six new lines: one context line, four additions that
    // each look like structure, and a closing context line.
    let first_hunk = summary
        .items
        .iter()
        .find(|i| i.kind == ItemKind::Hunk)
        .unwrap();
    assert_eq!(first_hunk.extras.get("added").map(String::as_str), Some("4"));
    assert_eq!(first_hunk.extras.get("removed").map(String::as_str), Some("0"));
}

/// `@@` is a legal substring of a hunk's function context, and a `\ No newline`
/// marker is not content.
#[test]
fn a_marker_context_and_a_no_newline_marker_are_handled() {
    let (summary, _) = summarize_default("diff/hostile.diff");
    let hunks = labels_of(&summary, "hunk");
    assert!(
        hunks.contains(&"fn context_with_a_marker() {".to_owned()),
        "the context must be read past the *closing* @@: {hunks:?}"
    );
    // `src/c.rs` is one added line and one removed line; the marker after it is
    // neither, and does not inflate either count.
    let c = summary
        .items
        .iter()
        .find(|i| i.kind == ItemKind::Hunk && i.label == "fn c() {")
        .unwrap();
    assert_eq!(c.extras.get("added").map(String::as_str), Some("1"));
    assert_eq!(c.extras.get("removed").map(String::as_str), Some("1"));
    // That hunk's span does reach the marker, because the marker describes it.
    let source = source("diff/hostile.diff");
    assert!(source.slice(c.span).contains("\\ No newline at end of file"));
}

/// A `+++` line inside a body is not a file header, and neither is a `---` line
/// whose counterpart is itself an addition (`++++`).
#[test]
fn a_bare_plus_header_in_a_body_is_content() {
    let (summary, _) = summarize_default("diff/hostile.diff");
    assert_eq!(
        labels_of(&summary, "file")[0],
        "src/a.rs",
        "the `++++ b/…` addition must not become a file's new path"
    );
}

/// A hunk whose header omits the `,count` still parses, and a hunk with no
/// function context is labelled with its new-file range rather than by the
/// `@@` line.
#[test]
fn a_hunk_without_a_count_or_a_context_is_still_labelled() {
    let (summary, _) = summarize_default("diff/hostile.diff");
    let hunks = labels_of(&summary, "hunk");
    assert!(
        hunks.contains(&"+20".to_owned()),
        "a context-free hunk gets its new-file position: {hunks:?}"
    );
    // `@@ -20 +20 @@` is one line each side.
    let bare = summary
        .items
        .iter()
        .find(|i| i.kind == ItemKind::Hunk && i.label == "+20")
        .unwrap();
    assert_eq!(bare.extras.get("added").map(String::as_str), Some("1"));
    assert_eq!(bare.extras.get("removed").map(String::as_str), Some("1"));
}

/// A binary file has a `binary` item and no hunks, and a base85 payload line
/// beginning with `+` is not an addition.
#[test]
fn a_binary_payload_is_not_read_as_content() {
    let (summary, _) = summarize_default("diff/hostile.diff");
    let binary: Vec<_> = summary
        .items
        .iter()
        .filter(|i| i.kind == ItemKind::Binary)
        .collect();
    assert_eq!(binary.len(), 1);
    assert_eq!(binary[0].label, "bin/blob");
    // The blob's payload is two `Pc$@cU…` lines, neither of which is a `+`.
    let file = summary
        .items
        .iter()
        .find(|i| i.kind == ItemKind::File && i.label == "bin/blob")
        .unwrap();
    assert_eq!(file.extras.get("added").map(String::as_str), Some("0"));
    assert_eq!(file.extras.get("hunks").map(String::as_str), Some("0"));
    assert_eq!(file.extras.get("binary").map(String::as_str), Some("true"));
}

/// A deletion's `+++ /dev/null` is not a label; the surviving side names the
/// file. Same for an addition's `--- /dev/null`, and the mode line says which it
/// was.
#[test]
fn a_deleted_file_takes_its_label_from_the_side_that_existed() {
    let (summary, _) = summarize_default("diff/hostile.diff");
    assert_eq!(labels_of(&summary, "file")[5], "src/e.rs");
    assert_eq!(
        labels_of(&summary, "mode"),
        vec!["deleted file 100644"],
    );
    assert!(!labels_of(&summary, "file").contains(&"/dev/null".to_owned()));
}

// -------------------------------------------------- detection and selection

/// Detection is extension first, then content: a review file pasted into a `.txt`
/// or saved as an `.mbox` is still a diff, and `.diff`/`.patch` are claimed
/// outright.
#[test]
fn detection_claims_diffs_by_extension_and_by_content() {
    assert_eq!(summarize_default("diff/review.diff").0.format, "diff");

    let dir = std::env::temp_dir().join(format!("agr-diff-detect-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let body = "\
--- a/src/x.rs
+++ b/src/x.rs
@@ -1,1 +1,1 @@
-a
+b
";
    // No extension at all, and a `.txt` that is really a diff.
    for name in ["review", "review.txt", "review.mbox"] {
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        let source = agent_reader::Source::from_path(&path).unwrap();
        let summarizer = agent_reader::summarize::detect(&source)
            .unwrap_or_else(|| panic!("{name} must be detected"));
        assert_eq!(summarizer.name(), "diff", "{name}");
    }

    // Prose with a setext underline is not a diff; `---` alone is an email
    // separator, not a header.
    for (name, text) in [
        ("prose.md", "Title\n---\n\nBody text.\n"),
        ("mail.txt", "Subject: x\n\n---\n x | 2 +-\n"),
    ] {
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        let source = agent_reader::Source::from_path(&path).unwrap();
        let got = agent_reader::summarize::detect(&source).map(|s| s.name());
        assert_ne!(got, Some("diff"), "{name} must not be read as a diff");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// `-k file` is the "which files did this review touch" query, and `-k hunk` is
/// the "how much changed" query. Both are the main context-economy lever for a
/// diff, so both are checked against the CLI's own kind list.
#[test]
fn kind_filters_select_files_and_hunks_independently() {
    let opts = SummaryOptions {
        kinds: vec![ItemKind::File],
        ..Default::default()
    };
    let (files, _) = summarize("diff/review.diff", &opts);
    assert_eq!(files.items.len(), 9);
    assert!(files.items.iter().all(|i| i.kind == ItemKind::File));

    let opts = SummaryOptions {
        kinds: vec![ItemKind::Hunk],
        ..Default::default()
    };
    let (hunks, _) = summarize("diff/review.diff", &opts);
    assert_eq!(hunks.items.len(), 8);
    assert!(hunks.items.iter().all(|i| i.kind == ItemKind::Hunk));

    // `-k rename` and `-k binary` reach the hunk-less headers.
    let opts = SummaryOptions {
        kinds: vec![ItemKind::Rename],
        ..Default::default()
    };
    let (renames, _) = summarize("diff/review.diff", &opts);
    assert_eq!(
        renames.items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(),
        vec!["src/old_name.rs → src/new_name.rs"]
    );

    for kind in [ItemKind::File, ItemKind::Hunk, ItemKind::Rename, ItemKind::ModeChange, ItemKind::Binary] {
        assert!(
            listable_kinds().contains(&kind.as_str().to_owned()),
            "{} must be selectable with -k",
            kind.as_str()
        );
    }
}

/// A hunk's span is exactly the hunk, so `-x` on it returns bytes that a `patch`
/// tool would accept — and `-x` on a file returns that file's whole diff.
#[test]
fn extraction_returns_the_hunk_and_the_file_verbatim() {
    use agent_reader::select;

    let (summary, source) = summarize_default("diff/review.diff");
    let hunk = summary
        .items
        .iter()
        .find(|i| i.kind == ItemKind::Hunk && i.label == "impl Parser {")
        .unwrap();
    let text = select::extract_text(&summary, &source, &[(0, hunk)]);
    assert!(text.starts_with("@@ -40,7 +45,7 @@ impl Parser {"), "{text}");
    assert!(text.contains("-        self.skip_trivia();"), "{text}");
    assert!(text.contains("+        self.skip_trivia_and_shebang();"), "{text}");

    let file = summary
        .items
        .iter()
        .find(|i| i.kind == ItemKind::File && i.label == "src/parser.rs")
        .unwrap();
    let text = select::extract_text(&summary, &source, &[(0, file)]);
    assert!(text.starts_with("diff --git a/src/parser.rs b/src/parser.rs"), "{text}");
    // The file span contains both of its hunks.
    assert_eq!(text.matches("\n@@ -").count(), 2, "{text}");
}

/// A file item's span nests over its hunks, which is what makes `-x <path>`
/// return the whole file's diff rather than a header.
#[test]
fn file_spans_contain_their_hunks() {
    let (summary, _) = summarize_default("diff/review.diff");
    for file in summary.items.iter().filter(|i| i.kind == ItemKind::File) {
        let inside: Vec<_> = summary
            .items
            .iter()
            .filter(|i| i.span.start > file.span.start && i.span.end <= file.span.end)
            .collect();
        let declared: usize = file
            .extras
            .get("hunks")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let hunks = inside.iter().filter(|i| i.kind == ItemKind::Hunk).count();
        assert_eq!(
            hunks, declared,
            "{}: {hunks} hunks nest inside the file item but extras says {declared}",
            file.label
        );
    }
}

/// A review file's shape, stated as a count so a regression in the acceptance
/// criterion is a failing test rather than a surprise in a PR body.
///
/// The issue's target is "9 files, 41 hunks, 3 of them touching tests" on a
/// 1,558-line review. The real file used here (`review-729db8e..949aea4.diff`,
/// 1,495 lines) is 10 files and 40 hunks, 4 of them under `test/`. The fixture is
/// deliberately the same shape at 1/15th the size, and this asserts the two
/// properties that make it legible: every file is one line of output, and a
/// test-touching file is identifiable from its label alone.
#[test]
fn the_review_shape_is_files_and_hunks_with_tests_visible() {
    let (summary, _) = summarize_default("diff/review.diff");
    assert_eq!(
        summary
            .items
            .iter()
            .filter(|i| i.kind == ItemKind::File)
            .count(),
        9
    );
    let tests: Vec<&str> = summary
        .items
        .iter()
        .filter(|i| i.kind == ItemKind::File && i.label.starts_with("tests/"))
        .map(|i| i.label.as_str())
        .collect();
    assert_eq!(
        tests,
        vec!["tests/parser_test.rs", "tests/golden.rs"],
        "a test-touching file must be identifiable from its label alone"
    );
}
