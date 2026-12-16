# Agent Reader

[![CI](https://github.com/mightybyte/agent-reader/actions/workflows/ci.yml/badge.svg)](https://github.com/mightybyte/agent-reader/actions/workflows/ci.yml)

**See what is in a file before it costs you the whole file.**

Agent Reader is the drop-in replacement for a harness's `FILE_READ`: instead of
dumping a file into the context window, it returns the file's structure —
labelled items with exact line numbers and byte offsets — and lets the reader
jump straight to the part that matters.

The binary is `agr`. The point is not to describe a file; it is to make a file
navigable without loading it.

## Install

The crate is `agent-reader` and the binary is `agr`, and that mismatch is the
first thing to know: `agr` was already taken on crates.io by an unrelated
crate, so the package carries the spelled-out name while the command stays
short. Anything you type is `agr`; anything you fetch is `agent-reader`.

```
cargo install --locked agent-reader      # → ~/.cargo/bin/agr
```

If you would rather not compile, [`cargo-binstall`](https://github.com/cargo-bins/cargo-binstall)
picks the prebuilt binary for your platform off the matching GitHub release.
Because the releases are named for cargo-binstall's `{name}-{version}-{target}`
template and each archive wraps its contents in a single directory, this works
with no `binstall` metadata in `Cargo.toml`:

```
cargo binstall agent-reader
```

Or take the tarball directly and put `agr` wherever you keep binaries:

```
https://github.com/mightybyte/agent-reader/releases/latest
```

Every release ships macOS (Apple Silicon and Intel) and Linux (musl and glibc,
x86_64 and aarch64) builds, each with a `.sha256` alongside it and a
`SHA256SUMS` covering the set. Build provenance is attested, so you can check
that a given archive came from this repository's workflow:

```
gh attestation verify agent-reader-0.1.0-aarch64-apple-darwin.tar.gz \
  --repo mightybyte/agent-reader
```

Building from source needs Rust 1.85 or newer.

```
$ agr src/Servant/API/Verbs.hs
agr-summary: v1
src/Servant/API/Verbs.hs (haskell) 225 lines, 47 items
  language=haskell
  [29 type, 9 instance, 4 pragma, 2 data, 1 module, 1 import, 1 class]

-- module
   6-10  Servant.API.Verbs
-- import
  12-29  Data.Kind, Data.Proxy, Data.Typeable, GHC.Generics, GHC.TypeLits, Network.HTTP.Types.Method
-- data
  36-37  Verb
  42-43  NoContentVerb
-- type
    56  Get
    59  Post
    62  Put
```

```
$ agr -l error ci.log
agr-summary: v1
ci.log (ci-log) 545210 lines, 5 items
  errors=106  warnings=4941  unique_errors=78  log_kind=cabal
  [5 error]

-- error
 15142  [transcript] writer daemon died: Cannot decode byte '\x8b': Invalid UTF-8 stream
 15143  transcript error: transcript writer daemon died during write (turn)  (x14)
```

## Formats

| Format | Detected by | Items |
| --- | --- | --- |
| `haskell` | `.hs`, `.lhs`, `.hs-boot`, `.hsig`, content | modules, pragmas, the import section, data/newtype/type/family/class/instance, functions, signatures, fixities, pattern synonyms, foreign imports |
| `gha` | content: run header + `JOB LOG:` sections | jobs, failed steps, errors, warnings, failures, run header |
| `gha-job` | content: `##[group]` steps + Actions framing, no run header | failed steps, errors, warnings, failures |
| `ci-log` | `.log`, `.out`, `.txt`, content | errors, warnings, test failures, sections, notes |
| `javascript` | `.ts`, `.tsx`, `.js`, `.jsx`, `.mjs`, `.cjs`, `.mts`, `.cts` | interfaces, type aliases, enums, classes and their methods, functions, module-level `const`/`let`/`var`, namespaces, ambient `declare` blocks, `export` re-exports, the import block |
| `nix` | `.nix` | attributes of the file's attribute set (dotted paths flattened, `extras.attr` holding the path), `let` bindings as `const` nested under the attribute that owns them, `inherit` runs as `attr` with `extras.inherit`, `import ./x.nix` as `import`, the file-level argument set folded into the first item |
| `python` | `.py`, `.pyi`, `.pyw` | the module and class docstrings, functions (`def` and `async def`), classes and their methods, module-level `CONSTANT =`, the import block, the `if __name__ == "__main__":` guard |
| `rust` | `.rs` | `use` (grouped), `mod`, `struct`, `enum`, `trait`, `impl` with the trait/type in the label, `fn`, `type`, `const`, `static`, `macro_rules!`, with attributes and doc comments folded into the item they annotate and `fn`s nested under their `impl` |
| `markdown` | `.md`, `.markdown`, `.mdx`, content | the heading outline, cut at a depth chosen per document, or paragraphs when the document has no usable outline |
| `html` | `.html`, `.htm`, `.xhtml`, content | the document's regions and headings — `section`, `main`, `nav`, an element with an `id` — cut at a depth chosen per document, or paragraphs when the document has no markup |
| `css` | `.css`, content | the sheet's rules and at-rules, nested as the rules nest, and adjacent rules sharing a subject grouped into one item |
| `diff` | `.diff`, `.patch`, content | files, hunks, renames, mode changes, binary files |
| `json` | `.json`, `.jsonl`, `.ndjson`, content (a real parse) | top-level keys (JSON object), sampled array elements, or the key union across a JSONL file's first 100 records |
| `shell` | `.sh`, `.bash`, `.zsh`, `.ksh`, `.ash`, `.bats`, or a shell shebang | functions, `case` arms, the include block, top-level command runs, comment banners |
| `java` | `.java` | the `package` line as `module`, the `import` block, classes and records, interfaces and `@interface`, enums, methods and fields nested one level under their type |
| `c` | `.c`, `.h` | `#include` runs, `#define` macros, `struct`/`union`, enums, `typedef`s, functions |
| `cpp` | `.cpp`, `.cxx`, `.cc`, `.hpp`, `.hxx`, `.hh` | as C, plus classes and namespaces, with members nested one level under their type |
| `csharp` | `.cs` | the `using` block, namespaces (block and file-scoped), classes, interfaces, enums, structs, `delegate`s, methods, and properties (reported as `const`) nested one level under their type |
| `sql` | `.sql` | one item per top-level statement: `CREATE TABLE` as `struct`, views/functions/procedures as `function`, indexes/triggers as `const`, `CREATE TYPE`/`ENUM`, and `ALTER`/`DROP`/`GRANT`/`SELECT` and friends as `decl` |
| `php` | `.php` | namespaces, the `use` block, classes, interfaces, traits, enums, functions, and methods nested one level under their type |
| `go` | `.go` | the `package` line as `module`, the `import` block, `func` (receivers included), `type … struct`, `type … interface`, other `type`s, `var`/`const` |
| `kotlin` | `.kt`, `.kts` | the `package` line as `module`, imports, `fun`, `class`/`object`, interfaces, enums, `typealias`. A type's members are not reported yet — see below |
| `lua` | `.lua` | `function` and `local function` (dotted names kept whole), `local x = …` as `const` — or `import` when the value is a `require` call — and `module`/`require` lines |
| `r` | `.r`, `.R` | `library()`/`require()` calls, `name <- function(…)` as `function`, other assignments as `const` |
| `ruby` | `.rb` | top-level `def`s, classes, modules, and `require`/`require_relative`/`load`. A class or module body is one item, so its methods are not reported separately |
| `swift` | `.swift` | imports, `func`, classes, structs, enums, `protocol` as `interface`, `typealias`. A type's members are not reported, and modifiers (`public`, `@MainActor`) are not skipped — see below |
| `dart` | `.dart` | `import`/`export`/`library`/`part` runs, classes, enums, `typedef`s, functions, and methods and fields nested one level under their class |
| `yaml` | `.yml`, `.yaml`, content | the document's mapping keys as a tree, cut at a depth chosen per document; sequence entries as `element`, named by their own `name` or `uses`; one `section` per document in a multi-document file, labelled by its `kind` and `name`. Block scalars are data, `on:` stays `on`, and a GitHub Actions workflow reports `github_actions=true` with its `jobs` and `triggers` |

Detection is extension first, then content sniffing, so extension-less logs and
misnamed files still work.

Where a construct has no kind of its own, it is reported through the nearest
existing one rather than by inventing a kind: a Kotlin `object` is a `class`, a
Swift `protocol` is an `interface`, a Dart field is a `const`. The reverse also
holds — a few kinds share a name, because several languages reuse the same word
for different constructs. `-k` and `kind:` expand a shared name to every kind
that spells it, so `-k type` selects a Haskell type synonym, a Rust `type`, a Go
`type` and a TypeScript type alias alike. `--list-formats` prints each name
once, because a name is what a caller can pass.

## GitHub Actions: three document shapes

An Actions log is not one thing. It comes in three shapes, and collapsing them
loses the structure that makes it readable:

| Shape | Identified by | Structure comes from |
| --- | --- | --- |
| **run** | run header block, `JOB LOG:` sections | the job list |
| **job log** | `##[group]` steps + Actions framing, no header | the step groups |
| **step output** | timestamped `##[group]` markers | falls back to `ci-log` |

A generic log summarizer flattens a run log into a line stream. On a real
6,151-line run log that produced:

```
[70 section, 1 error]
-- error
 2746  Process completed with exit code 2.
```

That leads with "Operating System" and "GITHUB_TOKEN Permissions", and the one
error it reports is the least informative line in the file. The actual failure
— `DRIFT: frontend/e2e/fixtures/seal.css is not a copy of ...` — was missed
entirely. The run summarizer instead emits a tree:

```
agr-summary: v1
ci-1283.log (gha) 6152 lines, 16 items
  conclusion=failure  failure_reason=drift: frontend/e2e/fixtures/seal.css is not a copy of ...
  jobs_failed=2  jobs_total=3
-- section
    1-14  CI — failure
-- job
      17  Gate (aarch64-darwin) — FAILURE
-- step
    2722  make check-agents
-- failure
    2743  drift: frontend/e2e/fixtures/seal.css is not a copy of frontend/src/styles/seal.css
    2744  make failed: check-agents (exit 1)
-- error
    2746  Process completed with exit code 2.
```

Every diagnostic is attributed to a job and step via `extras.job`,
`extras.job_number`, `extras.step` and `extras.conclusion`, so a reader can go
from "which job broke" to "what it printed" to the exact bytes without
scanning.

### `--failures-only`

The common case: a 6,151-line log where the only thing anyone wants is which
step broke and why.

```
$ agr --failures-only ci-1283.log      # 14 items instead of 6,152 lines
```

It keeps the job → failing step → diagnostic path and drops passing steps, job
headers, runner boilerplate and job-log bodies. It is implemented for every
format, not just the Actions ones — a flag that some summarizers silently
ignore is worse than no flag.

The diagnostic line must actually *be* a diagnosis. A Rust panic header says
where it panicked and nothing else:

```
thread 'counts_match' (3921) panicked at tests/a.rs:168:13: assertion `left == right` failed: c/example.c: agr -s "struct" found 4 matches, rg --count-matches found 0
```

That explanation is the following line, flush-left, with no indentation and no
trace marker — so it was not previously absorbed into the item's span, and
`--failures-only` reported a bare header that answered "which step" but not
"why". Now the span covers the whole block and the label folds the explanation
in, so the failure item is self-contained.

Two related fixes came with it:

- **`gh run view --log` framing is stripped.** That format prefixes every line
  with `<job>\t<step>\t` before the timestamp, which defeated every
  start-of-line anchor. Since it is the format `gh` emits — and the one people
  paste into a session — it has to work. A log that merely contains tabs but no
  timestamp is left alone.
- **Continuation detection judges the line body, not the raw line.** Checking
  `raw.starts_with(' ')` on a tab-prefixed line never matched, so no diagnostic
  absorbed its following lines in that format.

On a real 2,344-line Actions log with one test failing in three jobs,
`--failures-only` is 1,904 bytes and names the failed assertion in all three.

`SummaryOptions::failures_only` is the library equivalent.

## Diffs and patches

A code review is a diff, and a diff is the one format here that is already
structured — so this is pattern matching, not scanning. One `file` item per
`diff --git` (or bare `---`/`+++` pair) labelled with the **path**, one `hunk`
item per `@@` block labelled with the **function context**, and rename, mode and
binary headers as items of their own.

```
$ agr review-729db8e..949aea4.diff
agr-summary: v1
review-729db8e..949aea4.diff (diff) 1496 lines, 51 items
  added=265  binary=0  files=10  hunks=40  mode_changes=1  removed=122  renames=0
  [40 hunk, 10 file, 1 mode]

-- file
   21-46  pureclaw.cabal
-- hunk
   25-46  library
-- file
   47-94  src/PureClaw/Harness/ClaudeCode.hs
-- hunk
   51-72  mkClaudeCodeHarnessWith deps policy th session windowName _windowIdx mWorkDir ex
   73-94  adoptValidated deps reg th sessionsDir session mWindowIndex windowName = do
...
-- file
  801-826  test/Frontend/APISpec.hs
```

`agr -k file review.diff` is the "which files did this review touch" query, and
the test-touching ones are identifiable from the label alone — four `test/` paths
in the ten above. The `text` fallback on the same file reports **44.0 lines per
unnamed section**, labelled with whatever its first line happened to be.

Per-file and per-hunk counts are in `extras`:

```json
{ "kind": "file", "label": "src/parser.rs", "extras": { "hunks": "2", "added": "7", "removed": "1" } }
{ "kind": "hunk", "label": "impl Parser {",   "extras": { "at": "45,7", "added": "1", "removed": "1" } }
```

`at` is the hunk's new-file range in git's notation, because a label is a *name*
and a name is not an address: `git log -L 45,7:src/parser.rs` needs the range.

`-x src/parser.rs` returns that file's whole diff, headers included, because a
file item's span covers its section and its hunks nest inside it.

### What a naive implementation gets wrong

The format looks trivial and is not. `src/lang/diff.rs` documents each case;
the ones that actually bite:

- **`+++`/`---` are headers, not content.** Read as `+`/`-` lines they inflate a
  hunk's counts by one at each end.
- **A hunk body can contain anything**, including a line that reads
  `diff --git a/x b/x` — an added doc line showing someone what a diff looks
  like. So the body's extent comes from the `@@` header's own counts and never
  from recognising header-shaped lines.
- **A hunk's context can contain `@@`.** Only a run of `@` as long as the opening
  one closes the header, so `@@ -1,3 +1,4 @@ def f(): # @@` labels the hunk
  `def f(): # @@`.
- **`\ No newline at end of file` is not content.** It carries no prefix and
  counts against nothing, but it does belong to the hunk it follows.
- **Binary and mode-only diffs have no hunks**, and neither do renames — which is
  why they need items of their own rather than a `file` line with nothing under
  it. A base85 payload line can begin with `+`, so it is not read as content
  either.

A **`git format-patch`** file is an email, and its `From:`/`Subject:`/diffstat
preamble is not itemised: it is prose, and the tool has no vocabulary for "how
much of an email to summarize". The preamble is simply bytes before the first
item. Nothing is misparsed — `---` alone is the mail separator and `--- ` with a
trailing space is a file header — and a `--- a/x` pair quoted inside a commit
message has to be indented to survive the mail transport, so it is not a header
either.

## The item model

Every item carries both coordinate systems, because different callers want
different things:

```json
{
  "kind": "function",
  "label": "foo",
  "lines": [2, 3],
  "bytes": [19, 47],
  "range": "2-3",
  "line_count": 2,
  "byte_count": 28,
  "extras": { "signature": "true", "bytes": "28" }
}
```

- `lines` is 1-based inclusive — what a human scrolls to.
- `bytes` is a half-open byte range into the original file — what a program
  uses to `read` exactly the region, with no re-parsing and no ambiguity.
- `range` is the git notation, for `git log -L` and diff-style tooling.

Byte offsets are taken from the original file bytes, never from a normalized
copy, so `file[bytes[0]:bytes[1]]` always yields exactly the bytes the item
describes — even for files with CRLF endings, ANSI escapes, or invalid UTF-8.

### Spans absorb the whitespace that follows them

An item's span runs to the start of the next non-blank line: it includes any
trailing spaces on its own last line, that line's terminator, and the blank
lines after it. The effect is that no two adjacent items are separated by
whitespace that belongs to neither of them, so a consumer can walk the spans in
order without reconstructing the text between them.

The cost is about one byte per item (worst case a handful of blank lines), which
a reader drops by trimming. `lines` deliberately stays tight: it describes the
item's *content*, not the trailing whitespace, so `"lines": [2, 3]` means the
declaration is on lines 2–3 even though `bytes` may reach into line 4.

The extension stops at the start of the next non-blank line rather than the next
non-whitespace byte. A line's leading indentation belongs to that line, so
absorbing it would put one item's end inside the next item's — a partial span
overlap. Stopping at a line start makes adjacent items *touch*, and touching
spans do not overlap.

## Usage

```
agr [OPTIONS] <PATH>...

  -t, --type <TYPE>        Force a summarizer instead of detecting
  -o, --output <FORMAT>    text | json | labels | offsets  [default: text]
  -k, --kinds <KIND>       Keep only these item kinds (comma separated)
  -n, --max-items <N>      Cap items per file
  -s, --search <REGEX>     Keep only items whose own bytes match
  -x, --extract <SELECTOR> Print the exact bytes of matching item(s)
      --no-noise           Drop structural items (log sections, imports)
  -b, --cat-below <BYTES>  Print files smaller than this verbatim  [default: 512]
      --no-recursive       Do not descend into subdirectories
      --all-files          Include unknown extensions when walking
      --list-formats       Print formats and kinds

  Log file options ('ci-log' and 'gha' file types):
  -l, --log-level <L>      info | warning | error
      --failures-only      Keep only failures and the structure leading to them
```

`-` reads stdin. Exit code is 1 when no format matched, 2 on error.

Paths may be files or directories. Directories are walked recursively, skipping
build output (`.git`, `dist-newstyle`, `target`, `node_modules`, `vendor`, ...)
and hidden files, and keeping only recognised extensions unless `--all-files`.

## Small files: the file itself instead of a summary

A summary costs bytes: a header, a kind count, and one line per item. That is
the right trade on a 6,000-line log and the wrong one on a 300-byte module, where
the summary can easily be *longer* than the file it describes. So **files under
512 bytes are printed verbatim by default**:

```
$ agr src/tiny.rs             # 300 bytes: the file, verbatim
$ agr src/huge.hs             # 4,000 lines: a summary
$ agr small.txt -b 1024       # the same output as `agr small.txt`
```

That default is measured rather than guessed. Across 1,057 real source and
documentation files, the summary's size divided by the file's size is 1.55 at
100–150 bytes, 0.99 at 200–250, 0.60 at 400–450 and 0.12 above 1.2 KB; the
header alone is about a hundred bytes, which is half of a 250-byte file before a
single item is listed. 512 is a round number past the ~400-byte crossover, so
below it the summary is not merely useless but a *loss*. It is also a low floor:
a file that size costs under 150 tokens to read whole, so passing it through can
never be the expensive mistake.

Under the limit the file's own bytes go to stdout and nothing else — no header,
no marker, no counts, no added newline, no re-encoding. It is exactly `cat`, byte
for byte, including a file whose bytes are not valid UTF-8.

The limit is **exclusive**: a file of exactly `N` bytes is summarized, so
`-b 1024` reads as "smaller than 1024". Each file is decided on its own size, so
a directory walk passes through the small files and summarizes the large ones.
`-b 0` turns passthrough off and summarizes everything, which is the old
behaviour.

### Telling a summary from a file

The same command now answers with either a summary or the file itself, so the
answer says which it is. A text summary opens with one line:

```
$ agr src/huge.hs | head -1
agr-summary: v1
```

A passed-through file never carries it — its bytes are the file's. So
`head -1 | grep -q '^agr-summary: v1'` is the whole test.

`-o json` carries the same distinction as a field, because a JSON stream cannot
hold raw bytes without breaking. A summary is `"type": "summary"` with its
`items`; a passed-through file is a deliberately tiny document instead of a
refusal:

```json
{
  "type": "raw_file",
  "path": "small.txt",
  "total_lines": 2,
  "total_bytes": 15,
  "contents": "This is a test\n"
}
```

`contents` is the file, always — there is no truncated variant, because a JSON
string cannot carry a lossy prefix honestly. (A file that is not valid UTF-8
therefore gets a summary under `-o json` rather than a wrapper that would have to
substitute U+FFFD and call it the file; `-o text` has no such limit, since it
copies raw bytes.) A multi-file `-o json` run is one parseable array of documents
whatever the sizes of its files.

### What does not pass through

- **Binary files.** `agr`'s stdout is a text document — that is what lets a
  caller treat it as one — and a 200-byte PNG is still a PNG. Those keep the
  `skipped: binary` diagnostic and exit 1.
- **`-x`.** Extraction names one item; answering with the whole file would be a
  worse answer than the summary it replaced, not a cheaper one. It always wins,
  explicit `-b` or not.
- **`-o labels` and `-o offsets`.** Those are one record per *item*, so there is
  no record a file could become. The default simply does not apply to them (the
  summary is produced as usual); an *explicit* `-b` with them is exit 2, because
  that is a contradiction the caller typed.

### Precedence: a default loses to an instruction

The item filters (`-k`, `-n`, `-s`, `-l`, `--no-noise`, `--failures-only`, `-t`)
name something in the summary, so they only mean anything if a summary is
produced. `agr -k function tiny.rs` must return functions, not the whole file:
the default limit is the tool's convenience, and it loses to anything the caller
actually typed. Pass `-b` explicitly to have it win instead.

When a file does pass through while filters were given, they had nothing to act
on, so they are reported as ignored on **stderr** — stdout stays byte-exact.

One consequence worth stating: in a multi-file run, summarized files get a
`==> path <==` header and passed-through files do not, because a header is
exactly what "no decoration" rules out. If you need each file individually
attributable, run `agr` once per file — which is how a `FILE_READ` replacement
calls it anyway, and `-o json` names every document either way.

The library equivalent is `passthrough::applies(&source, limit)`,
`passthrough::emit(&source, &mut out)` and `output::to_json_file(&source)`.

## Selection and extraction

A summary is half a tool. `--extract` closes the loop: pick one item, get back
exactly the bytes it points at — no re-parsing, no line-number drift.

| Selector | Matches |
| --- | --- |
| `#3` or `3` | item at index 3 (0-based) |
| `main` | label exactly `main`, else any label containing it |
| `label:main` | label exactly |
| `kind:error` | every item of that kind |
| `line:42` | items whose span contains line 42 |
| `@29790` | the item starting at that byte offset |
| `re:^get` | regex against labels |
| `job_number:1` | items whose `extras` hold that key/value |
| `record:annotation` | any extras key — this is how summarizer metadata is queried |

Comma-separate to select several.

```
$ agr -x Get src/Servant/API/Verbs.hs
type Get = Verb 'GET 200

$ agr -x line:15142 huge.log
[2026-10-19 16:55:23][app][Error][host][PID 68610] "writer daemon died: ..."
```

The extracted text is byte-identical to the source, verified against `sed -n`
on files containing non-ASCII text where a character-index implementation would
drift. Because a span absorbs the blank lines that follow its content, an
extraction may carry one trailing newline more than `sed -n` prints; trim it if
you want the tight form.

## Content search: `-s` / `--search`

`-k` filters on *kind* and `-x re:` filters on *label*. `-s` is the third axis:
it keeps an item iff the regex matches somewhere inside the item's own bytes —
the half-open range `[start, end)` the item reports — so it filters on
**content**.

```
$ agr -s 'pi \* r' tests/fixtures/haskell/Basic.hs
agr-summary: v1
tests/fixtures/haskell/Basic.hs (haskell) 49 lines, 1 items
  language=haskell
  [1 function]

-- function
 35-38  area
```

The three axes compose, because each is a test on the item and none rewrites
another's input: `-s` narrows by content, `-k` by kind, `-n` caps what is left.
Search runs **before** `-n` truncation and before `-x` selection, so
`-s table -n 2` still finds the tenth item, and `-x` selects from the searched
set rather than from the whole file.

Two details that are consequences of the item model, not of the flag:

- **A deduplicated item is matched in every region it stands for.** A log item
  reported `(x14)` has one span and thirteen repeats; a match in any of them
  keeps the item. Searching only the first span would drop an item whose own
  report says it occurred fourteen times.
- **An item's span includes the whitespace that follows its content** (see
  [spans absorb the whitespace that follows them](#spans-absorb-the-whitespace-that-follows-them)),
  so `\n\n` and similar patterns match far more items than a reader expects.
  That is the span's definition.

Matching runs on `regex::bytes` against the original file bytes, so a file with
invalid UTF-8 is searched rather than skipped, spans stay in the coordinate
space everything else reports, and `(?-u)` patterns match raw bytes. Syntax is
the [`regex`](https://docs.rs/regex) crate's; lookaround and backreferences are
not supported. An empty pattern is rejected (`exit 2`) rather than silently
matching everything, and a bad pattern fails once at startup, before any file is
opened.

Zero matching items is a **successful** run (`exit 0`), like `-k` with an
unmatched kind: `-s` is a filter, not a search that reports absence. Use
`-o labels` for a grep-shaped answer.

### `num_matches`

Every item reports how many times the pattern matched in the bytes it accounts
for — in the JSON as `items[].num_matches`, and in the text report as a trailing
`[N matches]`:

```
$ agr -s 'e' tests/fixtures/haskell/Basic.hs
-- pragma
  1  LANGUAGE: OverloadedStrings  [2 matches]
  2  LANGUAGE: LambdaCase  [10 matches]
-- module
  5-9  Demo.Basic  [6 matches]
```

**The counts always sum to the file's total**, which is the whole point:

```
sum(items[].num_matches) == rg --count-matches -U <pattern> <file>
```

That holds because each item *accounts for* a byte range, and the ranges tile the
file rather than covering most of it. An item's range runs from its own start to
the next item's start; the first item starts at byte 0, so it owns the module
haddock or license header above it, and the last runs to EOF. Items cover only
90–94% of a typical source file and **10%** of a Markdown file, so counting
strictly inside an item's own span would lose matches that are plainly in the
file.

The accounting range is derived, not stored: `Item::span` does not move, so
`-x`, nesting and the line-number contract are unaffected. The trade-off, stated
plainly: a nested item's parent accounts only for the bytes before its first
child, so an `impl` counts its header and not the `fn` bodies beneath it — counts
are attributed **by position, once**, which is what makes the total exact.

Two details exist so the equality with `rg` is exact rather than approximate.
`^`/`$` anchor per line (matching is multiline), and a zero-width match at
exactly end-of-file is not counted, because `rg` treats `$` as "before a newline"
and has no line after the last one. Both are pinned by tests that compare against
`rg --count-matches` on every fixture, and by an oracle-free test that counts
independently over the whole file — the latter also covers empty-matching
patterns like `x*`, where the two tools disagree about where a zero-width match
sits.

Outputs:

- `text` — the grouped report above.
- `json` — everything, for programmatic consumption.
- `labels` — `label<TAB>path:start-end`, one per line.
- `offsets` — `kind<TAB>start<TAB>end<TAB>label`, for direct slicing.

### Recipes

Errors only, from a 139 MB log (0.85s):

```
agr -l error -n 20 build.log
```

Every constructor in a repo's data types:

```
agr -k data,newtype --all-files src/ | grep constructors
```

Which items mention a token:

```
agr -s '\bdrift:' --all-files src/   # content, not labels
```

Jump to the code behind the first error:

```
agr -l error -n 1 build.log -o labels   # -> label<TAB>path:start-end
```

The declarations of one module, no imports:

```
agr -k data,class,instance,function --no-noise Foo.hs
```

Every `import` in the file is one item, so `-k` is enough to be rid of the whole
section; see [the import list is one item](#the-import-list-is-one-item).

## Design notes

### Byte offsets are the primitive; lines are derived

`Source` indexes line starts once. Everything else — line numbers, line ranges,
spans — is computed from byte offsets. There is one source of truth, so line
numbers and byte ranges can never disagree.

### Tolerant scanning, not parsing

The Haskell summarizer is a layout-aware line scanner, not a parser. GHC's own
parser needs a package environment and rejects partial files — exactly when a
summary is most useful. A scanner answers for every input, including files
mid-edit and files that do not compile, and its offsets are exact because they
are read from the original bytes.

The trade-off is honest: this reports declarations, not semantics. It will not
tell you that `foo` calls `bar`.

### Markdown is summarized at a depth, not at a level

A Markdown document is a tree and a summary is a cut through it. The obvious cut
— "take the top-level headings" — is wrong for most real files, because most
real files have exactly one `#` and put everything under it. Measured on 7,029
Markdown files of 30+ lines, that rule summarized **90%** of them as a single
item: the title, and nothing else.

A cut is chosen per document by a cost model instead. Each candidate depth
partitions the document into sections, and two numbers describe what a reader
pays at that depth: the largest section, which they read anyway if they pick the
worst item, and the item count, which is what the summary itself costs them to
read first. The depth minimising their sum wins. That takes the single-item rate
from 90.2% to 1.8%.

There is no maximum item count, deliberately. A cap was tried and measured out:
on `faq.md` the paragraph fallback produces **1,035** items where the heading
outline produces 194, and every shorter cut of that document leaves a section
five times larger than the outline it replaces. Item count is already one of the
cost model's two terms, which is what keeps a 783-heading file to a 172-item
outline.

A document with nothing to cut — no headings, or one — falls back to the
paragraph segmentation the `text` format uses, and says so in
`metadata.selection`. Before this, a lone H1 produced a one-item summary and a
heading-less document produced **zero** items with exit 0.

### HTML and CSS are cut by the same cost model as Markdown

All three formats are containment trees, so all three face the same question:
at what depth is the outline useful? The answer is chosen per document by
[`src/lang/adaptive.rs`], which is the model Markdown's summarizer introduced,
and HTML is the case that makes it non-optional.

**HTML's floor is harder than Markdown's.** Every HTML document is `<html>`
wrapping `<head>` and `<body>`, so a cut at the document element is a *one-item
summary on 100% of files* — it names the file. A cut one level deeper is
`head` + `body`, where `body` spans every line of content. So `html`, `head` and
`body` are not candidates at all: the cut starts inside `body`, and "how far
down" is a real question. The candidates are the regions a reader navigates by —
`main`, `section`, `article`, `nav`, `table`, `pre` and the rest — plus every
heading and every element with an `id`, because an `id` is a name someone chose.

**Regions nest, so the model measured the wrong thing at first.** A parent's
span covers its children at every depth, so measuring an item by its own span
left the largest region unchanged no matter how far the cut descended, and the
model never descended at all. A region is now *accounted* from its start to the
**next kept item's** start — its own opening tag, once the children are listed —
which is the same by-position attribution `--search` uses for match counts.

**CSS groups before it cuts.** A sheet is not a tree in the way an outline is: it
is a flat sequence in which the same subject recurs (`.card`, `.card-title`, then
`.card` again for a state). One item per rule is one item per 2.6 lines on the
median sheet, four times the budget, and a minified sheet is far worse — 5,347
rules in 11 lines. So adjacent rules whose **subject** is the same (the rightmost
compound, pseudo-classes stripped, so `.card:hover` belongs with `.card`) become
one item spanning them all. Grouping runs *before* the depth is chosen, because a
group is one item and the cost model must see the list the reader would get.

Both formats cap at 200 items and say so in `metadata.items_shown` /
`metadata.items_total`, so a truncated report is distinguishable from a short one.

**One trade-off stated plainly.** CSS's harness `label quality` is 0.07, because
that metric asks whether a label is a bare identifier and a selector is not one
(`.card` starts with a dot). The metric was defined in `docs/roadmap.md` §4
against declaration languages and does not transfer; the CSS summarizer makes no
label-quality claim, and `tests/css.rs` says so where the numbers would otherwise
look like a pass.

### Masking before matching

Keywords are matched against a copy of the text with comments and string
literals blanked out (byte-for-byte, newlines preserved). A haddock comment full
of `data Foo = Bar` examples does not produce fake declarations. The same pass
handles nested `{- -}` comments, char literals vs. primes (`x'`), and pragmas.

TypeScript and JavaScript need four more rules, and each exists because a
simpler one is measurably wrong:

- **Template literals are not opaque.** `` `…${expr}…` `` is data around a
  substitution that is real code, and substitutions nest. The masker keeps a
  state stack, so `` `one${ `two${ `three` }` }four` `` is three frames deep and
  every level comes out right.
- **JSX children are prose.** This is what makes `.tsx` harder than `.ts`.
  Inside `<p>…</p>` the text is not code: `Don't panic` holds an apostrophe a
  naive string scanner reads as an opening quote, and `//` is not a comment. So
  children are blanked, `{…}` inside them is scanned as code, and elements are
  tracked by depth — `{items.map(i => <li>{i}</li>)}` works.
- **A `/` is a regex or a division depending on the token before it.** The masker
  blanks one only where the answer is unambiguous (after an operator, a `(`, a
  comma, `return`); when the preceding token could end an expression it leaves
  the `/` alone. Leaving a regex unmasked costs little — the worst case is a `'`
  inside a character class — while blanking a division is an unrecoverable
  over-reach.
- **A `<` is a comparison or an element.** Two tests must both pass: an
  expression may begin here, *and* a tag name follows. `a<b` and
  `useState<Foo>(x)` fail the second, and a tag whose attribute list then
  contains something no attribute list can (`(`, `)`, `;`) is restored byte for
  byte and rescanned as code. A misidentification costs nothing.

One deliberate escape hatch: an **unterminated** JSX block would otherwise blank
the rest of the module, so a column-0 `export`/`import`/`class`/`function`/
`interface`/`namespace`/`declare` resynchronises out of it. Blanking real
structure is a far worse failure than a slightly short span.

Rust needs three of its own, and the third is the one that silently ruins a
summary:

- **Block comments nest.** `/* a /* b */ c */` is one comment, unlike C. A
  non-nesting scanner stops at the inner `*/` and reads the rest as code, which
  in a Rust file is exactly where a doctest lives.
- **A raw string's hash count decides its terminator.** `r"…"` ends at the next
  `"`; `r#"…"#` only at `"#`; `br##"…"##` only at `"##`. The count has to be
  *read*, not assumed — `r"#"` is a raw string containing one hash, so a scanner
  that sees `r#` and demands `"#` blanks the rest of the file.
- **`'` is a char literal or a lifetime.** `'a'` is a literal and is blanked;
  `'a` in `&'a str` is a lifetime and must survive. This is the same trap class
  as Haskell primes and it is solved the same way: a char literal is *closed*, so
  look for the quote two bytes on. `&'a str`, `Foo<'_>` and `'outer: loop` have
  none and stay as code; `'a'`, `'\n'`, `'é'` and `'🙂'` do and are blanked.

A Rust string may legally span lines — SQL, JSON fixtures and a test's expected
output all do — so a newline never ends one. But an *unterminated* string would
blank the rest of the module, so the first column-0 declaration keyword is
remembered and used as the stop point **only if the literal never closes**.
Making it a stop condition instead of a fallback was a real bug: it truncated
strings whose content is itself Rust source, which is most of a test file.

### JSON is the one format that gets a parser

Every other summarizer here is a scanner, and the reason is stated above: a real
parser for Haskell or TypeScript needs the compiler's world and refuses files
mid-edit. **None of that applies to JSON.** Its grammar is closed, tiny and
unambiguous; there is no dialect to guess at and no partial-file tolerance to
preserve. So `src/lang/json.rs` carries a recursive-descent parser, and it earns
its place for one reason the other formats cannot have: it returns **exact byte
spans**, which a scanner cannot get right here. The indent-floor heuristic lands
*inside* a nested array element and reports the "key" as a bare `{`.

`serde_json` is already a dependency, and it would parse all of this correctly —
but it discards offsets, and spans reconstructed afterwards by searching for the
key again are wrong exactly when the file is interesting (the same key at two
depths, a repeated value). The hand-written parser is not taken on trust:
`tests/json.rs` cross-checks every `valid_json` verdict against `serde_json` on
real files, so the reference implementation adjudicates wherever the two could
disagree about acceptance.

Three bounds, because JSON files are where the corpus's pathological sizes live:

- **Depth 128.** A `[[[[…]]]]` file would blow the stack unbounded, so the
  descent stops at 128 — the same limit `serde_json` uses by default, so
  "invalid" means the same set of files both ways.
- **A JSONL walk that stops at 32 MiB.** The corpus has a 1.6 GB `.jsonl`; past
  the window the count is a lower bound and `shape` says `jsonl-unbounded`. The
  1.6 GB case finishes in 0.11 s and, measured, uses *less* resident memory than
  the `text` fallback on the same file.
- **A 200-item budget.** A 5,000-key object still reports its exact key count,
  but emits the first 200 and says so in `keys_shown`, because one item per eight
  lines is the budget a summary is worth reading within.

A `.json` that does not parse is **not an error**: it is
`metadata.valid_json = false` plus the error and its line, and the keys that did
parse are still reported. An 80-key config with one trailing comma has 79 keys
and one defect, and answering with only the defect would be the wrong way round.

### Layout by column 1

Top-level declarations start at column 1 and run until the next column-1 line
that cannot continue them (`|`, `,`, `=`, `deriving`, `where`, ...). Working
from column-1 lines instead of indentation columns means a stray tab can never
mis-nest a declaration — the failure mode that makes naive indentation-based
scanners collapse on real code.

### Signatures fold into definitions

A type signature is not a separate item. `foo :: Int -> Int` followed by
`foo x = ...` becomes one item whose span covers both, with
`extras.signature = true`. That is what a reader wants: the type and the body
together. A signature with no definition (common in `.hsig` files and
mid-refactor) is still reported on its own.

### The import list is one item

One entry per `import` line is noise. Imports are setup between the module
header and the code — a reader scanning a summary is looking for the data
types, the class or the function, not for `Data.Text` — and on a file with
thirty imports they spend thirty lines of report and thirty units of
`--max-items` before the first real declaration. So the import list is
reported as one item:

```
-- import
  12-29  Data.Kind, Data.Proxy, Data.Typeable, GHC.Generics, GHC.TypeLits, Network.HTTP.Types.Method
```

The section stays addressable. Its span covers every import line, blanks and
interior comments included, so `-x kind:import` returns exactly the bytes the
separate items used to, `-x line:7` still finds it, and the label names the
modules (truncated at 120 characters, with `extras.import_count` keeping the
count). Only *adjacent* imports merge: a pragma or a declaration in the middle
keeps the two groups as separate items, so a merged span never swallows
something that is not an import.

### Deduplication with counts

A missing-import error in a shared header appears once per translation unit:
200 identical lines. Identical diagnostics are collapsed into one item with
`occurrences: 200`, `extras.files: 47`, and every repeat span preserved in
`repeats`. The count is more informative than the repetition, and nothing is
lost.

### Nix has no column-0 declaration

The fallback's model is "a declaration starts at column 0". Nix has none: a file
is one expression and every attribute is indented inside it. Measured on 279 real
files, the median file has **6 attributes at its shallowest indent and 1 `let`
block**, and **zero files have a usable column-0 attribute** — so blank-line
segmentation does not merely mis-tune on Nix, it has no signal to tune. It
segments on incidental blank lines *inside* attribute values.

So `nix` walks the attribute sets themselves. The outer set's attributes are the
items; the "shallowest attribute indent" is realised as the *outermost set*
rather than as a measured column, because two siblings written at different
indents are siblings either way.

| shape | reported as |
| --- | --- |
| `description = "…";` | `attr` `description` |
| `inputs.nixpkgs.url = "…";` | `attr` `inputs.nixpkgs.url` (the path flattened) |
| `inputs = { nixpkgs.url = "…"; }` | the same, one level in |
| `outputs = { self }: let … in { … };` | `attr` `outputs`, with its `let` bindings (`const`) and its result set's attributes nested one level in |
| `inherit a b;` | `attr` with `extras.inherit = true`, consecutive lines grouped into one item and labelled `a, b` |
| `import ./x.nix` | `import`, labelled `./x.nix` |
| `{ config, pkgs, ... }:` at the head | folded into the item that follows, as a Haskell signature folds into its definition |

Nix needs **one** new item kind. It is the only language in the tool where the
declaration form is uniform — there is exactly one: an attribute. So `attr` is
the one addition to [`ItemKind`], and everything else is reported through the
vocabulary that already exists: a `let` binding is a `const` (its nearest
relative: a named local), an `import ./x.nix` is an `import` (which is what it
meant already), and an `inherit` is an `attr` carrying `extras.inherit = true`.
A `let` binding therefore prints under `-- const`; that is a small cosmetic
mismatch and is noted here rather than fixed by renaming a kind the TypeScript
summarizer already ships under.

Two further decisions worth stating because the alternative looks reasonable:

- **A nested set is one item plus its members, not both.** `inputs = { … }` keeps
  its own item *and* the flattened `inputs.*` children, because the issue names
  both. A set reached through a function or a `let` is a *produced* value, so its
  attributes are reported with their own names (`packages.default`, not
  `outputs.packages.default`): that is the flake's spelling, and a NixOS option
  is `environment.…` rather than `config.environment.…`.
- **The body expression is scanned, not only a literal set.** Most real files are
  `{ args }: stdenv.mkDerivation { … }`, an argument set followed by a call whose
  result is the attrset. Handling only a literal body left **77.3%** of 43,257
  real files with a signature and nothing else.

### `''…''` is not delimited by its own characters

The Nix-specific masking trap. Inside a `''…''` string:

| sequence | meaning |
| --- | --- |
| `''${` | an **escaped** `${` — literal text, not an interpolation |
| `'''` | an escaped `'` |
| `''\X` | an escape for any other character `X` |
| `''` other | the end of the string |

A scanner that treats `''` as a plain delimiter ends the string at the first
escaped quote and then reads the rest of the script as Nix code. This is not
hypothetical: an `installPhase = ''…''` *is* shell, so every `#` in it is string
content, and reading those as Nix comments blanks the lines after them — or, with
the roles reversed, a `foo = bar` inside the script becomes an attribute. 97 of
294 `.nix` files in one corpus contain a `''` string, and `seal-harness`'s own
`flake.nix` has a `#`-commented `installPhase`.

`"…"` needs the same care for a plainer reason: `${…}` inside a double-quoted
string is an arbitrary expression, which may itself contain a `"`. Interpolation
braces are left in the masked text so a bracket-depth scan counts the pair, and a
`;` inside `"${ let a = 1; in a }"` cannot look like the end of the attribute.

### Severity beats prose

Structured logs say their severity explicitly — katip's `[Error]`, logfmt's
`level=error`, Python's `ERROR:`. That signal is checked before any prose
heuristics, because guessing from English is what makes log summarizers
unreliable. `Info` and `Debug` are dropped: they are the noise a summary exists
to skip.

Anchoring matters as much as matching. A `[Error]` or `No such file or
directory` that appears *inside* a quoted commit message or a pasted PR body is
not a build failure, and treating it as one turns a 500k-line log into hundreds
of fake errors. Level brackets are matched only in their leading position, and
process-failure phrases only in an unquoted, program-shaped lead-in.

### ANSI escapes are stripped first

Colored output is the norm. An escape sequence between `FAIL` and a test name
defeats every pattern in the file. The matching copy of each line is stripped;
spans still come from the original bytes.

### Thirteen declaration languages, one scanner shape

The brace languages added together — Java, C, C++, C#, PHP, Go, Kotlin, Dart,
Swift — are the same program wearing different keywords, and they are written as
one. Each walks the masked text skipping trivia, decides from the leading
keyword whether it is looking at a type or a statement, and finds the item's
extent by bracket-matching to the declaration's terminator.

That recursion is deliberately one level and not "wherever a brace opens": a
function's own body stays opaque. A 400-line method is one item, which is the
whole point of summarizing it. Only a *type* body is a container worth
descending into, because that is where a reader looks for structure.

Where that is implemented — Java, C++, C#, PHP and Dart — a class reports its
methods and fields as nested items rather than as one opaque span. Kotlin and
Swift do not yet: both walk an empty range when descending into a type, so they
report the type and nothing inside it. That is a defect rather than a design
choice, and it is recorded in [`docs/verification.md`](docs/verification.md)
alongside the measurements it distorts. Swift additionally does not skip
declaration modifiers, so `public func f()` is not recognised at all.

The other four are not brace languages and each needed its own rule rather than
a shared scanner:

- **Go has no statement terminator.** The scanner inserts them at newlines,
  which is what Go itself does, so a declaration ends at a newline or `;` at
  depth zero. A body and a composite literal (`var x = []int{1, 2, 3}`) both stay
  whole.
- **SQL is statements, not declarations.** One item per top-level statement,
  ended by the first `;` outside brackets, with the verb deciding the kind:
  `CREATE TABLE` is a `struct` and a view is a `function`. Keywords are
  case-insensitive, as the language is.
- **Lua and R have no declaration keyword at all.** Both are a sequence of
  statements where a declaration is *an assignment of a function value*, so both
  scan for `name = function` / `name <- function` and report it as a `function`
  — with any other assignment a `const`. In Lua, `local x = require "y"` is an
  `import` rather than a `const`, because that is what it means.
- **Ruby ends a block with `end`, not a brace.** Its scanner counts the
  keywords that open a block (`def`, `class`, `module`, `do`, and the
  conditionals) against `end`, which is the only way to find where a class
  stops. A class body is therefore one item: Ruby's methods are not reported
  separately.

## Verification

The full measurement story lives in [`docs/verification.md`](docs/verification.md):
how each summarizer scores against the `text` fallback on the metrics of
`docs/roadmap.md` §4, the corpora they were run on, and the bugs the corpus
runs found. It is a document of its own because it is a record, not an
introduction.

## Layout

```
src/
  source.rs       Source + Span: byte-offset primitive, line index
  item.rs         Item, ItemKind, Severity
  scan.rs         Comment/string masking, depth-aware scanning, helpers
  summarize.rs    Summarize trait, options, detection
  output.rs       text / json / labels / offsets rendering
  select.rs       selector parsing and byte extraction
  walk.rs         directory walking
  passthrough.rs  `-b` / `--cat-below`: print small files verbatim
  lang/
    adaptive.rs   the depth-cost model Markdown, HTML and CSS share
    diff.rs       unified diff / patch: files and hunks
    haskell.rs    top-level declarations
    javascript.rs TypeScript / JavaScript declarations
    nix.rs        Nix attributes, let bindings, inherits and includes
    python.rs     Python declarations
    rust.rs       Rust items, with fns nested under their impl
    gha.rs        GitHub Actions run / job logs
    ci.rs         build + CI logs
    markdown.rs   heading outline
    html.rs       HTML regions and headings
    css.rs        CSS rules and at-rules, grouped by subject
    json.rs       JSON/JSONL keys, with a real parser
    shell.rs      functions, case arms, includes, command runs, banners
    java.rs       Java types and their members
    c.rs          C functions, structs, enums, typedefs, macros
    cpp.rs        C++ as C, plus classes and namespaces
    csharp.rs     C# namespaces, types, methods, properties
    sql.rs        top-level SQL statements
    php.rs        PHP namespaces, types, functions, methods
    go.rs         Go functions, types, vars and consts
    kotlin.rs     Kotlin funs, classes, objects, typealiases
    lua.rs        Lua functions, locals, requires
    r.rs          R functions and assignments
    ruby.rs       Ruby defs, classes, modules, requires
    swift.rs      Swift funcs, types, protocols
    dart.rs       Dart classes, enums, typedefs
    yaml.rs       YAML keys as a tree, with block scalars skipped
    text.rs       the fallback: blank-line sections
examples/
  compare.rs      custom summarizer vs the `text` fallback, per roadmap §4
  invariants.rs   the span invariants, checked on whatever it is pointed at
```

Adding a format means implementing `Summarize` (two methods) and registering it
in `summarize::all`.

## Build

```
cargo build --release      # produces target/release/agr
cargo test
```

The crate is `agent-reader`; the binary is `agr` (set via `[[bin]]` in
`Cargo.toml`), so the command stays short without claiming the taken `agr`
crate name.

## Continuous integration

[`.github/workflows/ci.yml`](.github/workflows/ci.yml) runs on every push to
`main` and every pull request:

- **test** — `cargo build --locked --all-targets`, `cargo test --locked
  --all-targets` and the doc tests, on Ubuntu and macOS.
- **coverage** — the same suite under
  [`cargo llvm-cov`](https://github.com/taiki-e/cargo-llvm-cov), which writes an
  `lcov.info` tracefile. The per-file table goes into the run's job summary, and
  both the tracefile and the table are attached as the `coverage` artifact. The
  build fails if total line coverage drops below 90%.

To reproduce the coverage run locally:

```
rustup component add llvm-tools-preview
cargo install cargo-llvm-cov --locked
cargo llvm-cov --lcov --output-path lcov.info    # the tracefile CI uploads
cargo llvm-cov --html                            # or a browsable report in
                                                 # target/llvm-cov/html/
```
