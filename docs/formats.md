# Formats

What `agr` knows how to read, what it reports for each, and the shape of the
items it hands back.

The table below is the full list; `agr --list-formats` prints the same names
from the binary. The two sections after it cover the cases where the naive
answer is measurably wrong — GitHub Actions logs and diffs.

## The format table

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
| `kotlin` | `.kt`, `.kts` | the `package` line as `module`, imports, `fun`, `class`/`object`, interfaces, enums, `typealias`. A type's members are not reported yet — see [design.md](design.md#thirteen-declaration-languages-one-scanner-shape) |
| `lua` | `.lua` | `function` and `local function` (dotted names kept whole), `local x = …` as `const` — or `import` when the value is a `require` call — and `module`/`require` lines |
| `r` | `.r`, `.R` | `library()`/`require()` calls, `name <- function(…)` as `function`, other assignments as `const` |
| `ruby` | `.rb` | top-level `def`s, classes, modules, and `require`/`require_relative`/`load`. A class or module body is one item, so its methods are not reported separately |
| `swift` | `.swift` | imports, `func`, classes, structs, enums, `protocol` as `interface`, `typealias`. A type's members are not reported, and modifiers (`public`, `@MainActor`) are not skipped — see [design.md](design.md#thirteen-declaration-languages-one-scanner-shape) |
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
