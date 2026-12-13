# Agent Reader

[![CI](https://github.com/mightybyte/agent-reader/actions/workflows/ci.yml/badge.svg)](https://github.com/mightybyte/agent-reader/actions/workflows/ci.yml)

**See what is in a file before it costs you the whole file.**

Agent Reader is the drop-in replacement for a harness's `FILE_READ`: instead of
dumping a file into the context window, it returns the file's structure —
labelled items with exact line numbers and byte offsets — and lets the reader
jump straight to the part that matters.

The binary is `agr`. The point is not to describe a file; it is to make a file
navigable without loading it.

```
$ agr src/Servant/API/Verbs.hs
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
| `markdown` | `.md`, `.markdown`, `.mdx`, content | headings |
| `diff` | `.diff`, `.patch`, content | files, hunks, renames, mode changes, binary files |
| `json` | `.json`, `.jsonl`, `.ndjson`, content (a real parse) | top-level keys (JSON object), sampled array elements, or the key union across a JSONL file's first 100 records |
| `shell` | `.sh`, `.bash`, `.zsh`, `.ksh`, `.ash`, `.bats`, or a shell shebang | functions, `case` arms, the include block, top-level command runs, comment banners |

Detection is extension first, then content sniffing, so extension-less logs and
misnamed files still work.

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

`SummaryOptions::failures_only` is the library equivalent.

## Diffs and patches

A code review is a diff, and a diff is the one format here that is already
structured — so this is pattern matching, not scanning. One `file` item per
`diff --git` (or bare `---`/`+++` pair) labelled with the **path**, one `hunk`
item per `@@` block labelled with the **function context**, and rename, mode and
binary headers as items of their own.

```
$ agr review-729db8e..949aea4.diff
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

## Verification

### TypeScript / JavaScript against the fallback

Roadmap §4 asks for a comparison harness rather than an assertion, because an
assertion on a number fires on every improvement. `cargo run --release --example
compare -- -t javascript <dir>...` runs both summarizers over the same files and
prints the §4 metrics. On 2,156 real files from five repositories
(nanoclaw, opencode, codegraph, seal-harness, vtag):

| corpus | files | items | sections | R | boundary recall | boundary precision | IoU | label quality | junk rate |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| js | 57 | 725 | 557 | 0.77 | 0.33 | 0.42 | 0.39 | 0.98 | 0.13 |
| ts | 1,661 | 9,452 | 15,770 | 1.67 | 0.54 | 0.33 | 0.71 | 1.00 | 0.15 |
| tsx | 438 | 1,314 | 2,890 | 2.20 | 0.53 | 0.24 | 0.71 | 0.99 | 0.10 |
| **total** | **2,156** | **11,491** | **19,217** | **1.67** | **0.53** | **0.32** | **0.69** | **1.00** | **0.15** |

Read it the way §4 says to. **Label quality 1.00 against the fallback's ~0.0** is
the whole result: every custom label is an identifier, and the fallback's are
statement lines (`const ws = new URL(wsUrl);`). **IoU 0.69** says the regions are
roughly right but not identical — expected, since a method is grouped under its
class and an import block is one item where the fallback sees many paragraphs.
**Boundary recall 0.53 with IoU 0.69** is the calibration §4 records for Haskell
(0.40 / 0.85): boundary coincidence is a harsh metric and IoU is the fair one.
**R = 1.68** means the fallback emits more sections than there are declarations —
consistent with §3's measured 1.40 sections per TypeScript declaration, and the
reason `-k function` is a capability the fallback simply lacks.

The `js` row is the honest outlier: IoU 0.39 against `.ts`'s 0.71. The cause was
CommonJS wrapper functions — `(() => { … })()` and `var x = (function () { … })()`
— which the summarizer first treated as opaque, so a 622-line module reported
zero items. Both forms now have their bodies scanned, and the `.js` item count on
this corpus went from 700 to 725 with nothing else changed. What remains is
structural: a wrapper's contents are reported one level deeper than the
fallback's flat sections, so per-item IoU stays low even though the declarations
are all found. The narrower `~/code` sample (267 files, where the `.js` sources
are hand-written rather than generated) shows IoU 0.79 and R 1.54 — the same
range as `.ts`.

### Shell against the fallback

The shell summarizer's justification is grouping. Measured on **882 real scripts
from `~/code`** (6.2 MB), comparing each script's summary against the `text`
fallback on the same bytes:

| measure | `shell` | `text` fallback |
| --- | ---: | ---: |
| summary bytes / source bytes, all 882 files | **12.0%** | 18.3% |
| median, files containing a function (437) | **0.14** | 0.20 |
| items, all 882 files | **14,047** | 16,200 |

The item count is the weaker lens and is reported for honesty: it is 1.15×
better, not the ~6× the roadmap's "17 sections for 3 functions" implies. The
difference is that the fallback's sections and this summarizer's items are not
the same kind of thing — a `case` arm is an item, and a 12-line `if` block is
one item where the fallback emits several. Token cost is what the roadmap's
argument is actually about, and by that measure the summarizer is ahead on both
the whole corpus and the subset that has functions to find.

The masking is what makes it correct, and heredocs are the reason. 43% of real
scripts contain one, and in 574 of 853 the body holds a line a naive scanner
reads as structure. `tests/fixtures/shell/heredoc.sh` is that shape: three
heredoc bodies containing `#!/usr/bin/env python3`, `# not a shell comment`,
`def main() {`, `payload() { return 1 }` and `[section] { key = "value" }`.

```
$ agr -k function tests/fixtures/shell/heredoc.sh
tests/fixtures/shell/heredoc.sh (shell) 33 lines, 4 items
  banners=0  case_arms=0  functions=4  heredocs=3  include_groups=0  language=bash
  [4 function]

-- function
  5-7  log
  9-17  write_program
 19-24  write_config
 26-32  emit_report
```

Nothing from any body is reported, of any kind. The heredoc rules were checked
against real `bash` on darwin rather than from memory: a bare `EOF` ends a
`<<'EOF'` body and a `'EOF'` line does not; `<<-` strips leading **tabs** only, so
`  EOF` does not terminate it; a terminator with a trailing space terminates
nothing.

### Rust against the fallback

The issue's headline number is a detector-free metric: of column-0 lines that
open a brace block, how often does the summarizer begin an item there? Rust
scored **32.5%**, against 69–80% for C/C++/Go/Java/TypeScript, because one `impl`
body is one section starting at `impl Foo {` and nothing until the block ends.

Reproducing that metric on a different corpus does **not** show a gap, and it is
worth saying so plainly rather than quoting a number that flatters the change. On
700 real `.rs` files from `~/.cargo/registry`:

| | column-0 openers that begin an item | that begin or are covered by one |
| --- | ---: | ---: |
| `rust` | 28.1% | 85.7% |
| `text` fallback | 27.8% | 100% |

Both detectors agree because the denominator is dominated by lines that are not
declarations of any language: a bare `{`, a `use a::{` continuation, the tail of a
multi-line `-> Result<(), Error>` signature, and macro bodies (`bitflags! { … }`,
`cfg_if! { … }`) which hold tokens rather than items. The issue measured 781
hand-written files with a different regex; these are 4,000 crate-published ones.
The two numbers are not comparable, so this README does not claim 32.5% → X.

What *is* measurable is the structure the metric was a proxy for — the
`impl`-body collapse, isolated. For every `fn` the summarizer reports inside an
`impl`, does the fallback start a section at that line?

| | n | fallback starts a section at the same line |
| --- | ---: | ---: |
| `fn` inside an `impl` | 8,714 | **66.7%** |
| free `fn` | 5,624 | 41.3% |

A third of methods are invisible to the fallback as region starts. And on the
§4 harness (`cargo run --release --example compare -- -t rust <dir>`), 3,913
files:

| corpus | files | items | sections | R | boundary recall | boundary precision | IoU | label quality | junk rate |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| rs | 3,913 | 142,233 | 157,262 | 1.11 | 0.39 | 0.36 | 0.49 | 0.91 | 0.04 |

Label quality 0.91 is against the fallback's ~0.0 by construction — it labels a
region with its first line, which on a Rust file is usually a doc comment. The 9%
that are not bare names are `impl` labels on purpose: `fmt::Display for Error` is
what the issue asks for, and `Display` alone would be four indistinguishable items
in a file that impls it four times. R = 1.11 against the TypeScript 1.67 is
expected: Rust's top level is denser, so the fallback over-segments less.

The acceptance criterion is a file-level claim, so here it is file-level. On
`serde_json/src/error.rs` (557 lines) the fallback reports **79 sections** and
cannot name a single method of the first `impl`:

```
-- section
   3-13  use crate::io;
  15-22  This type represents all possible errors that can occur when serializing or
  24-25  Alias for a `Result` with the error type `serde_json::Error`.
  27-28  impl Error {
  29  / (x3)
  30-34  Characters in the first line of the input (before the first newline
-- heading
  36-37  One-based column number at which the error was detected.
```

`agr` on the same bytes reports **43 items**, with every method of that `impl` its
own item one level in:

```
-- impl
  27-164  Error
-- function
    28-34  line
    36-46  column
    48-84  classify
    86-90  is_io
    92-96  is_syntax
    98-105  is_data
   107-114  is_eof
   116-163  io_error_kind
-- enum
 166-187  Category
-- impl
 189-230  From<Error> for io::Error
```

That is the criterion met, and it is what makes `-k function`, `-x classify` and
`-n 5` mean something on a Rust file at all.

### Python against the fallback

`cargo run --release --example compare -- -t python <dir>...`. On the 2,762
Python files in `~/code` (vendored directories excluded):

| corpus | files | items | sections | R | boundary recall | boundary precision | IoU | label quality | junk rate |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| py | 2,762 | 31,817 | 116,589 | 3.66 | 0.83 | 0.23 | 0.78 | 1.00 | 0.04 |

Label quality 1.00 against the fallback's ~0.0 is the same result as
TypeScript's, for the same reason: the fallback labels a region
`def fold_diacritics(text: str) -> str:` and the summarizer labels it
`fold_diacritics`. The interesting number here is **boundary recall 0.83 with
IoU 0.78** — the highest of any language, and predicted in advance.
`docs/roadmap.md` §3 measured that 87.5% of top-level Python `def`/`class`
statements already begin a fallback section with no Python-specific code at all,
because a Python module's top level is a flat sequence of column-0 statements
with no nesting to collapse. So Python is the case where the fallback's grouping
is nearly right and only its *naming* is wrong, which is precisely why it was
chosen as the harness's validation case: if the machinery could not separate a
real summarizer from the fallback here, it was broken. It can.

**R = 3.66** is the number to read with care. It means the fallback emits about
three and a half sections per definition — over-segmenting inside bodies while
starting in the right place — not that it misses definitions. That is the
"labels and kinds, not grouping" finding stated as a measurement.

Two masking rules, and both were found by a real file rather than by reasoning:

- **A decorator run belongs to the definition that follows it.** `-x
  SessionConfig` returns text beginning at `@dataclass(frozen=True)`, because a
  decorated class extracted without its decorator is not a definition that runs.
- **A column-0 line inside a multi-line string is not a dedent.** A docstring or
  SQL blob whose text sits at column 0 looks like the end of every enclosing
  block; before the block scan learned to jump multi-line literals whole,
  `return """\ndef fake(): pass\n"""` inside a method ejected that method from
  its class. `tests/fixtures/python/masking.py` is the regression test.

### The docstrings

A Python module's docstring is the file describing itself, so it is the one item
worth reporting before anything else — and it is also a string literal, which is
why the masker blanks it and it did not become an item on its own. It is a `doc`
item now, for the module and for each class:

```
$ agr -k doc -o labels tests/fixtures/python/service.py
Service discovery for the agent session transport.  tests/…/service.py:2-13
Configuration for one session.                      tests/…/service.py:40-43
```

The detection follows Python's own rule rather than guessing from prose, and the
rule is **"the first statement of a module or class body is a string literal"**.
That is the whole distinction between a docstring and the hundreds of other
strings in a real file, and it is why the check lives in the summarizer rather
than in the masker: the masker scans bytes without knowing whether it is inside a
bracket, so a dict value and a docstring look identical there. The summarizer
knows where logical lines begin, so a literal at a statement position is a
docstring by construction.

Measured on the 2,762-file corpus: **3,420 `doc` items, zero false positives.**
Every one is preceded by nothing but trivia (2,309), a class header (926), a
`from __future__` import (1), or a class header continued over several lines (1).
None is preceded by code, which is the failure mode that would turn the kind into
noise.

Two details worth stating because both are easy to get wrong:

- **The label is the summary line, not the literal.** A 40-line docstring would
  otherwise put 40 lines into every report and every `-o labels` record. The
  first non-empty line after the opening quotes is the convention every Python
  codebase already uses.
- **The prefix is part of the delimiter.** `r"""Raw."""` labelled itself
  `r"""Raw.` until the prefix characters were stripped along with the quotes.

A bare string *statement* that is not first — a SQL blob assigned to nothing — is
not a docstring, and neither is a function's docstring: the function is already an
item, and its documentation is not structure of the module.

### JSON against the fallback

The same §4 harness, on 1,199 real `.json` files from `~/code` (the whole JSON
surface under that tree under 2 MB, node_modules excluded):

| corpus | files | items | sections | R | boundary recall | boundary precision | IoU | label quality | junk rate |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| json | 1,199 | 8,354 | 1,199 | 0.14 | 0.01 | 0.05 | 0.13 | 0.89 | 0.95 |

The headline is the one that matters here and it is not a ratio: **8,354 items
from 1,199 files where the fallback produces 1,199 sections** — exactly one item
per file, the failure the issue names.

The other columns are honest and unpromising, so read them with the split that
causes them. 57 of those files are *minified* — tens of keys on one line — and
they are 16% of the items:

| corpus | files | items | sections | R | boundary recall | boundary precision | IoU | label quality | junk rate |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| minified | 57 | 605 | 57 | 0.09 | 0.08 | 0.84 | 0.08 | 0.48 | 0.16 |
| pretty-printed | 1,142 | 7,749 | 1,142 | 0.15 | 0.00 | 0.01 | 0.14 | 0.92 | 0.99 |

For minified files the fallback is *right* on the boundaries — `boundary
precision 0.84` — because one section really is one file. For pretty-printed
files it is wrong on all of them (`precision 0.01`) and right on none of the
items' starts (`recall 0.00`), which is the whole argument for the summarizer.
`IoU 0.14` is low and is not a defect: a 96-key object gives 96 small spans
inside the one big section, so every per-item IoU is small by construction. The
metric is a sanity check across formats, not a target for a format whose items
nest inside one region.

### Real corpora

Beyond unit tests, the summarizers were run against real corpora:

- **3537 Haskell files** (servant, pureclaw, vtag, seal-harness, ...),
  84,005 items: every byte span in range, every label present in its own span,
  no overlapping spans.
- **200 real logs**, 541 items: every span starts at a line boundary and every
  reported line number points inside its span.
- **300 real Markdown files**, 382 items: every heading span contains its marker.
- **2,762 real Python files**, 31,817 items: zero violations of any span
  invariant — every span in range, starting on its own line, nested or disjoint
  from every other, with no whitespace-only gap between items.
- **1,199 real `.json` files** from `~/code`, 43 of them minified, through
  `cargo run --release --example invariants`: zero span violations. The checker
  reported 558 before two defects were fixed, so it is not vacuous — an item's
  span that stopped at its value's last byte left the separator comma owned by
  nothing, and a JSONL record's leading `{` was unowned for the same reason.
- **19,543 files across `~/code`** through `cargo run --example invariants`:
  zero TypeScript/JavaScript violations (377 remain, all pre-existing Markdown
  defects with empty labels — verified identical on unmodified `main`).
- **3,913 Rust files** from `~/.cargo/registry`, plus `src`, `tests` and two
  real repositories: **zero** span-invariant violations.
- **436 hostile and byte-mutated `.rs` inputs**: no panics, no non-zero exits,
  and **zero** span-invariant violations. Getting there found a real bug rather
  than fuzz-only noise: the mask is built from the *decoded* text, which is longer
  than the file whenever the file is not valid UTF-8, so every offset after the
  first bad byte drifted and a span could exceed the file or stop short of the
  line it reported. Spans are now clamped to the byte length, widened to cover
  the last line they claim, dropped when they would straddle a sibling, and the
  whitespace gap a drop leaves behind is closed. Before: 906 findings.
- **19,548 files across `~/code`** after Python landed: **39** remaining
  violations, all Markdown, all empty labels on `.cmake`/`.config`/`.yml` files
  that content sniffing claims for Markdown. The count fell from 377 to 39 with
  nothing to do with Markdown: **338 of those violations were `.py` files being
  misdetected as Markdown** by the `#`-comment heuristic, and the `python`
  summarizer now claims them by extension before sniffing runs.

- **43,257 real Nix files** (the nixpkgs tree from `/nix/store`, plus other
  flakes), 4.46 M lines, through `cargo run --example invariants`: zero span
  violations. Bugs that run caught, all now covered by tests: an empty quoted
  name (`"" = { … };`) produced an unselectable empty label; a comment between
  two arguments put a newline in a signature label; `pkgs ? import nixpkgs { … }`
  put a multi-line default value there too; and
  `callPackage (import ./common-meson.nix ({ inherit lib; } // args)) { … }` put
  an include and an `inherit` on one line whose line-aligned spans partially
  overlapped.

Extraction was verified byte-identical to `sed -n 'A,Bp'` on unicode files, and
constructor extraction was verified independently: across 5305 real `data`/
`newtype` declarations, every reported constructor appears in its own
declaration body and no deriving class is ever reported.

Bugs these runs caught, all now covered by regression tests:

- `{-# SOURCE #-}` inside an import and `{-# UNPACK #-}` on a record field were
  reported as top-level pragmas.
- `{-# OVERLAPPABLE #-}` between `instance` and its head produced an item
  overlapping the instance's span.
- katip's escaped quotes (`"\"msg\""`) and `\8212` codepoint escapes leaked
  through into labels.
- A git commit message quoting a compiler error was reported as a build error.
- ANSI-colored test output produced zero items.
- Constructor lists included field types and deriving classes
  (`Text, Maybe, Eq, Show`) because every capitalised token looked like a
  constructor.
- GitHub Actions detection matched `JOB LOG:` and `Repository`/`Workflow` as
  *substrings*, so a 548k-line service log whose shell script echoes those
  strings was misdetected as a CI run. Now every marker is anchored to a line
  start — the same anchoring principle that fixed the quoted-`[Error]` bug.

Bugs the TypeScript corpus runs caught:

- A method's return type can *contain* an object type literal —
  `getCallers(id: string): Array<{ node: Node }> {` — and reading the first `{`
  as the body gave a span that ended seven bytes into the signature. The
  angle-bracket depth is now tracked.
- A whole module wrapped in `(() => { … })()` summarised to zero items, because
  the statement was opaque. Wrapper bodies are now scanned, including the
  `var x = (function () { … })()` form, which reports the binding *and* its
  contents. An arrow function that is never invoked — a React component — is
  still one item.
- A statement's span stopped at its `;`, leaving a trailing `// comment` owned by
  neither it nor the next item. A span now runs to the end of its line, and
  starts at the beginning of it, so the two are contiguous.
- `export default { a: 1 }` was labelled with its own first property, because
  `export default` was not distinguished from `export { … }`.
- `-k step` and `-k job` exited 2 for kinds the Actions summarizers emit. Three
  hand-maintained kind lists are now one (`ItemKind::ALL`).

Bugs the Rust corpus runs caught:

- A Rust string may span lines, and cutting one at the newline broke the bracket
  count for everything after it.
- `unsafe extern "C" { … }` was scanned as module structure: `unsafe` was
  consumed as a modifier, so the FFI block's `{` became the "next item" and every
  `fn` inside it a top-level declaration. Found on
  `getrandom/src/backends/wasi_p1.rs`.
- Resynchronising out of an unterminated string on the *first* column-0
  declaration truncated strings whose content is Rust source — which is most of
  a test file. The resync point is now used only when the literal never closes.
- `impl Cast<T, T::Type> for Projection<Client, F, { ID }>` has a brace *group*
  inside its generic header, and reading it as the body ended the span mid
  signature. The terminator scan now counts angles.

Bugs the Python fixtures caught:

- A `def`'s span stopped at the header, so `-x` returned a signature with no
  body. Item spans now cover the indented block, bounded by the first line at or
  below the header's own indentation.
- A multi-line string closing inside a method left its last line outside every
  item, because the block scan skipped the literal whole. The literal's opening
  line and its closing line are both content, and the span now covers them.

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
  lang/
    diff.rs       unified diff / patch: files and hunks
    haskell.rs    top-level declarations
    javascript.rs TypeScript / JavaScript declarations
    nix.rs        Nix attributes, let bindings, inherits and includes
    python.rs     Python declarations
    rust.rs       Rust items, with fns nested under their impl
    gha.rs        GitHub Actions run / job logs
    ci.rs         build + CI logs
    markdown.rs   heading outline
    shell.rs      functions, case arms, includes, command runs, banners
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
