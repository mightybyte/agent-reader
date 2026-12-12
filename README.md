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
$ agr -s error ci.log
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
| `markdown` | `.md`, `.markdown`, `.mdx`, content | headings |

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
  -s, --min-severity <L>   info | warning | error
  -n, --max-items <N>      Cap items per file
  -x, --extract <SELECTOR> Print the exact bytes of matching item(s)
      --no-noise           Drop structural items (log sections, imports)
      --no-recursive       Do not descend into subdirectories
      --all-files          Include unknown extensions when walking
      --list-formats       Print formats and kinds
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

Outputs:

- `text` — the grouped report above.
- `json` — everything, for programmatic consumption.
- `labels` — `label<TAB>path:start-end`, one per line.
- `offsets` — `kind<TAB>start<TAB>end<TAB>label`, for direct slicing.

### Recipes

Errors only, from a 139 MB log (0.85s):

```
agr -s error -n 20 build.log
```

Every constructor in a repo's data types:

```
agr -k data,newtype --all-files src/ | grep constructors
```

Jump to the code behind the first error:

```
agr -s error -n 1 build.log -o labels   # -> label<TAB>path:start-end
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

### Real corpora

Beyond unit tests, the summarizers were run against real corpora:

- **3537 Haskell files** (servant, pureclaw, vtag, seal-harness, ...),
  84,005 items: every byte span in range, every label present in its own span,
  no overlapping spans.
- **200 real logs**, 541 items: every span starts at a line boundary and every
  reported line number points inside its span.
- **300 real Markdown files**, 382 items: every heading span contains its marker.
- **19,543 files across `~/code`** through `cargo run --example invariants`:
  zero TypeScript/JavaScript violations (377 remain, all pre-existing Markdown
  defects with empty labels — verified identical on unmodified `main`).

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
    haskell.rs    top-level declarations
    javascript.rs TypeScript / JavaScript declarations
    nix.rs        Nix attributes, let bindings, inherits and includes
    gha.rs        GitHub Actions run / job logs
    ci.rs         build + CI logs
    markdown.rs   heading outline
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
