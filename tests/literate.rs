//! Literate Haskell and the other advertised-but-edge extensions.
//!
//! `.lhs` is listed in the `docs/formats.md` table as `haskell`. That is only
//! honest if the prose/code distinction is respected, so this file pins what
//! currently happens and separates the working parts from the defect.

mod common;

use common::*;

/// A `.lhs` file is *detected* as Haskell — the extension is registered — but the
/// summary is not usable.
///
/// # Known defect
///
/// **Literate Haskell is unscrambled by nobody.** The summarizer scans the raw
/// text, so in a bird-track file (`> code`) every declaration line begins with
/// `>` at column 1 and is classified as neither a keyword nor a binding, while
/// the *prose* between code blocks is scanned as if it were source. The result is
/// that `Literate.lhs` reports one item labelled `This` — the first word of the
/// sentence "This prose mentions ..." — and finds no module, import or function.
///
/// Advertising `.lhs` without unlit support is worse than not advertising it: a
/// caller gets a confident summary that names the wrong things. Either unlit
/// (`> ` stripping, and blanking of prose paragraphs) belongs in the Haskell
/// summarizer, or `.lhs` should be dropped from `detect_by_exact_path`.
#[ignore = "defect: .lhs literate Haskell is scanned as raw text"]
#[test]
fn literate_haskell_reports_its_declarations() {
    let (summary, _) = summarize_default("haskell/Literate.lhs");
    assert_eq!(summary.format, "haskell");
    assert_eq!(
        labels_of(&summary, "module"),
        vec!["Demo.Literate"],
        "the bird-track module header is a module declaration"
    );
    assert_eq!(
        labels_of(&summary, "function"),
        vec!["square", "main"],
        "the bird-track bindings are functions; prose must not become a declaration"
    );
}

/// What `.lhs` currently produces, pinned so the defect is visible and so a fix
/// that changes the shape is noticed.
///
/// This test is deliberately *not* ignored: it records today's behaviour. When
/// literate Haskell is implemented, this test fails and should be deleted along
/// with the `#[ignore]` above.
#[test]
fn literate_haskell_currently_misreads_prose_as_code() {
    let (summary, source) = summarize_default("haskell/Literate.lhs");
    assert_eq!(
        outline(&summary),
        vec![("function".into(), "This".into(), 3, 3)],
        "today the only item is the first word of a prose paragraph"
    );
    // The span covers prose, which is exactly the wrong answer.
    let text = source.slice(summary.items[0].span);
    assert!(
        text.starts_with("This prose mentions"),
        "the item covers prose, not code: {text:?}"
    );
}

/// A bird-track-only file (every code line prefixed `> `) produces no items at
/// all, because no line starts at column 1 with a keyword or a binding.
#[test]
fn bird_track_only_file_produces_nothing() {
    let dir = std::env::temp_dir().join(format!("agr-lhs-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("Bird.lhs");
    std::fs::write(&file, "> module M where\n>\n> foo :: Int\n> foo = 1\n").unwrap();

    let source = agent_reader::Source::from_path(&file).unwrap();
    let summary = agent_reader::summarize::detect(&source)
        .expect("the .lhs extension is registered")
        .summarize(&source, &Default::default());

    assert!(
        summary.items.is_empty(),
        "a file of nothing but `>`-prefixed code has no column-1 declarations, \
         so today it summarizes to zero items; got {:?}",
        outline(&summary)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The supported extension list for Haskell is recognised by path, so detection
/// does not depend on content sniffing for ordinary source files.
#[test]
fn haskell_extensions_are_recognised() {
    use std::path::Path;
    for ext in ["hs", "lhs", "hs-boot", "hsig"] {
        let p = Path::new("x").with_extension(ext);
        assert!(
            agent_reader::summarize::detect_by_path(&p).is_some(),
            ".{ext} should be recognised by path"
        );
    }
}
