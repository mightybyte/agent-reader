# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed

- **Markdown summaries are cut at a per-document depth instead of at the top
  heading level.** A Markdown document is a tree, and the old rule — "take the
  H1s, or the shallowest level present" — picked the wrong cut for most real
  files, because most real files have exactly one `#` and put every section
  under it. Measured on **7,029 Markdown files** of 30+ lines, that rule
  summarized **90.2%** of them as a *single item*: the document's own title,
  with nothing else in it. A summary that renames the file is not a summary.

  The depth is now chosen by a cost model. Each candidate depth partitions the
  document into sections, and two numbers say what a reader pays at that depth:
  the **largest section** (they read it anyway if they pick the worst item) and
  the **item count** (the summary's own cost). The depth minimising
  `largest + 1.0 * items` wins, ties going to the shallower cut. On the same
  corpus this moves the single-item rate from **90.2% to 1.8%** without a tail:
  the median outline is 15 items and cost-model weights from 0.5 to 3 agree
  within a point, so the unit is not load-bearing. `metadata.selection` is now
  `adaptive` (was `h1` / `highest-level`), `metadata.level` names the chosen
  depth (was `metadata.min_level`), and `headings_total` is unchanged.

- **A Markdown document with no usable outline is segmented by paragraph**
  rather than summarized as one item or as nothing. A document with no headings
  used to produce **zero** items with exit 0 — a summary that says nothing at
  all — and a document with a lone H1 produced a one-item summary naming it.
  Both now run through the `text` fallback, which segments by paragraphs and
  carries its own `confidence` / `segmentation` metadata. `metadata.selection`
  is `text-fallback` there, and `format` stays `markdown`, because that is what
  the file is and what `-t markdown` asked for.

  This is the one case that reaches the fallback: a document whose headings do
  offer a choice keeps a heading outline even when it is long. A cap on item
  count was tried and measured out — on `faq.md` the paragraph fallback produces
  **1,035** items where the heading outline produces 194 — so there is no
  maximum.

### Added

- **`-b`, `--cat-below <BYTES>`**: print files smaller than `N` bytes verbatim
  instead of summarizing them. A summary costs a header, a kind count and a line
  per item, so on a small file it can be longer than the file it describes; below
  the limit, `agr` emits the file's own bytes and nothing else — exactly `cat`,
  including invalid UTF-8 and a missing trailing newline. The limit is exclusive,
  and each file is decided independently, so a directory walk passes through its
  small files and summarizes its large ones. Binary files never pass through
  (stdout is always a text document) and `-x` takes precedence over it.

- **Passthrough is on by default, at 512 bytes.** `agr small.txt` and
  `agr small.txt -b 1024` are now the same output. An opt-in passthrough is a
  passthrough that never happens for the caller it exists for — a harness piping
  *every* read through `agr`, which does not pass a flag per read. 512 is measured:
  across 1,057 real source and documentation files the summary is 1.55x the file
  at 100–150 bytes and 0.60x at 400–450, so the ~400-byte crossover leaves 512
  a margin, and a file that size costs under 150 tokens to read whole. `-b 0`
  restores summarize-everything. An explicit item-level flag (`-k`, `-n`, `-s`,
  `-l`, `--no-noise`, `--failures-only`, `-t`) still wins over the *default*,
  because it names something in a summary and a file has no items; an explicit
  `-b` wins over them, as before.

- **A summary announces itself.** A text summary now opens with the line
  `agr-summary: v1`, so a consumer can tell a summary from a passed-through file
  without knowing the argv it passed. Machine-detectable in one `head -1 | grep`.

- **`-o json` accepts passed-through files** as a tiny `"type": "raw_file"`
  document
  (`path`, `total_lines`, `total_bytes`, `contents`) instead of refusing to run,
  so a mixed-size `-o json` run stays one parseable array. Summary documents
  gained `"type": "summary"` for the same reason. A file that is not valid UTF-8
  is summarized rather than wrapped there, because a JSON string cannot carry it
  without substituting U+FFFD and reporting contents it does not have. An explicit
  `-b` with `-o labels`/`offsets` is still refused: those are one record per item
  and cannot represent a file.

### Fixed

- **A bare `###` produced an item with an empty label.** An ATX heading marker
  followed by nothing — a section break someone left behind, or a lone `#` in a
  YAML comment block — became a heading item whose label was `""`. That violates
  the label invariant (`tests/properties.rs` P6, `examples/invariants`): an item's
  label is its selector key, so an empty label cannot be selected, and `-o
  labels` emitted a blank line. Such a marker is now skipped rather than
  emitted. Two real files in a `~/code` walk hit this, and clearing it brought
  **7,038 Markdown files to zero span-invariant violations** — the 39
  empty-label violations recorded in `docs/verification.md` were this defect.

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
