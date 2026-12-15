# Verification

How the summarizers were measured against the `text` fallback, the metrics,
the corpora, and the bugs the corpus runs found. `roadmap.md` §4 defines the
comparison harness and the metrics; this document records what it measured.

## TypeScript / JavaScript against the fallback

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

## Shell against the fallback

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
agr-summary: v1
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

## Rust against the fallback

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
The two numbers are not comparable, so this document does not claim 32.5% → X.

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

## Python against the fallback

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
[`roadmap.md`](roadmap.md) §3 measured that 87.5% of top-level Python `def`/`class`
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

## The docstrings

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

## JSON against the fallback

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

## Markdown outline depth

A Markdown summary is a *cut* through the document's heading tree, so how deep
that cut sits is a product decision, not a detail. The rule in place until now
took the shallowest heading level present. Measured on **7,029 Markdown files**
of 30+ lines from a developer's `~/code`, with fenced and setext headings
handled exactly as the scanner handles them:

| rule | one-item summary | largest section > ¼ of file | median items |
| --- | ---: | ---: | ---: |
| shallowest level present (previous) | 90.2% | 98.3% | 1 |
| descend to a fixed ≥3 items | 1.1% | 66.4% | 9 |
| descend while the largest section exceeds ½ the file | 1.1% | 55.3% | 10 |
| descend while the largest section exceeds ¼ the file | 1.1% | 23.6% | 14 |
| **minimise `largest_section + items`** (shipped) | **1.1%** | **25.7%** | **15** |

The first row is the defect: **nine documents in ten** summarized as one item,
which is the file's own title and nothing else. Most real Markdown has exactly
one `#`, so a rule anchored to the H1 cannot navigate it.

The fixed-threshold rules are close, but they take a threshold that has to be
justified separately and that fires identically on a 40-line file and a 4,000-line
one. The cost model needs no threshold: its two terms are the answer to one
question asked twice — what the reader is committed to after picking an item
(`largest_section`) and what the summary costs to pick from (`items`).

**Weights do not matter.** Sweeping the per-item cost over 0.5, 1, 1.5, 2 and 3
on the full corpus gives single-item rates of 5.3%, 5.3%, 5.3%, 6.1% and 6.3%
over *all* file sizes, and median outlines of 15, 15, 14, 13 and 12 items. The
choice of unit moves nothing, which is what makes 1.0 defensible rather than
arbitrary.

**There is no maximum item count, and a cap was measured out.** Refusing an
outline over 40 items and falling back to `text` was the first design. It fails
in both directions:

- Falling back *multiplies* the summary. `openclaw/docs/help/faq.md` (2,990
  lines) has a 194-item heading outline; the paragraph fallback produces **1,035**
  items. The guard meant to bound the length made it 5× worse.
- Every long outline is long because the document is dense in headings. Where a
  shorter cut exists it is much worse: `faq.md`'s best cut under 40 items is 22
  items leaving a **710-line** section, against 194 items leaving a 190-line
  section. Truncating at 40 would hide 154 real sections to save 154 lines of
  table of contents.

The cost model already bounds the tail, because `items` is one of its two terms:
a 16,800-line reference file with 783 headings is held at a 172-item outline,
where "descend until sections are small" drives it to 581. What remains long is
long for a reason.

After the change, the real binary over the same 7,039 files reports **0.1%**
single-item summaries, **0** empty summaries and a mean of 18.9 items per file.

## Real corpora

Beyond unit tests, the summarizers were run against real corpora:

- **3537 Haskell files** (servant, pureclaw, vtag, seal-harness, ...),
  84,005 items: every byte span in range, every label present in its own span,
  no overlapping spans.
- **200 real logs**, 541 items: every span starts at a line boundary and every
  reported line number points inside its span.
- **7,038 real Markdown files** through `cargo run --release --example
  invariants`: **zero** span-invariant violations. Before the empty-heading fix
  below, 39 files had items with empty labels — the count recorded further down
  this file, which is now cleared. The outline depth each of these files is
  summarized at was measured separately, on the 7,029 of them of 30+ lines; see
  [Markdown outline depth](#markdown-outline-depth).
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
