# Design notes

Why the code is shaped the way it is: the decisions that look arbitrary until
the alternative is measured, and the traps each one exists to avoid.

Every number here was measured on real corpora. [`verification.md`](verification.md)
holds the record.

## Byte offsets are the primitive; lines are derived

`Source` indexes line starts once. Everything else — line numbers, line ranges,
spans — is computed from byte offsets. There is one source of truth, so line
numbers and byte ranges can never disagree.

## Tolerant scanning, not parsing

The Haskell summarizer is a layout-aware line scanner, not a parser. GHC's own
parser needs a package environment and rejects partial files — exactly when a
summary is most useful. A scanner answers for every input, including files
mid-edit and files that do not compile, and its offsets are exact because they
are read from the original bytes.

The trade-off is honest: this reports declarations, not semantics. It will not
tell you that `foo` calls `bar`.

## Markdown is summarized at a depth, not at a level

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

## HTML and CSS are cut by the same cost model as Markdown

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

## Masking before matching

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

## JSON is the one format that gets a parser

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

## Layout by column 1

Top-level declarations start at column 1 and run until the next column-1 line
that cannot continue them (`|`, `,`, `=`, `deriving`, `where`, ...). Working
from column-1 lines instead of indentation columns means a stray tab can never
mis-nest a declaration — the failure mode that makes naive indentation-based
scanners collapse on real code.

## Signatures fold into definitions

A type signature is not a separate item. `foo :: Int -> Int` followed by
`foo x = ...` becomes one item whose span covers both, with
`extras.signature = true`. That is what a reader wants: the type and the body
together. A signature with no definition (common in `.hsig` files and
mid-refactor) is still reported on its own.

## The import list is one item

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

## Deduplication with counts

A missing-import error in a shared header appears once per translation unit:
200 identical lines. Identical diagnostics are collapsed into one item with
`occurrences: 200`, `extras.files: 47`, and every repeat span preserved in
`repeats`. The count is more informative than the repetition, and nothing is
lost.

## Nix has no column-0 declaration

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

## `''…''` is not delimited by its own characters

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

## Severity beats prose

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

## ANSI escapes are stripped first

Colored output is the norm. An escape sequence between `FAIL` and a test name
defeats every pattern in the file. The matching copy of each line is stripped;
spans still come from the original bytes.

## Thirteen declaration languages, one scanner shape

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
choice, and it is recorded in [`verification.md`](verification.md)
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
