# Agent Reader

[![CI](https://github.com/mightybyte/agent-reader/actions/workflows/ci.yml/badge.svg)](https://github.com/mightybyte/agent-reader/actions/workflows/ci.yml)

**See what is in a file before it costs you the whole file.**

Agent Reader is a better way for AI agents to read files, log output, and
anything else that would otherwise cost too many tokens and blow up the context
window. Instead of dumping a file into the context window, it returns the file's
structure — labelled items with exact line numbers and byte offsets — and lets
the reader jump straight to the part that matters.

The binary is `agr`. The point is not to describe a file; it is to make a file
navigable without loading it.

## The problem

An agent that reads `src/scan.rs` here — 3,028 lines — spends **27,207 tokens**
on it, to find one 79-line function. The other 97.7% is ten language maskers and
577 lines of tests that answered no question anyone asked.

Every harness that has tackled this has an answer, and the answers share a
shape: make the cut somewhere. Keep the first N characters of the output and
drop the rest. Keep the head and the tail, and mark the middle omitted. Cap a
read at a couple of thousand lines and hand back an `offset` to page from.
Spill the whole thing to a file and tell the model to read slices of it later.

All of those buy a smaller number, and all of them put the cut wherever the
budget runs out — a byte count, a character count, a token count, a percentage
of the context window — which has nothing to do with the content. The cut lands
inside a function as readily as between two, and what arrives still reads like
a file: a head-only cap stops mid-declaration, a head-and-tail splice stitches
two regions together behind a marker that says how much is missing but never
what, and a middle-elided JSON array still parses, so it reads as authoritative.
Paging out of a spill file has the same defect one round trip at a time — the
model asks for lines 500–1000 without knowing whether the answer is in them.

`agr` cuts where the file's own structure says to cut. It hands back one entry
per item, with the exact lines and bytes that item occupies, so the model gets
a **map** instead of a fragment — and can then buy the one region it wants by
name. That pays off in both directions:

| The agent… | What it sends to the model | Tokens | Reduction vs the whole file |
| --- | --- | ---: | ---: |
| **doesn't know what is in the file** | `agr src/scan.rs` — the summary alone | 2,032 | **92.5%** |
| **knows the name already** | `agr -x heredoc_spec src/scan.rs` — just that item | 617 | **97.7%** |
| knows the name, and checks the map first | summary, then extract | 2,649 | **90.3%** |

Row one is the ordinary case: 151 items, each with a line range, and 2,032
tokens where the file costs 27,207. Row two is the best case — the 79-line
function and its doc comment, nothing else. Row three is what a harness
actually does: read the map, then buy only the territory.

The map, for that same file — 178 lines instead of 3,028:

```
$ agr src/scan.rs
agr-summary: v1
src/scan.rs (rust) 3028 lines, 151 items
  language=rust  use_groups=2
  [132 function, 7 enum, 4 struct, 3 const, 2 import, 2 impl, 1 mod]

-- import
   12  crate::source::Span
-- struct
   15-27  Comment
   31-57  Mask
-- impl
   59-271  Mask
-- function
     60-62  masked
     64-67  pragmas
     69-75  literals
     77-83  comments
     85-90  heredocs
...
  558-589  find_at_depth0
  600-607  split_word
  623-639  collapse
  ...                     (178 lines in full)
```

**3,028 lines and 27,207 tokens became 178 lines and 2,032 tokens — 13.4×
smaller — and every one of the 151 items is still addressable.** Ask for one
and you get exactly its bytes back, byte-identical to the file — no header, no
reformatting, no re-encoding:

```
$ agr -x heredoc_spec src/scan.rs
    /// Parse the delimiter of the heredoc whose `<<` is at `at`.
    ///
    /// Returns the spec and the offset just past the delimiter word, or `None`
    /// when no plausible word follows.
    ...
    fn heredoc_spec(&self, at: usize) -> Option<(Spec, usize)> {
        let mut j = at + 2;
```

A bare name is a substring match on purpose, so `-x mask` returns all eighteen
items whose label contains it, and `-x label:heredoc_spec` is the exact form.
That is the whole trick: read the map, then buy only the territory.

## How it works

Three commands, and they compose:

- **`agr FILE`** — the map. Items with a kind, a label, a line range and a byte
  range. Cheap enough to run on every read.
- **`agr -x SELECTOR FILE`** — the territory. The exact bytes of one item,
  selected by index, label, kind, line or byte offset. No re-parsing, no line
  drift.
- **`agr -s REGEX FILE` / `agr -k KIND FILE`** — the filter. Keep only the items
  whose bytes match, or only those of a kind.

A failing CI log is the same story: the interesting line is rarely the last one.

```
$ agr --failures-only tests/fixtures/gha/run.log
agr-summary: v1
tests/fixtures/gha/run.log (gha) 44 lines, 9 items
  [4 failure, 2 step, 2 error, 1 warning]

-- step
 25  make check-agents
-- failure
 27  drift: frontend/e2e/fixtures/seal.css is not a copy of frontend/src/styles/seal.css
 28  make failed: check-agents (exit 1)
-- error
 30  Process completed with exit code 2.
  ...                       (the same failure under the second job)
```

Two lines are elided above: the `metadata` line, which is one long key=value
line (`conclusion=failure  jobs_failed=2  failure_reason=...`), and the repeat
of the same drift under the second job.

The drift is named, attributed to the step that produced it, and the
`Process completed with exit code 2` line is demoted to what it is — the least
informative line in the file. A generic log summarizer leads with that one and
misses the cause entirely.

### Evidence

Measured on this repository's own files, tokens counted with `cl100k_base`.
Each row is one `agr FILE` call, which is how a harness would call it; the last
row sums those calls over `src/`.

| File | Lines | Items | Tokens: whole file | Tokens: summary | Saving |
| --- | ---: | ---: | ---: | ---: | ---: |
| `src/scan.rs` | 3,028 | 151 | 27,207 | 2,032 | **13.4×** |
| `src/lang/javascript.rs` | 1,808 | 86 | 16,561 | 1,196 | **13.8×** |
| `src/lang/gha.rs` | 1,501 | 60 | 13,787 | 861 | **16.0×** |
| `docs/roadmap.md` | 1,030 | 22 | 15,684 | 331 | **47.4×** |
| `src/summarize.rs` | 764 | 37 | 8,071 | 571 | **14.1×** |
| `src/item.rs` | 585 | 26 | 5,124 | 329 | **15.6×** |
| `docs/verification.md` | 544 | 10 | 8,514 | 141 | **60.4×** |
| **the whole `src/` tree** (41 files) | 34,690 | 1,859 | 316,939 | 25,466 | **12.4×** |

Where the map is not enough, the saving survives extraction: summary plus
`classify_failure` out of `src/lang/gha.rs` is 2,012 tokens against 13,787 for
the file — 6.9× — with the whole function body in hand.

The numbers hold up on corpora that are not this repository. On 882 real shell
scripts, summaries are **12.0%** of the source bytes against **18.3%** for a
blank-line fallback; on 2,156 real TypeScript/JavaScript files, **100%** of
labels are bare identifiers where the fallback's are statement lines; across
7,029 Markdown files, the outline depth is chosen per document by a cost model,
which takes the one-item-summary rate from 90.2% to 1.8%.

The measurements, the corpora and the bugs they found are in
[`docs/verification.md`](docs/verification.md).

## Install

The crate is `agent-reader` and the binary is `agr`. `agr` was already taken on
crates.io by an unrelated crate, so the package carries the spelled-out name
while the command stays short. Anything you type is `agr`; anything you fetch is
`agent-reader`.

```
cargo install --locked agent-reader      # → ~/.cargo/bin/agr
```

If you would rather not compile, [`cargo-binstall`](https://github.com/cargo-bins/cargo-binstall)
picks the prebuilt binary for your platform off the matching GitHub release, with
no `binstall` metadata needed in `Cargo.toml`:

```
cargo binstall agent-reader
```

Or take the tarball directly from
[the releases page](https://github.com/mightybyte/agent-reader/releases/latest)
and put `agr` wherever you keep binaries.

Every release ships macOS (Apple Silicon and Intel) and Linux (musl and glibc,
x86_64 and aarch64) builds, each with a `.sha256` alongside it and a `SHA256SUMS`
covering the set. Build provenance is attested:

```
gh attestation verify agent-reader-0.1.0-aarch64-apple-darwin.tar.gz \
  --repo mightybyte/agent-reader
```

### macOS: if macOS refuses to run it

The macOS binaries are **not signed or notarized**, the same way ripgrep, fd, bat
and jq ship theirs. macOS attaches a quarantine flag to a file downloaded through
a browser, and on first run refuses a quarantined binary with no Developer ID:

```
$ xattr -d com.apple.quarantine ./agr
```

That one command is the fix, and only a browser download needs it: `curl`,
`gh release download`, `cargo binstall` and `cargo install` do not set the flag
at all. On macOS 15 and later, the GUI route is **System Settings → Privacy &
Security → Open Anyway**. Verify the checksum first either way — that is what
the `.sha256` files are for.

Building from source needs Rust 1.85 or newer.

## Why should I use Agent Reader?

- **It makes context go further.** 12.4× smaller across this repository's own
  `src/` tree, 47× on prose, bought *before* a single question is answered. The
  reader still gets exact line numbers and exact bytes, so nothing is lost but
  the cost.
- **It reads 28 formats** — Haskell, Rust, Python, TypeScript and JavaScript,
  Java, C, C++, C#, Go, Kotlin, Swift, PHP, Ruby, SQL, Nix, shell, Markdown,
  HTML, CSS, YAML, JSON, diffs and CI logs among them — plus a generic text
  fallback, so it never answers "unrecognized" about a text file.
- **The offsets are real.** `file[bytes[0]:bytes[1]]` yields exactly the bytes
  the item describes, including for files with CRLF endings, ANSI escapes or
  invalid UTF-8. Both coordinate systems — lines for humans, bytes for
  programs — are carried on every item.
- **It is tolerant.** A line scanner, not a parser: it answers for files that do
  not compile, files mid-edit, and extension-less files, and it never says "this
  is not valid, sorry".
- **Small files pass through untouched.** Below 512 bytes the summary would cost
  more than the file, so `agr` is `cat` — byte for byte, no header, no marker. A
  harness can pipe every read through it and pay nothing on short files.
- **It is easy to wire in.** One synchronous binary, no daemon, no index, no
  config. Output is text for reading, JSON for tools, `labels` and `offsets`
  for shell pipelines.

## Why shouldn't I use Agent Reader?

- **It reports declarations, not semantics.** It will not tell you that `foo`
  calls `bar`. There is no call graph and no cross-file resolution; a summary is
  a map of one file.
- **It is not a search tool.** `-s` filters a summary on item content; it is not
  a replacement for `rg`. If you want every line matching a pattern across a
  tree, use ripgrep.
- **Some summarizers are shallower than others.** Kotlin and Swift report a type
  and not its members yet, and a Swift declaration modifier stops recognition
  entirely. These are recorded in [design.md](docs/design.md) rather than
  papered over — the format table says what each summarizer reports.
- **A few things are deliberately approximate.** Log severity comes from the
  log's own markers, not from guessing at English; HTML, CSS and Markdown are
  cut at a depth chosen by a cost model rather than a fixed heading level.
  Where a decision was a trade, it is written down in
  [design.md](docs/design.md).
- **macOS binaries are unsigned**, as above.

## Documentation

| Document | What is in it |
| --- | --- |
| [docs/formats.md](docs/formats.md) | Every format, what it reports, and the two cases where the naive answer is wrong: GitHub Actions logs and diffs |
| [docs/usage.md](docs/usage.md) | The command line, the item model, `--extract`, `-s`, and the small-file passthrough rules |
| [docs/design.md](docs/design.md) | Why the code is shaped the way it is, and the traps each decision avoids |
| [docs/verification.md](docs/verification.md) | How each summarizer scores against the fallback, on what corpus, and what the corpus runs found |
| [docs/development.md](docs/development.md) | Source layout, build, tests, and what CI enforces |
| [docs/roadmap.md](docs/roadmap.md) | What was built and in what order, ranked by measured read frequency |
| [docs/format-gap-survey.md](docs/format-gap-survey.md) | What is still missing and why it is ranked where it is |
| [CHANGELOG.md](CHANGELOG.md) | What changed in each release |

To see it work, run `agr` on itself:

```
agr README.md            # the outline of this page
agr --list-formats       # every format and item kind
```

## License

MIT.
