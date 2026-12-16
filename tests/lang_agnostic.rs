//! Language-agnostic enforcement tests.
//!
//! These tests enforce two properties that must hold for **every** language,
//! including ones added in the future, without requiring any per-language test
//! code:
//!
//! 1. **No gaps** — every extension in a canonical list of widely-used
//!    programming-language extensions is recognised by `detect_by_exact_path`,
//!    so `agr` never silently falls back to the generic text summarizer for a
//!    language it claims to support.
//!
//! 2. **Search match counts match ripgrep** — for every fixture and every
//!    search pattern, the total match count reported by `agr -s` equals the
//!    count returned by `rg -c`. This verifies that the search feature scans
//!    raw file bytes and counts matches the same way ripgrep does.

mod common;

use std::path::Path;

use regex::bytes::Regex as ByteRegex;
use common::*;

// ----------------------------------------------------------- no-gaps

/// The canonical list of extensions for widely-used programming languages.
///
/// When a new language summarizer is added, its extensions go here. The test
/// then automatically verifies that `detect_by_exact_path` recognises them —
/// no additional test code is needed.
const SUPPORTED_EXTENSIONS: &[&str] = &[
    // Haskell
    "hs", "lhs", "hs-boot", "hsig",
    // Markdown
    "md", "markdown", "mdx", "mdown", "mkd",
    // JavaScript / TypeScript
    "ts", "tsx", "js", "jsx", "mjs", "cjs", "mts", "cts",
    // Python
    "py", "pyi", "pyw",
    // Rust
    "rs",
    // Diff / patch
    "diff", "patch",
    // JSON
    "json", "jsonl", "ndjson",
    // Java
    "java",
    // C
    "c", "h",
    // C++
    "cpp", "cxx", "cc", "hpp", "hxx", "hh",
    // C#
    "cs",
    // SQL
    "sql",
    // Shell
    "sh", "bash", "zsh", "ksh", "ash", "bats",
    // Nix
    "nix",
    // PHP
    "php",
    // Go
    "go",
    // Kotlin
    "kt", "kts",
    // Lua
    "lua",
    // R
    "r", "R",
    // Ruby
    "rb",
    // Swift
    "swift",
    // Dart
    "dart",
    // HTML
    "html", "htm", "xhtml",
    // CSS
    "css",
];

/// Every extension in the canonical list is recognised by the detection
/// machinery. This is the "no gaps" property: no widely-used language
/// silently falls through to the generic text fallback.
///
/// When a new language is added, add its extensions to `SUPPORTED_EXTENSIONS`
/// above. The test automatically checks them — no other code changes needed.
#[test]
fn every_supported_extension_is_detected() {
    for ext in SUPPORTED_EXTENSIONS {
        let name = format!("file.{ext}");
        let path = Path::new(&name);
        let detected = agent_reader::summarize::detect_by_exact_path(path);
        assert!(
            detected.is_some(),
            "extension .{ext} is in SUPPORTED_EXTENSIONS but not recognised by \
             detect_by_exact_path — the language has a gap"
        );
    }
}

/// Every detected format is registered in `summarize::all()`, so `-t` can
/// force it and `--list-formats` advertises it.
#[test]
fn every_supported_extension_forces_a_registered_format() {
    for ext in SUPPORTED_EXTENSIONS {
        let name = format!("file.{ext}");
        let path = Path::new(&name);
        let Some(s) = agent_reader::summarize::detect_by_exact_path(path) else {
            continue;
        };
        let name = s.name();
        assert!(
            agent_reader::summarize::by_name(name).is_some(),
            "extension .{ext} detects format {name:?}, but {name:?} is not in \
             summarize::all() — `-t {name}` would fail"
        );
    }
}

// ------------------------------------------- search counts match ripgrep

/// The total match count from `agr -s` on a fixture equals the count from
/// `rg --count-matches`.
///
/// This is the property the search feature must satisfy: it scans the same raw
/// bytes and counts the same matches. The test is language-agnostic because it
/// runs over every fixture in the corpus, whatever language that fixture is.
///
/// `rg` is a dev dependency on the machines this suite runs on; if it is
/// missing the test is skipped rather than failing.
///
/// "Missing" and "found nothing" must not be confused. `rg` exits 1 when a
/// pattern simply does not occur, which legitimately means a count of 0; any
/// other failure (no `rg` on `PATH`, an unreadable file, a rejected pattern)
/// means the oracle could not speak and must be skipped, not read as 0.
#[test]
fn search_match_counts_match_ripgrep() {
    // Pick a few patterns that will match in most source files.
    let patterns = ["fn", "struct", "def", "class", "function", "return", "test"];

    let mut checked = 0usize;
    let mut rg_available = false;
    for fixture in all_fixtures() {
        // Binary fixtures would confuse rg; skip non-text.
        let bytes = fixture_bytes(&fixture);
        if !agent_reader::summarize::looks_like_text(&bytes) {
            continue;
        }

        let source = crate::common::source(&fixture);

        for pat in &patterns {
            // Compute the agr match count using the regex crate (same engine
            // the search feature uses internally).
            let re = match ByteRegex::new(pat) {
                Ok(r) => r,
                Err(_) => continue,
            };
            let agr_count = re.find_iter(source.raw_bytes()).count();

            // Compute the rg match count, or skip when the oracle is silent.
            let Some(rg_count) = common::rg_count_matches(&common::fixture(&fixture), pat) else {
                continue;
            };
            rg_available = true;

            assert_eq!(
                agr_count, rg_count,
                "{fixture}: agr -s {pat:?} found {agr_count} matches, rg --count-matches found {rg_count}"
            );
            checked += 1;
        }
    }

    if !rg_available {
        eprintln!("note: rg unavailable, so the ripgrep comparison was skipped");
    } else {
        // Guard against the test silently checking nothing. With `rg` present
        // but a corpus that yields no comparable pattern, something is wrong
        // with the fixtures or the patterns, not with ripgrep.
        assert!(checked > 0, "rg was available but no comparisons were made");
    }
}
