# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- **Thirteen more language formats**: `java`, `c`, `cpp`, `csharp`, `sql`,
  `php`, `go`, `kotlin`, `lua`, `r`, `ruby`, `swift` and `dart`, each reporting
  its own notion of an item — types and their members for the brace languages,
  top-level statements for SQL, functions and assignments for Lua and R,
  `def`/`class`/`module` for Ruby. Nine of them are one scanner with different
  keywords, sharing the `c_family` masker; only Go (implicit statement
  terminators), SQL (statements rather than declarations), Lua and R (a
  declaration is an assignment of a function) and Ruby (`end`-delimited blocks)
  needed a rule of their own. Members of a class, struct or interface nest one
  level under the type that owns them, so a class reports its methods and fields
  without any method's body being read — though not yet for Kotlin and Swift.
- **An `html` summarizer.** Reports a document's regions — `main`, `section`,
  `nav`, `table`, `pre`, any element with an `id`, and every `h1`–`h6` — labelled
  by the heading they contain (`section.card: Your party`) or, failing that, by
  their own text. The tree depth is chosen per document, because the shallow ones
  are useless here in a way they are not anywhere else: *every* HTML document is
  `<html>` around `<head>` and `<body>`, so a cut at the document element is a
  one-item summary on 100% of files and a cut one level deeper is `body`, which
  spans every line of content. `html`, `head` and `body` are therefore not
  candidates at all. The scanner tolerates what real HTML does: unclosed `<p>`,
  `<li>`, `<td>` and `<option>` (the implied-close rules), `>` inside an attribute
  value, `<script>`/`<style>`/`<textarea>`/`<title>` bodies that are not markup,
  and comments or a doctype in the middle of anything.

- **A `css` summarizer.** Reports the sheet's rules and at-rules, nested as they
  nest (`@media`, `@layer`, `@supports`, CSS nesting), with `@import` as an
  `import` labelled by its path. Adjacent rules whose *subject* is the same are
  one item — `.card`, `.card:hover` and `.card::before` are one `.card` group —
  because one item per rule is one item per 2.6 lines on the median sheet and a
  minified sheet puts 5,347 rules in 11 lines. A brace inside a string
  (`content: "}"`) or a `url()` does not close a block, an at-import has no block
  at all, and a comment after a rule's closing brace belongs to that rule.

- **`src/lang/adaptive.rs`**, the depth-selection model Markdown introduced,
  extracted so HTML and CSS can share it. It takes nodes as `(level, start, end)`
  and returns the cut minimising `largest_region + items`, with the floor that a
  one-item outline is only chosen when no depth offers a choice.

- **`metadata.items_shown` / `metadata.items_total`** on any summary whose item
  list was truncated by a budget, so a truncated report is distinguishable from a
  short one. JSON gains `items_shown` as the cross-format name for its existing
  `keys_shown`.

- **`-b`/`--cat-below`** and the passthrough default, `agr-summary: v1`, and the
  `raw_file` JSON document are documented above in this entry from the previous
  change; they are unchanged here.

### Changed

- **The HTML summarizer makes two forward passes instead of building the element
  tree.** `agr` stands in for `cat` and `grep`, and neither of those loads a file
  to describe it, so the summarizer no longer does either. The whole-document
  arena, the candidate list and the cut model's node list are gone; in their place
  one scan accumulates the document-level counts *and* what the depth decision
  needs, and a second scan reports the elements the cut keeps. Memory is the open
  element stack (the nesting depth) plus at most 200 items, independent of element
  count.

  Measured, release build, peak RSS:

  | file | before | after |
  | --- | ---: | ---: |
  | 50 MB HTML, 124,000 sections | 435 MB | **71 MB** |
  | 200 MB HTML, 496,000 sections | 1,704 MB | **252 MB** |

  The depth is still chosen in one pass because a level's cost is two aggregate
  numbers: the count of nodes at `level <= L` (a histogram prefix sum) and the
  largest region among them (one cursor and one running maximum per level, since
  in pre-order the next kept node is the next open one). No behaviour changed —
  every fixture summary is byte-identical, and output matches the previous
  implementation on a 240-comparison sweep of real HTML files.

- **`Source` no longer keeps two copies of a valid UTF-8 file.** It held the raw
  bytes *and* a decoded `String` that was byte-identical to them, so every read
  cost the file twice for the whole run. The `String` is now the record when the
  file is valid UTF-8, and the raw bytes are kept only for files that are not,
  where a `String` cannot hold them. This is one buffer instead of two for every
  format, not just HTML: on a 50 MB file the floor dropped from 196 MB to 97 MB,
  and it is why the HTML numbers above reach 71 MB rather than 171 MB.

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

- **`-k type` and `-k class` silently selected the wrong kind.** Several kinds
  share a name — `type` is a Haskell type synonym, a Rust/Go/Swift/Kotlin/Dart
  type declaration and a C `typedef`, and `class` is a Haskell type class and a
  class in any of the object-oriented languages — and the name-to-kind lookup
  took the first match. So `-k class Foo.java` printed nothing and
  `-k type Foo.ts` missed every type alias: a filter that answered wrongly
  instead of erroring. A name now expands to every kind that spells it, in `-k`
  and in the `kind:` selector alike.
- **A depth that first appeared late understated its largest region, and moved
  the cut.** Streaming the cut computation exposed a bug the node-list version
  could not have: a nesting level does not exist until a node at that level does,
  so a level created halfway through a document started its cursor and its running
  maximum empty, and every region already closed was invisible to it. `largest`
  then came out far too small and the cost model descended into a region that was
  not small — on `bash.html` (6,823 elements) it chose level 4 where the reference
  chose 3, a different outline from the same document. A level's nodes are all
  kept at deeper levels, so a new level now inherits the innermost existing
  level's cursor and maximum wholesale.

  This is the bug that the rewrite's own test suite did not catch, because the
  fixtures are small and uniform. It was found by diffing the new binary's output
  against the old one over every HTML file on the machine: 8 of 60 differed.
  `accumulated_cuts_match_the_reference_model` and
  `a_late_first_depth_inherits_what_it_missed` now pin it.

- **A self-closing tag with no attributes hung the HTML scanner.** `attributes`
  read a name, found none ahead of the `/`, and advanced by nothing, so `<meta/>`
  — the first tag of nearly every hand-written page — spun forever at 100% CPU.
  Found by pointing the summarizer at `forma/docs/showcase.html`, which is four
  lines of `head` and a `<meta charset="utf-8"/>`. 414 of the 689 HTML files in
  the corpus on this machine contain `/>`. Covered by
  `a_self_closing_tag_with_no_attributes_terminates`.

- **`Source::slice` panicked on a span that starts inside a character.** A
  summarizer deriving offsets from the *raw* bytes of a file that is not valid
  UTF-8 can land mid-character in the lossy-decoded text, and `&self.text[a..b]`
  panics there. Both ends are now rounded out to char boundaries, so the item
  returns the whole character its region includes. Found on a gzip file named
  `.html` (`llama-dspine/.../ui-gzip/index.html`), which `agr` crashed on.

- **A CSS span could run past the end of the file.** The scanner works in
  decoded-text offsets, which are longer than the file whenever the file is not
  valid UTF-8; every span is now clamped to the raw byte length. The scan itself
  runs over the whole decoded text rather than being truncated to the file's byte
  length, which had been stopping mid-document and dropping the tail's rules.

- **An HTML element's span started at its `<`, leaving its indentation owned by
  nothing**, and two elements closing on one line left `</pre></td></tr>` outside
  every item. Spans now start at their line's beginning, and a child opened on
  its parent's line is accounted from the next one.

- **A comment after a CSS rule's closing brace belonged to no item**
  (`.a { … }  /* only on hover */`), and the prelude after such a comment began
  on the newline the previous span had absorbed, overlapping it by a byte.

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
