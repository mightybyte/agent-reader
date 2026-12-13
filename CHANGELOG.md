# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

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
