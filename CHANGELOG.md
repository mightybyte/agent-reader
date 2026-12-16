# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0]

### Added


- **Input formats** — each reporting its own notion of an item, with exact line
  numbers and byte offsets:
  - **Haskell, Rust, Python, TypeScript/JavaScript, Nix, shell, Java, C, C++,
    C#, SQL, PHP, Go, Kotlin, Lua, R, Ruby, Swift and Dart** — declarations,
    functions, types, imports and other language constructs, with a type's
    members nested one level under it where the language supports it.
  - **Markdown and HTML** — heading outlines and document regions, cut at a
    depth chosen per document, falling back to paragraph segmentation when
    there is no usable outline.
  - **CSS** — nested rules and at-rules, with adjacent rules sharing a subject
    grouped into one item.
  - **YAML** — mapping keys as a tree, cut at a depth chosen per document;
    sequence entries as elements named by their own `name` or `uses`; one
    section per document in a multi-document file, labelled by its `kind` and
    `name`. Block scalars (`|`, `>`, `|-`, `>+`, `|2`) are data and are never
    parsed for keys, which is what had made a CI workflow summarise as a web
    page with `div#swagger-ui` items; `on:` stays `on` rather than being renamed
    to `true` by YAML 1.1's boolean rule. A GitHub Actions workflow reports
    `github_actions=true` with its jobs and triggers.
  - **Diffs and patches** — files, hunks, renames, mode changes and binary
    files, with per-file and per-hunk counts.
  - **JSON and JSONL** — keys, array samples and the key union across a JSONL
    file.
  - **CI and GitHub Actions logs** — jobs, steps, diagnostics and failures
    across run logs, job logs and step output, with `--failures-only` and
    log-level filtering.

  Detection is by extension first, then content sniffing, so extension-less
  and misnamed files still work.

- **Output formats** — `text` for reading, `json` for tooling, `labels` and
  `offsets` for scripting. JSON distinguishes summaries from passed-through
  files via `type`, and truncated item lists report `items_shown` alongside
  `items_total`.

- **Summary mode** — the default: report a file's structure as labelled items
  with line numbers and byte offsets. `-t/--type` forces a summarizer,
  `-k/--kinds` filters by kind (a shared name expands to every kind that
  spells it), `-n/--max-items` caps the list, and `--no-noise` drops
  structural items.

- **Search mode** — `-s/--search` keeps only items whose own bytes match a
  regex, filtering on content rather than kind or label.

- **Extraction mode** — `-x/--extract` prints the exact source bytes of a
  matching item, selected by index, label, kind, line, byte offset, regex or
  `extras` key.

- **Passthrough for small files** — files under 512 bytes are printed verbatim
  by default (`-b/--cat-below` changes the threshold; `-b 0` summarizes
  everything). Text summaries open with `agr-summary: v1` so consumers can
  distinguish them from passed-through files; explicit item-level flags take
  precedence over the default.

- **Inputs** — files, directories walked recursively (skipping build output
  and hidden files, with `--all-files` to include unknown extensions), and
  stdin via `-`.

- **Distribution** — prebuilt binaries for macOS (aarch64, x86_64) and Linux
  (musl and glibc, aarch64 and x86_64), each with a `.sha256` file, combined
  `SHA256SUMS`, and build provenance attestations, laid out so
  `cargo binstall agent-reader` works out of the box.

### Notes

- Building from source requires Rust 1.85 or newer.
