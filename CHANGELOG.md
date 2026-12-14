# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- **`-b`, `--cat-below <BYTES>`**: print files smaller than `N` bytes verbatim
  instead of summarizing them. A summary costs a header, a kind count and a line
  per item, so on a small file it can be longer than the file it describes; below
  a size the caller chooses, `agr` now emits the file's own bytes and nothing
  else — exactly `cat`, including invalid UTF-8 and a missing trailing newline.
  The limit is exclusive, and each file is decided independently, so a directory
  walk passes through its small files and summarizes its large ones. Binary files
  never pass through (stdout is always a text document), and `-o json`/`labels`/
  `offsets` and `-x` take precedence over it.

### Fixed

- `pass-through-below` did not compile: the `-b` code path in `src/main.rs`
  called `.context(..)` on a `std::io::Result` without `anyhow::Context` in
  scope, so `cargo build --all-targets` failed with `E0599` and every CI job
  after the build stopped. The trait is now imported.

- A valid UTF-8 file long enough for the 8 KiB sniff budget to cut through a
  multi-byte character was classified as binary and skipped with exit 1. The
  fall-through arm of `looks_like_text` re-tested "mostly invalid" instead of
  accepting the file; a truncated sequence has no `error_len`, so any such file
  reached it and was rejected for being long.

## [0.1.0] — initial release

The first release. `agr` reads a file's structure instead of its contents: it
reports labelled items with exact line numbers and byte offsets, so a reader can
jump to the part that matters instead of pulling the whole file into a context
window.

### Added

- **Formats**, each reporting its own notion of an item: Haskell, Rust, Python,
  TypeScript/JavaScript, Nix, shell, Markdown, unified diffs and patches, JSON
  and JSONL, CI/build logs, and GitHub Actions logs — the last in all three of
  its shapes (run log, job log, step output). Detection is by extension first,
  then by content sniffing, so extension-less and misnamed files still work.
- **Output modes**: `text` for reading, `json` for tooling, `labels` and
  `offsets` for scripting against item names and byte ranges.
- **Selection**: `-t/--type` to force a summarizer, `-k/--kinds` to keep item
  kinds, `-n/--max-items` to cap the list, `-s/--search` to keep only items whose
  own bytes match a regex, `-x/--extract` to print the exact source bytes for a
  matched item, and `--no-noise` to drop structural low-signal items.
- **Directories and stdin**, with recursive walking by default.
- **Prebuilt binaries** for macOS (aarch64, x86_64) and Linux (musl and glibc,
  aarch64 and x86_64), each with a `.sha256` file, a combined `SHA256SUMS`, and
  build provenance attestations. Archives are named and laid out so that
  `cargo binstall agent-reader` works with no extra metadata.

### Notes

- The crate is `agent-reader`; the binary is `agr`. The `agr` crate name was
  already taken on crates.io by an unrelated crate.
- Building from source requires Rust 1.85 or newer (declared as `rust-version`).

[Unreleased]: https://github.com/mightybyte/agent-reader/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/mightybyte/agent-reader/releases/tag/v0.1.0
