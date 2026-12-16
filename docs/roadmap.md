# Agent Reader — Product Roadmap

Status: draft for review
Author: Zoe
Date: 2026-12-12

---

## 1. The problem, in one number

`agr` knows four formats: `haskell`, `markdown`, `gha`, `ci-log`. Everything
else is this:

```
$ ./target/release/agr ~/code/forma        # a 76-file Rust repo
==> .../forma/AGENTS.md <==          # 36 files summarized
$ ./target/release/agr --all-files ~/code/forma 2>&1 >/dev/null | grep -c '\.rs'
0
```

Not one Rust file. `agr` walked a Rust repository and summarized its Markdown —
76 source files invisible, silently. The walker (`walk.rs:117`) keeps only
extensions `detect_by_path` recognizes, so a whole language disappears without
a diagnostic.

Measured against 4,819 real `FILE_READ` calls across 283 harness sessions:

| extension | reads | share | `agr` today |
| --- | ---: | ---: | --- |
| `.hs` | 1,426 | 29.6% | ✅ haskell |
| `.md` | 1,322 | 27.4% | ✅ markdown |
| `.tsx` | 747 | 15.5% | ❌ **unrecognized** |
| `.ts` | 680 | 14.1% | ❌ **unrecognized** |
| `.py` | 80 | 1.7% | ❌ unrecognized |
| `.diff` | 75 | 1.6% | ❌ unrecognized |
| `.json` | 54 | 1.1% | ❌ unrecognized |
| `.txt` | 54 | 1.1% | ⚠️ `ci-log`, 0 items on prose |
| `.rs` | 54 | 1.1% | ❌ unrecognized |
| `.sh` | 48 | 1.0% | ❌ unrecognized |
| `.nix` | 42 | 0.9% | ❌ unrecognized |
| `.css` | 38 | 0.8% | ❌ unrecognized |
| `.yml` | 24 | 0.5% | ❌ unrecognized |
| no extension | 51 | 1.1% | ❌ unrecognized |
| other | 175 | 3.6% | mostly ❌ |

**42% of reads land on a file `agr` cannot read at all** (100% − 29.6% Haskell
− 27.4% Markdown − 1.1% `.txt`, and `.txt` is counted as readable generously,
since prose yields zero items). The TypeScript family alone is 29.7% — larger
than Haskell, second only to Markdown, and 17× the next new language.

The tool's own pitch is "see what is in a file before it costs you the whole
file". A tool that declines to look at 42% of what it is pointed at is not
delivering on that sentence.

Note also the **1.1% of reads with no extension at all** — `Dockerfile`,
`Makefile`, `LICENSE`, `Cargo.lock`, plus the directory paths that leak into
`FILE_READ` calls. Today these are unrecognized by definition. The fallback is
the only thing that can ever cover them, which is a second, independent argument
for Phase 1.

## 2. Strategy

Three moves, in this order, and the order is load-bearing:

1. **A generic text fallback that never says "unrecognized".** Any *text* file,
   any language, gets a navigable summary. Binary files are detected and skipped
   (never interpreted); everything else is read. The fallback is not a degraded
   mode — it is the floor the tool stands on, and it is the only thing that can
   ever cover extensionless files like `Dockerfile` and `Makefile`.
2. **Custom summarizers, added one at a time, each justified by beating the
   fallback on a measured axis.** Not "because the language is popular". Seven of
   them: TS/JS, Python, Diff, Shell, JSON, Rust, Nix (§5).
3. **The fallback gets better as a side effect of step 2.** Each new
   summarizer is a labelled corpus. The fallback is tuned against it. Over time
   the gap between generic and custom narrows, which is what makes the next
   language cheaper to add.

Step 3 is the part that compounds, and it only works if the comparison is
mechanised. §4 defines it.

The strategic claim worth stating plainly: **a fallback is not a lesser
feature, and the measurements below show why.** Blank-line segmentation with an
indent base already starts a section at **87.5% of 23,713 top-level Python
`def`/`class` statements** with no Python-specific code at all (the cleanest,
detector-free measurement in this document). Custom Python support therefore
buys labels and item kinds — `kind=function`, label `_discover_venv` — far more
than it buys grouping. That reframes what custom support is for in every
language: it means a fallback that is merely correct at grouping is already most
of the value, and the per-language work is mostly about naming things
correctly.

## 3. Phases

### Phase 0 — Correctness debt (do first, it is small)

Three defects that will poison everything after them. All three are
demonstrated, not theoretical.

**0.1 — `--all-files` panics on binary input.**

```
thread 'main' panicked at src/summarize.rs:186:27:
byte index 8192 is not a char boundary; it is inside '' (bytes 8191..8194)
```

`let head: &str = &text[..text.len().min(8192)];` slices a `&str` by byte at a
fixed index. Any file whose 8,192nd byte falls inside a multi-byte sequence
takes the process down. `agr --all-files ~/code/forma` dies on a `.3mf`. Fix:
sniff on `&[u8]`, which is what the sniffing should have used all along — it is
asking a byte-level question, and going through `&str` is what forced the
slice in the first place.

**Scope decision: detect and skip, never interpret.** Summarizing binary
formats (`.png`, `.glb`, `.3mf`, ELF, SQLite) is explicitly out of scope. What
is in scope is not dying and not lying:

- A binary file named **explicitly** (`agr image.png`) is reported as
  `skipped: binary` on stderr with exit code 1 — it was asked for and could not
  be read, which is not the same as "read successfully and found nothing".
- A binary file found by **walking** a directory is skipped silently (counted in
  `--output json` as a skipped entry with a reason), because `agr dir/` must not
  turn into a wall of diagnostics about `.DS_Store`.
- `--type text` on a binary file stays an error, not a lossy guess: the format
  is explicitly forced and cannot be honoured.

This makes Phase 0.1's fix the same rule as 0.3's walk filter — one
text-plausibility predicate, two call sites.

**0.2 — Zero items is not an error.**

```
$ agr /tmp/note.txt
/tmp/note.txt (ci-log) 6 lines, 0 items
  errors=0  failures=0  log_kind=generic ...
exit=0
```

A prose `.txt` is detected as `ci-log` and produces nothing, with exit 0 — a
confident, well-formed, empty answer. That is the worst failure shape the tool
has: indistinguishable from "this file has no structure". Phase 1 removes the
case, but the diagnostic must also exist: a summary with zero items SHOULD say
so on stderr and note it in metadata, so the caller never mistakes emptiness
for success.

**0.3 — The walker hides whole languages.** `walk.rs:117` filters on
`detect_by_path`, so unrecognized extensions are skipped. Phase 1 makes this
moot by giving every *text* file a format, but the *binary* question moves
rather than disappears: once every extension has a fallback, `agr dir/` would
walk `.png` and `.glb`. The predicate in 0.1 fixes it: walk a file iff it is
plausibly text (no NUL in the first 8 KB, mostly-valid UTF-8). Same function,
second call site.

Validated on the real corpus before proposing it: of 44,045 files, the check
classifies 96.0% as text, 3.5% as binary and 0.5% as empty; the only false
negative in 15 code extensions is **1 file in 11,325** (`.ts`, 0.01%), and no
image or archive (`.png .jpg .glb .3mf .woff2 .zip .mp4 .db`) is classified as
text. It also correctly rejects the `.3mf` that currently panics:

```
forma/assets/launch/02_titanium_bolt.3mf  —  175,928 bytes, NUL in first 8 KB, UTF-8 valid for 14 bytes
```

So the check is not a guess, and one rule closes both the panic (0.1) and the
walker (0.3).

### Phase 1 — Generic text fallback (the main event)

**Status: implemented** in `src/lang/text.rs`, format `text`. This section is kept
as the design record; the "what shipped" notes below record where measurement
overruled the plan.

**Shipped, measured on the real corpus:**

- `agr ~/code/forma` went from **36 files to 235** (all 76 `.rs` files found).
  Before, a Rust repository summarized as its Markdown and nothing else.
- `--all-files` no longer panics on binary input: `.3mf`, `.stl`, `.wasm` and
  `.png` report `skipped: binary` with exit 1 when named explicitly, and are
  skipped silently when walked.
- Span integrity on 798 files / 11,063 items: every span in range, starting at a
  line boundary, and properly nested. **0 problems.**
- Items per 100 lines: 1.6 (Nix) to 11.8 (shell, Python), against a ≤12.5 budget.

**Two findings that changed the design:**

1. **"A heading is followed by a blank line *or another heading*" was wrong.**
   In a code comment block every `#` line is followed by another `#` line, so
   that clause re-admits the entire block. The discriminator that actually works
   is *statement density*: the ratio of lines ending in `;`/`{`, beginning with a
   declaration keyword, or being a bare `}`, to all non-blank lines. Measured
   medians: **0.012 for Markdown, 0.562 for code.** Threshold at 0.20 keeps 86%
   of Markdown and misclassifies 0.8% of code.
2. **`const`/`let`/`var` are not declaration keywords.** They name values, and
   they are the most common line in a function body — including them decomposed
   a TypeScript function into one item per statement. A keyword qualifies only if
   it can be followed by a *block*.

`agr x.rs` must always work. Format `text`.

**What it must produce.** A list of sections, each with an exact byte span, a
label, and a `kind`. Never nothing (except an empty file).

**The signals, cheapest first.** Ranked by measured yield:

1. **Blank-line runs.** Universal: across 21,401 real code files the median is
   **12.2 blank-line runs per 100 lines**, and only **1.04%** of files fall
   below 2 per 100. This is the backbone, and it is present essentially
   everywhere.
2. **Indentation base.** The refinement that matters: a blank line is a
   boundary only when the *next* non-blank line's indent is ≤ the current
   section's base indent. Without it, a function's own internal blank lines
   split it into pieces; with it, they don't. Measured on 900 real files,
   median blank-line blocks per declaration: Python 2.87 → **1.00**, Go 2.38 →
   **1.28**, TypeScript 2.67 → **1.40**.

   Note the honest reading of those numbers. They were measured against a
   per-language regex, so they show the *direction and rough size* of the
   effect, not a precise score (§4 explains why the harness must use real
   summarizers instead). The one figure computed with no detector ambiguity at
   all: **87.5% of 23,713 top-level Python `def`/`class` statements begin a
   section** under the indent-base rule alone, with no Python-specific code.
   That is the rule earning its place.
3. **Declaration vocabulary.** A language-agnostic keyword set (`def`, `class`,
   `func`, `fn`, `function`, `impl`, `struct`, `enum`, `interface`, `trait`,
   `type`, `const`, `let`, `var`, `module`, `namespace`, `package`, `sub`,
   `record`, `union`, `protocol`, `extension`, `object`, `test`) used to
   *promote* a line to a section start and to *label* it. Measured 100%
   declaration-start recall on Python / Go / TypeScript fixtures, names
   available for 88–100% of promotions.
4. **Comment and prose detection.** A section whose head is a comment run gets
   `kind=comment` and the comment text as its label — that is how a fallback
   finds the `# ─── Component discovery ───` banners that real code actually
   uses to delimit.
5. **Format-specific cheap wins**, only where the extension is unambiguous and
   the structure is not the language's job:
   - `.diff`/`.patch`: `diff --git`, `--- `, `+++ `, `@@` → file/hunk items.
   - `.json`/`.jsonl`: top-level key scan on the indent floor (a 2,000-line JSON
     file currently yields **one** section — see Phase 6).
   - `.yml`/`.yaml`: top-level keys on the indent floor (median 5–7 per file).
   - `.csv`/`.tsv`: header + row count, sampled rows.
   These belong to the fallback because they are not language semantics — they
   are "a container with lines". **The consequence, stated plainly: Phase 1
   already delivers a usable summary for every one of the seven languages.** A
   `.diff` gets file and hunk items in Phase 1; Phases 4, 6 and 8 then *improve*
   it (better kinds, better labels, hunk line counts, sampled array elements)
   rather than adding the capability. That is the right shape for the plan: the
   fallback closes 100% of files early, and each language phase upgrades quality
   instead of unblocking a format.

**What it must not do.** Emit one item per line. A summary is a navigation aid;
a 2,000-item list is a worse file. Budget: **≤ 1 item per 8 lines** by default,
with `-n` as the escape hatch. Sections shorter than 2 lines are merged into
their neighbour unless they carry a declaration keyword.

**The known hard problem: declaration-nested blocks.** Blank-line segmentation
*under*-segments when declarations live inside a declaration body — Java
classes, Rust `impl` blocks, C++ namespaces.

I tried to quantify this as "sections per declaration" and it does not survive
scrutiny: the number moves 0.81 → 1.30 on the same 647 Rust files depending on
how strictly you define a declaration, and my first Nix measurement was 62×
because my *detector* was wrong, not the fallback. Publishing that table would
be publishing an artefact of my regex. The honest lesson is a design
constraint for §4: **the harness must not compare fallback output to a
hand-written regex**, it must compare it to a real summarizer's items.

What can be measured without any declaration detector at all: on column-0 lines
that open a brace block (the most language-agnostic declaration shape there is),
how often does the fallback start a *section* at that line?

| language | column-0 `{` openers that begin a section | n |
| --- | ---: | ---: |
| C++ | 79.5% | 8,382 |
| Java | 78.9% | 332 |
| Go | 75.9% | 9,591 |
| C | 69.6% | 1,511 |
| TypeScript | 68.4% | 66,575 |
| Python | 52.4% | 653 |
| **Rust** | **32.5%** | 7,610 |

That is the under-segmentation, quantified cleanly. Rust is the outlier by a
wide margin: two thirds of its column-0 block openers are *inside* a section
rather than at its start, which is exactly the `impl`-body collapse. The others
sit at 68–80%, which is a blank-line-segmentation ceiling, not a Rust-style
failure.

So the indent-stack question narrows: for most languages the fallback is within
20–30 points of a perfect section start, and only Rust is badly wrong. That
argues for keeping Phase 1's segmentation simple (blank lines + indent base)
and treating "nested block at a new indent level" as a **narrow Rust/Method-body
fix** rather than a general framework — decided on the harness, not by argument.

**Interface.** `format = "text"`, `metadata.low_confidence = "true"`, and a
`metadata.segmentation = "blank-lines+indent"` record naming the signals that
fired, so a caller can tell a 3-signal section from a blank-line guess.

### Phase 2 — TypeScript / JavaScript

`.ts .tsx .js .jsx .mjs .cjs` as one summarizer. **29.8% of all reads**, 13,948
files / 111 MB in `~/code`, and 5.2 MB actually read across the 300-session
sample. This is the single highest-value language by a factor of 17 over the
next one.

Items: `import` (grouped, `--no-noise` drops), `interface`, `type`, `enum`,
`class`, `function`, `method`, `const`, `export` re-exports, `namespace`,
`declare`. Masking handles `//`, `/* */`, strings, template literals (nested
`${}` tracking) and JSX text — the last is what makes TSX non-trivial and is
the reason a naive masker will mis-report JSX children as code.

Expected fallback comparison (indicative, regex-based — see §4): 1.40 sections
per declaration with 68.4% of column-0 block openers starting a section. Custom
support must beat that on **names and kinds**, so the acceptance test is: every item
label is a bare identifier, and `-k function` yields exactly the function
declarations. If it cannot clear that bar, delete the custom implementation and
keep the fallback.

**Landed.** Format name `javascript`; items as specified, plus `method` and
`export` as kinds of their own. The masker handles all four hazards
(comments/strings, nested template substitutions, JSX children, `/` and `<`
ambiguity). Two additions the measurement forced: wrapper functions
(`(() => { … })()` and `var x = (function () { … })()`) have their bodies
scanned, because that is where a whole CommonJS module lives; and a column-0
declaration resynchronises out of an unterminated JSX block, so a misidentified
element cannot blank the rest of the module.

The §4 harness is `cargo run --release --example compare -- -t javascript <dir>`.
Real baseline on 2,156 files from five repositories, custom against fallback:

| corpus | files | items | sections | R | boundary recall | boundary precision | IoU | label quality | junk rate |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| js | 57 | 725 | 557 | 0.77 | 0.33 | 0.42 | 0.39 | 0.98 | 0.13 |
| ts | 1,661 | 9,452 | 15,770 | 1.67 | 0.54 | 0.33 | 0.71 | 1.00 | 0.15 |
| tsx | 438 | 1,314 | 2,890 | 2.20 | 0.53 | 0.24 | 0.71 | 0.99 | 0.10 |
| **total** | **2,156** | **11,491** | **19,217** | **1.67** | **0.53** | **0.32** | **0.69** | **1.00** | **0.15** |

Label quality 1.00 against the fallback's ~0.0 is the acceptance criterion being
met: the fallback labels regions `const ws = new URL(wsUrl);` and the summarizer
labels them `ws`. R = 1.67 against the indicative 1.40 is the same direction as
the regex estimate and larger, which is expected — the fallback splits a class
body and an import block into one section per paragraph. Boundary recall 0.53
with IoU 0.69 is the calibration §4 records for Haskell (0.40 / 0.85), so the
harness is not chasing boundary agreement at IoU's expense. The `.js` IoU of
0.39 is the one genuine weakness and it is structural rather than lexical:
wrapper contents are reported one level deeper than the fallback's flat
sections. On the 267-file hand-written sample in `~/code` it is 0.79.

Span invariants hold on all 19,543 files of `~/code`
(`cargo run --example invariants`): zero TypeScript/JavaScript violations.

### Phase 3 — Python

**1.7% of reads, 2,758 files / 48 MB.** Ranked third on demand, but first on
"what does this teach us".

The fallback is already excellent on grouping — 87.5% of 23,713 top-level
`def`/`class` statements begin a section with zero Python-specific code (the
cleanest measurement in this document; see §3). So custom Python is *mostly*
labels and kinds — which makes it the ideal **validation case for the harness**.
If the machinery in §4 cannot distinguish a real Python summarizer from the
fallback, the machinery is broken, and we find out on the cheapest language
instead of on Rust.

Items: `def`, `async def`, `class`, decorated definitions (decorators are part
of the item's span — this is what a naive scanner gets wrong), module-level
`CONSTANT =`, `import`, `if __name__ == "__main__"`, nested methods.
Signatures fold into definitions exactly as the Haskell summarizer does.

Landed. See below.

### Phase 4 — Diff / patch

**1.6% of reads (75 of 4,819)** — and the on-disk count (153 files) is a
**worthless** proxy here, because diffs are generated per-review and never
stored. This is the clearest illustration of why read counts beat file counts:
75 reads at the measured 8.5 KB median is 634 KB of diff read in 300 sessions,
and none of it shows up as repo content.

Phase 1 already gives this format file and hunk items from `diff --git` / `@@`,
so Phase 4 is an upgrade, not an unlock. What the custom summarizer adds:
`kind=file` with the path as label (not the `diff --git a/… b/…` line), hunk
labels taken from the **function context** after `@@ … @@` rather than the
`@@` line itself, `+`/`-` line counts per hunk as `extras`, and rename/binary/
mode-change headers as their own items. On a 1,558-line review that is the
difference between "46.9 lines per unnamed section" and "9 files, 41 hunks, 3
of them touching tests".

Cheapest item on the list: the format is already structured, so this is pattern
matching, not scanning — roughly 150 lines.

**Landed.** Format name `diff`, in `src/lang/diff.rs`; items as specified, plus
`rename`, `mode` and `binary` as kinds of their own so a file with no hunks at all
is still legible. A `file` item's span covers its section, so its hunks nest inside
it and `-x path` returns the whole file's diff. Hunks carry `extras.at`, the
new-file range in git's notation (`45,7`), because a label is a name and a name is
not an address for `git log -L`.

The acceptance measurement, on the corpus of **190 real diff/patch files** under
`~/code` (120,867 lines):

| | diff | `text` fallback |
| --- | ---: | ---: |
| items | 2,811 (870 `file`, 1,648 `hunk`) | 1,896 |
| lines per item | **43.0** | 63.7 |
| lines per named unit | 73.3 per hunk | **66.6 per unnamed section** |

The third row is the honest reading: the fallback produces *fewer* items than
there are hunks, so it is not "more tokens for less information" here — it is
regions that are 66.6 lines long on average, labelled with whatever their first
line happened to be. The 1,495-line review file the numbers above describe is the
closest real analogue to the issue's 1,558-line example: **10 files, 40 hunks, 4
of them under `test/`**, against **44.0 lines per unnamed section** from the
fallback. The issue predicted 9 files / 41 hunks on its own file; that file is not
on this machine, so this is a comparable shape rather than the same measurement.

Correctness is checked against an independent count rather than against the parser
alone: across all 190 files the summarizer reports **1,648 hunk items for 1,648
`@@` lines** and **870 file items for 867 `diff --git` headers** (the 3 extra are
non-git patches that use a bare `---`/`+++` pair). `cargo run --example
invariants` over the same 190 files: **0 span violations**.

The hazards the issue names are each a test in `src/lang/diff.rs` and a case in
`tests/fixtures/diff/hostile.diff`: a `@@` context containing `@@`, `+++`/`---`
read as content, added lines containing `diff --git` or `@@`, `\ No newline at
end of file`, binary and mode-only diffs with no hunks, and a hunk body mentioning
`diff --git` in an added doc line. Hunk extents come from the header's own counts,
which is what makes that last one not start a new file.

`git format-patch` headers are deliberately not itemised — the `From:`/`Subject:`/
diffstat preamble is prose, and a `subject` kind would be an unfilterable item in
every patch's summary. Nothing is misparsed: `---` alone is the mail separator,
`--- ` with a trailing space is a file header, and a `--- a/x` pair quoted in a
commit message must be indented to survive mail transport.

### Phase 5 — Shell

**1.0% of reads, 852 files / 6 MB, median 160 lines.** Do not let the low read
share decide this: shell is the **worst fallback in the corpus**, and it is
worst in the direction that actively misleads. Measured across 837 real
scripts: median **17 sections for 3 top-level functions**, i.e. ~6×
over-segmented, because every blank line between statements is a boundary to a
rule that knows nothing about `if`/`case`/`while` nesting.

A summary that shatters a 160-line script into 17 unnamed fragments is worse
than no summary: it costs more tokens than the file and tells you less. That is
the argument for doing shell before Go (776 files, fallback already good) or
C/C++ (1,394 files, fallback fine).

Items: top-level `NAME() {` and `function NAME {`, `case` arms, top-level
command runs grouped between blank lines, `source`/`.` includes grouped like
imports (`--no-noise` drops), and comment banners (`# --- Platform detection ---`)
as section labels.

Masking is the real work, and it is not shared with any other format:

- **Heredocs (`<<EOF`, `<<-'EOF'`, `<< "EOF"`).** Present in **43% of scripts**,
  and in **574 of 853** the body contains a line that a naive scanner reads as
  structure — a line-start `#`, a brace, or something shaped like a declaration.
  Everything between the opener and the terminator is *data*: a `def foo():` or
  a `# comment` inside a heredoc must not become an item. Until the terminator
  is matched with its exact quoting/dash semantics (`<<-` allows leading tabs,
  `<<'EOF'` suppresses expansion but not termination), all parsing after it is
  wrong. This is the single highest-yield correctness rule in the shell
  summarizer.
- **Inline `#`.** A `#` is a comment only at a word start; `"$#args"`,
  `${x#prefix}`, `foo#bar` and `#!/usr/bin/env bash` are not. The Haskell masker's
  `--` handling has the same shape of trap (`-->` is an operator), so the
  approach carries over; the rule does not.
- **Quoting.** `'…'` is literal (no escapes, no expansions), `"…"` allows
  `$(…)` and backticks, and `$'…'` allows escapes. Command substitution nests
  and can contain braces, so a purely bracket-counting masker under- or
  over-shoots.
- **`case` arms** use `)` as a terminator, which naive brace/paren balancing
  reads as an unbalanced close.

Acceptance: on a script with a heredoc containing braces and `#`, `-k function`
must return exactly the real functions and nothing invented from the heredoc
body.

**Done.** Shipped as the `shell` format. The acceptance fixture is
`tests/fixtures/shell/heredoc.sh`, whose three heredoc bodies hold
`#!/usr/bin/env python3`, `# not a shell comment`, `def main() {`,
`payload() { return 1 }` and `[section] { key = "value" }`; `-k function` on it
returns the four real functions and nothing else, of any kind. The heredoc rules
were verified against real `bash`, not memory: a bare `EOF` ends a `<<'EOF'`
body (a `'EOF'` line does not), `<<-` strips leading **tabs** only, and a
terminator with a trailing space terminates nothing.

Measured on 882 real scripts from `~/code`: summary bytes are **12.0%** of source
against the fallback's 18.3%, and on the 437 scripts containing a function the
medians are 0.14 and 0.20. Item count improved 16,200 → 14,047, which is 1.15×
rather than the ~6× this section's "17 sections for 3 functions" figure suggests
— that figure counts fallback sections against functions, and an item here can be
a `case` arm or a 12-line `if` block. Token cost is the measure this section's
argument rests on, and the summarizer is ahead on it.

### Phase 6 — JSON / JSONL

**1.1% of reads, 2,067 files.** The 1,782 MB on disk is a red herring: 1,754 MB
of it is a single 1.6 GB capture file
(`pureclaw/capture-big-text-tabs-ticket.jsonl`), not a corpus property. Drop
that one file and JSON is 28 MB. So JSON is ranked here on *frequency* (1.1%)
and on how badly the fallback fails, not on bytes.

Phase 1's indent-floor key scan is a real improvement (a 2,000-line file goes
from **one** section to one per top-level key), which is why this is a Phase 6
upgrade rather than urgent. What the custom summarizer adds over that heuristic:

- **Correct key extraction on nested and array data**, where the indent floor
  lands inside an array element and the "key" is a bare `{`.
- **`metadata.shape`**: `object`, `array`, `jsonl`, `jsonl-unbounded`. This
  matters because the right summary depends on the answer — an object wants keys,
  an array of 10,000 elements wants sampling.
- **Sampling**: first, last and a count for large arrays, rather than 10,000
  items or one useless blob.
- **JSONL per-record fields**: a `.jsonl` is N independent documents; the
  indent-floor rule sees line 1 and stops. `metadata.records` plus the union of
  keys across the first 100 records is the useful answer.
- **`metadata.valid_json`**: a `.json` that does not parse is a *file with a
  syntax error*, and knowing that is worth more than the outline. Never an error
  — the item list is still reported.

Ranked above Rust because the fallback fails hard (one item for the whole file)
rather than merely suboptimally, and a JSON file is precisely the case where
dumping the file is most expensive and a key outline most useful.

**Status: done (#8).** `src/lang/json.rs`, detected by `.json`/`.jsonl`/`.ndjson`
and by content for extension-less files. All seven bullets above are implemented
as written.

What the implementation learned, worth recording because it changes the shape of
the answer rather than the wording:

- **A parser, not a scanner, and for a reason particular to this format.** The
  "tolerant scanning" argument that governs every other summarizer does not apply
  to a closed grammar, and the thing a scanner cannot produce is an exact byte
  span per key. `serde_json` would parse it all correctly but throws the offsets
  away, so the module carries a ~200-line recursive-descent parser and
  `tests/json.rs` checks every `valid_json` verdict against `serde_json`.
- **Phase 1's indent-floor scan does not, in fact, exist.** The issue and the
  paragraph above both say a 2,000-line JSON file "already" goes from one section
  to one per top-level key. Measured on unmodified `main`, it does not: a
  2,018-line object summarizes to **one** `text` section covering the whole file.
  The indent-floor rule for `.json` was planned in Phase 1 §5 but never landed,
  so this phase is an upgrade from nothing rather than from a heuristic. The
  bullets above are still the right description of *what* the summarizer adds;
  the "already improved" framing was optimistic.
- **Spans needed a format-specific rule.** Every other item's span covers its
  own last line, because that is what keeps separator bytes owned by something.
  In JSON, a JSONL record's fields and a minified object's keys share a line by
  construction, so no single span can cover it. Items now partition the line and
  `tests/properties.rs` P2 checks the group's coverage instead of each item's.

### Phase 7 — Rust

**1.1% of reads, 781 files / 13 MB.** Mighty's own stack, and the language
where the fallback's under-segmentation is worst of any language measured
(only 32.5% of column-0 block openers begin a section) and most visibly
wrong to the person reading the summary.

Items: `use`, `mod`, `struct`, `enum`, `trait`, `impl` (with the trait/type in
the label), `fn`, `type`, `const`, `static`, `macro_rules!`, attributes folded
into the following item, doc comments folded in. Masking: `//`, `/* */` (nested
— Rust allows it), raw strings `r#"…"#`, char literals, lifetimes vs char
literals (the `'a` ambiguity, same trap as Haskell primes).

**Landed.** Format name `rust`; items as specified, plus `mod` as a kind of its
own. `fn`s nest one level under their `impl` or `trait`, which is the whole
point: the `impl`-body collapse is what put Rust at 32.5%. The masker handles
all three hazards (nested block comments, raw strings by hash count, the `'a`
lifetime/char-literal ambiguity). Two additions the corpus forced:
`unsafe extern "C" { … }` and macro bodies (`thread_local! { … }`,
`bitflags! { … }`) are *skipped* rather than scanned, because their contents are
tokens and not module items; and a Rust string may span lines, so an
unterminated one resynchronises at the first column-0 declaration *only when it
never closes* — making that a stop condition truncated strings whose content is
Rust source, which is most of a test file.

The §4 harness is `cargo run --release --example compare -- -t rust <dir>`.
Real baseline on 3,913 files from `~/.cargo/registry`:

| corpus | files | items | sections | R | boundary recall | boundary precision | IoU | label quality | junk rate |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| rs | 3,913 | 142,233 | 157,262 | 1.11 | 0.39 | 0.36 | 0.49 | 0.91 | 0.04 |

Label quality 0.91 against the fallback's ~0.0 is the acceptance shape; the 9%
that are not bare names are `impl` labels carrying a trait and a type, which §3
asks for by name. R = 1.11 against TypeScript's 1.67 is expected rather than a
weakness: Rust's top level is denser, so the fallback over-segments less.

**The §3 column-0 metric does not reproduce.** §3 put Rust at 32.5% of column-0
brace openers beginning a section. On these 700 files the same detector gives
28.1% for `rust` and 27.8% for the fallback — no gap — because the denominator is
dominated by lines that are not declarations: a bare `{`, a `use a::{`
continuation, the tail of a multi-line `-> Result<(), Error>` signature, and
macro bodies. §3 measured 781 hand-written files with a different regex, so the
two numbers are not comparable and this document does not claim 32.5% → X.

The structure that metric was a proxy for *is* measurable, and it moves. For
every `fn` reported inside an `impl`, does the fallback start a section at the
same line?

| | n | fallback starts a section there |
| --- | ---: | ---: |
| `fn` inside an `impl` | 8,714 | **66.7%** |
| free `fn` | 5,624 | 41.3% |

A third of methods are not region starts for the fallback. Span invariants hold
on all 3,913 files (`cargo run --example invariants`): zero Rust violations.
Coverage: `lang/rust.rs` 93.3%, `scan.rs` 91.6%, total 92.8%.

Fuzzing (436 hostile and byte-mutated `.rs` inputs) found one real defect rather
than fuzz-only noise: the mask is built from the *decoded* text, which is longer
than the file when the file is not valid UTF-8, so every offset after the first
bad byte drifted. Spans can now be clamped, widened to cover their last line,
and reconciled so no two items straddle each other. 906 invariant findings
before, zero after — which is the state a summarizer pointed at files mid-edit
should be in.

### Phase 8 — Nix

**0.9% of reads, 282 files / 3 MB, median 96 lines.** Small volume, but the
sharpest structural mismatch in the corpus: Nix has no column-0 declarations at
all. Measured across 279 files, the median file has **6 attributes at its
shallowest indent and 1 `let` block**, and **0 files have a usable column-0
attribute**. Blank-line segmentation plus an indent base therefore cannot see
Nix's structure even in principle — it segments on incidental blank lines inside
attribute values.

The shapes to summarize (from real `flake.nix` / NixOS modules in this corpus):

```
{                                    # file-level argument set
  description = "…";                 # attribute at the attrset's indent
  inputs.nixpkgs.url = "github:…";   # dotted attribute path
  outputs = { self, … }:             # attribute whose value is a function
    let … in { … };                  # let-bound locals, then an attrset
}
```

Items: attributes at the **shallowest attribute indent** (not column 0), dotted
paths (`inputs.nixpkgs.url`) flattened into the label, `let` bindings as children
of the attribute that owns them, `{ … }:` argument sets as a signature folded
into the following item (the same fold rule the Haskell summarizer uses for type
signatures), `inherit` lines grouped, and `import ./x.nix` as an include.

Masking: `#` line and block comments (`/* */`), `''…''` multi-line strings,
and attribute names quoted with `"`.

The genuinely Nix-specific trap is `''…''`: inside it, `''${` is an **escaped**
`${` and `'''` is an escaped `'`, so a scanner that treats `''` as a plain
delimiter will end the string early on the first escaped quote and then read
shell script text as Nix code. This is not hypothetical — it is in this corpus.
97 of 294 `.nix` files use `''` strings, and `seal-harness/flake.nix` has a
`''…''` `installPhase` containing `#`-commented shell:

```
installPhase = ''
  runHook preInstall
  # Sentinel read by Seal.Gateway.Embedded.distManifest: identifies
  # which UI build is baked into a binary. …
  ( cd $out && find . -type f … | xargs -0 sha256sum > .seal-manifest )
'';
```

Every `#` there is string content, not a comment. Get `''` handling wrong and the
`installPhase` item dissolves into garbage — in the flake this org actually
builds with.

Acceptance: on `flake.nix`, the items are the top-level attributes
(`description`, `inputs.*`, `outputs`, `packages`, `devShells`), not blank-line
fragments of their bodies; and `-k attr outputs` extracts the full `outputs`
value including its nested `let`.

**Status: done.** `src/lang/nix.rs` + `Mask::nix` in `src/scan.rs`.

Two things the measurements changed from the plan above:

- **"Shallowest attribute indent" is the outermost attribute *set*.** Measuring a
  column would be a second guess on top of the first: two siblings written at
  different indents (`{ a = 1;\n    b = 2; }`) are siblings either way, and the
  set boundary is exact. The indent was a proxy for the set.
- **The body is an expression, not a literal set.** The measured shape is not
  `outputs = { … };` so much as `{ args }: stdenv.mkDerivation { … }`. Handling
  only a literal body left **77.3% of 43,257 real `.nix` files with a signature
  and nothing else**; reporting the first attribute set the body expression
  produces took that to **3.8%**, with density inside the ≤12.5 budget at 9.1
  items per 100 lines (median 10.2).

One level of a nested set is flattened (`inputs = { nixpkgs.url = …; }` yields
`inputs.nixpkgs.url` as well as `inputs`), because both names are in the
specification. A set reached through a function or a `let` is a produced value
rather than a deeper path, so its attributes keep their own names —
`packages.default`, not `outputs.packages.default`.

### Phase 9+ — the rest, in this order

**Landed.** Thirteen formats in one pass: `java`, `c`, `cpp`, `csharp`, `sql`,
`php`, `go`, `kotlin`, `lua`, `r`, `ruby`, `swift`, `dart`. The rank in §5 was a
*read-frequency* rank, and read frequency would not have put thirteen languages
in one change. What actually made it cheap is that nine of them are the same
scanner with different keywords (they share the `c_family` masker in
`src/scan.rs`), so the marginal cost after the first is a table of keywords and
the item kind each construct maps onto — not a new technique. Only four needed
something of their own: Go's implicit statement terminators, SQL's
statement-ended-by-`;` model, Lua's and R's "a declaration is an assignment of a
function", and Ruby's `end`-delimited blocks.

This row was the one that said "later" and stayed later the longest: **CSS and
HTML** were deferred here on read frequency, and they landed separately, as a
*containment-tree* problem rather than a declaration one — the same shape as
Markdown, which is why all three share `src/lang/adaptive.rs`. Read frequency
ranked them last and they were still worth doing; that is the argument for
keeping the fallback as the floor rather than as the plan.

The one prediction that held: **Go was the lowest-value summarizer on the list**,
and it still is. Its fallback already starts sections at 75.9% of column-0 block
openers, and measured now on 712 files the custom summarizer scores IoU 0.92 with
R = 1.23 — the best-behaved row of the thirteen, and the one where the summary
most nearly repeats what the fallback already said.

**YAML landed** after a format survey reversed this table's reasoning. The row
above ranked it "still later" on read frequency (0.5%, 649 files) and on the
belief that a top-level-key scan belonged in the fallback. Measurement said
otherwise on both counts:

- **It is the most-used format the tool did not have.** A 10k-repository study
  puts `.yml` in **84.1% of repositories** — third most common extension overall
  and the first that is not Markdown. The local read share is deflated by this
  corpus being Haskell-heavy (`.hs` is 32.9% of reads here).
- **The fallback was not merely weak on it; it was wrong.** Of 376 real YAML
  files, **44 (11.7%) were summarised as Markdown or HTML** — `#` comments read
  as headings, values read as HTML elements — and 12% collapsed to one item. A
  CI workflow reported as a web page with `div#swagger-ui` items is the
  confident-wrong-answer shape the tool exists to remove.

So it did not belong in the fallback: the fallback cannot skip block scalars, and
that one rule is the difference between reading a workflow and inventing a web
page. See `src/lang/yaml.rs` for the design and the measured density rule.

Still deferred, on the same reasoning:

| lang | reads | files | why still later |
| --- | ---: | ---: | --- |
| TOML | 0.3% | 141 | section headers `[a.b]` — trivial, *and the fallback already gets it right*: `[build-system]`, `[project]`, `[tool.pytest.ini_options]` each come out as their own labelled item |

TOML is now the only deferred format, and the survey's conclusion is that it
should stay that way: it is the one case where measurement *confirmed* the
fallback rather than overturning it, so a `toml` summarizer would buy item kinds
and little else.

## 4. The comparison harness — the thing that compounds

Mighty's asks for this, and it is the highest-leverage piece in the plan: every
new summarizer produces labelled data, so the fallback should be measured
against a growing reference set and tuned until the gap closes.

**`agr --compare <path>`** (or a `tests/compare.rs` binary — a dev tool, not a
user flag, so the CLI stays a CLI):

For each file, run both the custom summarizer and the fallback, align sections
to items, and report per corpus:

| metric | definition | what a bad value means |
| --- | --- | --- |
| **count ratio R** | `sections / items` | R≫1 noise; R≪1 merged declarations |
| **boundary recall** | item starts that coincide with a section start | the fallback starts sections where the language doesn't |
| **boundary precision** | section starts near an item start | the fallback misses real declarations |
| **IoU** | per item, best-overlapping section's intersection/union, averaged | the sections *are* the wrong regions |
| **label quality** | fraction of labels that are identifiers, not punctuation or prose | items named `}` |
| **junk rate** | sections whose head line is punctuation-only | the classic indentation-scanner failure |

Baselines already measured, to be encoded as the harness's first assertions:

- Haskell (custom vs fallback, 199 files): **R = 1.33, IoU = 0.85, boundary
  recall 0.40, precision 0.47.** IoU 0.85 with boundary agreement 0.40 is the
  right calibration: boundary coincidence is a harsh metric (Haskell items fold
  signatures into definitions; blocks don't), so IoU is the fair one and the
  harness must not chase boundary recall to IoU's detriment.
- **Only one custom-vs-fallback baseline exists today**, and it is Haskell,
  because Haskell is the only language with both a real summarizer *and* a
  meaningful corpus. Every other ratio in this document (the Python / Go / TS
  rows in §3) was the fallback measured against a **hand-written regex**
  standing in for a summarizer. Those are indicative only. They must not become
  assertions, because they measure the regex: on Rust the same measurement
  moves 0.81 → 1.30 depending on how strict the declaration pattern is.

  This is the harness's first job, before it tunes anything: for each language,
  establish a **real** baseline by landing the summarizer, then record
  custom-vs-fallback. Until then, the only trustworthy language-level claims in
  this document are the detector-free ones — read counts (§1), file sizes (§5),
  and column-0 block-opener hit rates (§3).

**Regression discipline.** The harness output is a checked-in table, not a test
assertion on exact numbers — an assertion on R=1.33 would fire on every
improvement. Assert on *direction*: adding a fallback rule must not worsen
median IoU on any corpus by more than 0.02. That is the guard that makes "evolve
the fallback over time" safe.

**Corpora.** `~/code` is 43,886 files and is already the fixture: 3,571 Haskell,
7,154 Markdown, 781 Rust, 776 Go, 2,758 Python, 13,948 TS/JS. Snapshot the file
*list* (not the files) into `tests/corpora/*.txt` so runs are reproducible on a
machine that has the same repos checked out, and skip silently when a path is
missing.

## 5. The languages, ranked

Seven new summarizers, on top of the two that exist (`haskell`, `markdown`).

| # | language | reads | files | fallback today | why this rank |
| --- | --- | ---: | ---: | --- | --- |
| 1 | **TypeScript / JavaScript** | 29.7% | 13,948 | 68.4% section-start | Uncontested. Larger than Haskell. 17× the next candidate; 5.2 MB actually read vs 0.7 MB for Python. |
| 2 | **Python** | 1.7% | 2,758 | 87.5% section-start | Fallback grouping is already strong, so this is the harness's validation case: it isolates "labels and kinds" from "grouping". 2,758 files makes it cheap to justify. |
| 3 | **Diff / patch** | 1.6% | 153* | 46.9 lines/section | Fallback is useless, implementation is ~150 lines, and *every* code review reads one. *On-disk count is meaningless — they are generated. |
| 4 | **Shell** | 1.0% | 852 | ~6× over-segmented | The worst fallback in the corpus. 17 sections for 3 functions in the median script — more tokens than the file, less information. |
| 5 | **JSON / JSONL** | 1.1% | 2,067 | 1 section/file | Fallback fails hard (one item for the whole file), not softly — no partial credit to lose. |
| 6 | **Rust** | 1.1% | 781 | 32.5% section-start | Mighty's stack; the worst *under*-segmentation measured (only a third of block openers start a section), and the most visible failure to the person using it. |
| 7 | **Nix** | 0.9% | 282 | 0 attributes found | No column-0 declarations at all, so blank-line segmentation cannot see Nix's structure even in principle. Sharpest structural mismatch; smallest volume. |

**Together with the two existing formats these close 95.2% of all file reads**
(Haskell 29.6 + Markdown 27.4 + TS 29.7 + Python 1.7 + Diff 1.6 + JSON 1.1 +
Rust 1.1 + Shell 1.0 + Nix 0.9 + `.txt` 1.1 = 95.2). The fallback covers the
remaining 4.8% by construction, so closure is really 100% — the fallback is what makes the
list finite. Anything not on this list gets a fallback summary, not an error.

Ordering principle, stated so it can be argued with: **read frequency first,
then how badly the fallback fails, then implementation cost.** That is why Shell
(1.0%, worst fallback) sits above JSON (1.1%) and Rust (1.1%), and why Diff
(1.6%, trivially cheap) sits above both. The one ranking I would not defend on
frequency alone is Nix at 7th: it is last on volume, but it is the only language
where the fallback's *model* is wrong rather than its tuning, which is exactly
the case custom support exists for.

Resolved since: **Go** (776 files) has no nesting to collapse and already starts
sections at 75.9% of column-0 block openers — the lowest-value summarizer on the
list, which is why it was ranked last; **C/C++**, **Java** and **Swift** have
large on-disk presence and small read presence, with fallbacks in the 68–80%
band; **SQL** is 0.3% with a trivial verb-head rule; **CSS** and **HTML** were
deferred here on frequency and landed as a tree-cut problem instead. All of these
are now formats, and **YAML** followed them (see §3 for the measurement that
reversed its ranking) — it did not belong in the fallback because the fallback
cannot skip a block scalar. What remains deferred is **TOML**, which the survey
confirmed the fallback already handles correctly.

## 6. Sequencing rationale

Phase 0 → 1 → 2 → 3 → harness → 4 → 5 → 6 → 7 → 8.

- **Phase 0 first** because a panic on `--all-files` will fire exactly when the
  fallback starts walking every file, and debugging that through a new
  summarizer is worse than fixing it now.
- **Phase 1 before any language** because the fallback is the fallback: without
  it, `agr x.rs` errors, so we cannot even *measure* how badly a language needs
  custom support. The fallback is the control group.
- **Harness before Phase 4** because by then there are three custom summarizers
  (Haskell, TS, Python) — enough reference data to tune against, and the
  fallback-tuning question (§3) should be settled with evidence before it is
  copied into five more summarizers.
- **TypeScript second** because its absence is the largest single hole, not
  because it is easy. It is the hardest of the seven (JSX masking, template
  literals, declaration merging). Do not let it block Python if a week opens up.
- **Diff third** because it is the cheapest item on the list by an order of
  magnitude: the format is already structured, so it is pattern matching, not
  scanning. It is placed to bank a win early.
- **Shell before JSON/Rust/Nix** on fallback severity, not frequency: a
  summarizer that turns a 160-line script into 17 unnamed fragments is worse than
  none, and shell is where that is true most often.
- **Nix last** because it is last on volume and its masking (`''…''` strings with
  `''${…}` escapes) is fiddly. Its position is a volume decision, not a
  difficulty ranking — see §5 for why it earns a slot at all.

## 7. Open questions for Mighty

1. **Does the fallback become the default for every unknown extension, or does
   `agr foo.xyz` still require `--all-files` / `-t text`?** I argue default-on:
   the tool's promise is to look, and an error is a refusal to look. The cost is
   that `agr dir/` becomes noisier, which is handled by the text-plausibility
   filter. Related and still open after the binary decision: should an
   explicitly-named binary file exit 1 (my proposal — it was asked for and could
   not be read) or exit 0 with a `skipped` note (friendlier to `agr *` scripts
   that would otherwise break on one `.png` in a glob)?
2. **Item budget.** I proposed ≤1 item per 8 lines. The alternative is a fixed
   cap (`-n` semantics) which is simpler but hides structure in big files.
3. **Should `--compare` be a user flag or a dev-only binary?** I lean dev-only
   (`cargo run --bin compare`); a user-facing comparison flag invites people to
   diff two summaries and conclude the wrong thing.
4. **Do `.yml`/`.toml`/`.csv` belong in the fallback or as formats?** I put them
   in the fallback ("a container with lines, no language semantics") which keeps
   the format list honest. It does mean `agr --list-formats` under-reports what
   works.
5. **Is the unterminated "nested declaration" case worth a general fix?** §3
   says no, mostly: C++/Java/Go/C/TS all land at 68–80% of column-0 block
   openers starting a section, and only Rust is badly wrong at 32.5%. So I now
   lean toward a *narrow* fix ("open a section at a nested block opener") rather
   than a general indent stack, and toward landing it with the Rust summarizer
   instead of in Phase 1. That is a change from where I started, based on the
   measurement. Say if you want it generalised anyway — it is genuinely a
   judgement call about how much of the fallback to engineer versus how much to
   let per-language support absorb.

## 8. Phase 3 result — Python

**Landed.** Format name `python`, detected by `.py`, `.pyi` and `.pyw`. Items as
specified, plus `main` as a kind of its own for the guard, so `-k main` can ask
for it. Three decisions the fixtures forced:

1. **A decorator run is part of the definition that follows it**, and the span
   starts at the *first* decorator. `-x SessionConfig` therefore returns
   `@dataclass(frozen=True)` on line 1 of the extracted text — something that
   could be pasted back into a file — rather than a class whose decorator was
   left behind. Methods get the same rule one level down (`@property`,
   `@functools.cached_property`, `@abstractmethod`, `@overload`).
2. **A line inside a multi-line string is not a dedent.** This is Python's
   analogue of the JSX trap. A docstring or SQL blob whose text sits at column 0
   looks like the end of every enclosing block, so `return """\ndef fake(): pass
   """` inside a method would eject that method from its class. The masker
   records literal spans and the block scan jumps multi-line ones whole. This was
   a real defect before the fix, caught by the fixture that now pins it.
3. **`CONSTANT =` requires an all-upper-case name.** `app = Flask(__name__)` is a
   value, and one item per module-level assignment decomposes a script into its
   statements — the same mistake §3 records for the fallback's `const` rule.

### The harness answers the question §3 set for it

`cargo run --release --example compare -- -t python <dir>`. Baseline on **2,762
files** (the `~/code` Python corpus with vendored directories excluded), custom
against fallback:

| corpus | files | items | sections | R | boundary recall | boundary precision | IoU | label quality | junk rate |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| py | 2,762 | 31,817 | 116,589 | 3.66 | 0.83 | 0.23 | 0.78 | 1.00 | 0.04 |

**Label quality 1.00 against the fallback's ~0.0** is the axis custom support was
expected to win on, and it wins it completely: the fallback labels regions
`def fold_diacritics(text: str) -> str:` and the summarizer labels them
`fold_diacritics`. Kinds are the other half, and they are not a quality
difference at all but a capability one — the fallback has one kind, so it cannot
answer `-k function`.

Boundary recall 0.83 with IoU 0.78 is the highest of any language so far
(Haskell 0.40 / 0.85, TypeScript 0.53 / 0.69), exactly what §3 predicted from
the detector-free 87.5% figure: Python's top level is a flat sequence of column-0
statements with no nesting to collapse, so the fallback's blank-line rule and the
summarizer's grammar agree about where regions start nearly always.

**R = 3.66 is correspondingly less meaningful** — and that is the useful result.
The fallback over-segments *inside* bodies while starting in the right place, so
R measures three-and-a-half paragraphs per definition rather than
three-and-a-half wrong boundaries. The "labels and kinds, not grouping" claim in
§3 and §5 is now a measurement rather than a prediction.

Per-repository spread, where the claim is tested rather than averaged:

| repo | files | R | boundary recall | IoU | label quality |
| --- | ---: | ---: | ---: | ---: | ---: |
| forma | 44 | 1.59 | 0.88 | 0.87 | 1.00 |
| vtag | 38 | 4.43 | 0.93 | 0.82 | 1.00 |
| zeroclaw | 17 | 3.26 | 0.89 | 0.84 | 1.00 |
| hermes-agent | 12,913 | 5.25 | 0.76 | 0.72 | 1.00 |
| ai-research | 173 | 5.68 | 0.73 | 0.71 | 1.00 |
| claude-plugins-official | 34 | 2.70 | 0.63 | 0.62 | 1.00 |
| llama-dspine | 268 | 1.79 | 0.47 | 0.49 | 1.00 |

`llama-dspine` is the low outlier on IoU (0.49), the same role `.js` played in
Phase 2: heavily generated model code, where a generated function's body holds
another generated function. The summarizer reports the outer one; the fallback
reports both. That is a nesting-level difference, not a missing declaration —
which is the direction to fail in, and the reason the phase 2 conclusion (a
wrapper's contents at `depth + 1` cost IoU without costing correctness) applies
unchanged here.

Span invariants hold on all 2,762 files (`cargo run --release --example
invariants`): zero Python violations. The issue's third acceptance criterion —
"harness must show measurable improvement over the fallback on label quality; if
it does not, delete the implementation and keep the fallback" — is met, so the
implementation stays.

### Follow-up: the docstrings

The first pass missed something a reader looks for before anything else — the
module docstring. It is a string literal, so the masker blanked it and it never
became an item; the file's own description was the one piece of its structure
invisible to the summary.

It is a `doc` item now, for the module and for each class. The rule is Python's
own rather than a guess from prose: **a docstring is a string literal that is the
first statement of a module or class body.** That test belongs in the summarizer,
not the masker, and the reason is the same one that made the two masker rules
work: the masker scans bytes without knowing whether it is inside a bracket, so a
dict value and a docstring are indistinguishable there. The summarizer knows where
logical lines begin, so a literal at a statement position *is* the statement.

Measured on the same 2,762 files: **3,420 `doc` items, zero false positives.**
Each is preceded by nothing but trivia (2,309), a class header (926), a
`from __future__` import (1 — the one statement Python allows ahead of a module
docstring), or a class header continued over several lines (1). None is preceded
by code.

Two things the implementation had to get right, and one bug the corpus found:

- **The label is the summary line, not the literal.** A 40-line docstring would
  otherwise put 40 lines into every `-o labels` record.
- **The span covers the whole docstring**, so `-x` returns the literal itself and
  not a fragment.
- **Bug: the block scanner treated a literal as invisible.** A class whose body is
  *only* a docstring got no body at all, so its docstring was not reported and the
  class's span ended on its header line. A literal is content, whether it is the
  first statement of a body or the `return """…"""` of a method — so it now both
  starts the block and extends it to its closing line.
- **Bug: the literal prefix leaked into the label.** `r"""Raw."""` labelled itself
  `r"""Raw.` until the prefix was stripped with the quotes.

The comparison metrics are unchanged (3.66 / 0.83 / 0.78 / 1.00): `doc` is not a
kind the fallback's `section` items are a fair comparison for, exactly as
`method` and `import` are not, so the harness excludes it the way §4 says to.


### What this cost, and what it says about Rust

The summarizer is ~700 lines including its comments, and 32 integration tests
plus 8 masking unit tests. Two of the three "decisions the fixtures forced" above
are masking rules, not grammar rules: Python's declaration syntax is trivial
(`def`, `class`, `import`, `NAME =`), and everything hard about it is deciding
what *is not* code. That ratio is the argument for the shell summarizer being
ranked above Rust in §5 despite lower read share — heredoc semantics are the
same class of problem, and getting them wrong blanks or invents structure
silently.

For Rust, the corresponding trap is `r#"…"#` with a variable number of hashes
plus lifetimes vs char literals (`'a`), and neither has an analogue in Python.
So this phase de-risks the harness, not the Rust masking.
