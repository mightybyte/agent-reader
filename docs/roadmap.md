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

Measured against 4,814 real `FILE_READ` calls across 283 harness sessions:

| extension | reads | share | `agr` today |
| --- | ---: | ---: | --- |
| `.hs` | 1,426 | 29.6% | ✅ haskell |
| `.md` | 1,317 | 27.4% | ✅ markdown |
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
| other | 175 | 3.6% | mostly ❌ |

**43% of reads land on a file `agr` cannot read at all** (100% − 29.6% Haskell
− 27.4% Markdown, and `.txt` is counted as readable here, generously). The
TypeScript family alone is 29.8% — larger than Haskell, second only to Markdown,
and 17× the next new language.

The tool's own pitch is "see what is in a file before it costs you the whole
file". A tool that declines to look at 43% of what it is pointed at is not
delivering on that sentence.

## 2. Strategy

Three moves, in this order, and the order is load-bearing:

1. **A generic text fallback that never says "unrecognized".** Any text file,
   any language, gets a navigable summary. This is not a degraded mode — it is
   the floor the tool stands on.
2. **Custom summarizers, added one at a time, each justified by beating the
   fallback on a measured axis.** Not "because the language is popular".
3. **The fallback gets better as a side effect of step 2.** Each new
   summarizer is a labelled corpus. The fallback is tuned against it. Over time
   the gap between generic and custom narrows, which is what makes the next
   language cheaper to add.

Step 3 is the part that compounds, and it only works if the comparison is
mechanised. §4 defines it.

The strategic claim worth stating plainly: **a fallback is not a lesser
feature, and the measurements below show why.** On Python, blank-line
segmentation already reproduces the ideal declaration grouping
*exactly* (1.00 sections per declaration, 100% boundary recall). Custom Python
support buys labels and item kinds — `kind=function`, label `_discover_venv` —
not grouping. That reframes what custom support is for in every language, and
it means a fallback that is merely correct at grouping is already most of the
value.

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
slice on a char boundary, or better, sniff on `&[u8]` — which is what the
sniffing should have used all along, since it is asking a byte-level question.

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
moot by giving everything a format, but the *binary* question moves rather than
disappears: once every extension has a fallback, `agr dir/` would walk `.png`
and `.glb`. Fix in Phase 1 with an explicit text-plausibility check for walking
(no NUL in the first 8 KB, mostly-valid UTF-8), documented as a walk filter and
not as a correctness claim — an explicitly-named binary file still gets
attempted.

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
     file currently yields **one** section — see §5).
   - `.yml`/`.yaml`: top-level keys on the indent floor (median 5–7 per file).
   - `.csv`/`.tsv`: header + row count, sampled rows.
   These belong to the fallback, not to a new format: they are "no language
   semantics, just a container with lines".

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

### Phase 4 — JSON / JSONL

**1.1% of reads, 2,059 files.** The 1,782 MB on disk is a red herring: 1,754 MB
of it is a single 1.6 GB capture file
(`pureclaw/capture-big-text-tabs-ticket.jsonl`), not a corpus property. Drop
that one file and JSON is 28 MB. So JSON is ranked here on *frequency* (1.1%)
and on how badly the fallback fails, not on bytes.

Current fallback: one section for a whole 2,000-line file (measured median: 2
top-level keys in 22 non-blank lines), because JSON has no blank-line structure
to find and pretty-printed data has no trustworthy indent floor.

Items: top-level keys (JSON) or per-record fields (JSONL), array element
groups, and a `metadata.shape` describing the document (`object`, `array`,
`jsonl-unbounded`). For an array of 10,000 elements, one item per element is
useless — sample: first, last, and a count.

Ranked above Rust because the fallback fails catastrophically (one item for the
whole file) rather than merely suboptimally, and a JSON file is precisely the
case where dumping the file is most expensive and a key outline most useful.

### Phase 5 — Diff / patch

**1.6% of reads (75 of 4,814)** — and note the on-disk count (153 files) is a
**worthless** proxy here, because diffs are generated per-review and never
stored. This is the clearest illustration of why read counts beat file counts:
75 reads at the measured 8.5 KB median is 634 KB of diff read in 300 sessions,
and none of it shows up as repo content.

Fallback is near-useless: measured **46.9 lines per section** across 154 real
diff/patch files, and the sections it does find are blank-line accidents, not
files and hunks. Custom support is ~150 lines of code because the format is already structured:
`diff --git` → file item; `@@` → hunk item with the function context as label;
`+`/`-` counts per hunk as extras. High value, low cost.

### Phase 6 — Rust

**1.1% of reads, 781 files / 13 MB.** Mighty's own stack, and the language
where the fallback's under-segmentation is worst of any language measured
(only 32.5% of column-0 block openers begin a section) and most visibly
wrong to the person reading the summary.

Items: `use`, `mod`, `struct`, `enum`, `trait`, `impl` (with the trait/type in
the label), `fn`, `type`, `const`, `static`, `macro_rules!`, attributes folded
into the following item, doc comments folded in. Masking: `//`, `/* */` (nested
— Rust allows it), raw strings `r#"…"#`, char literals, lifetimes vs char
literals (the `'a` ambiguity, same trap as Haskell primes).

### Phase 7+ — the rest, in this order

| lang | reads | files | why here |
| --- | ---: | ---: | --- |
| Shell | 1.0% | 852 | over-segments ~6× (17 sections, 3 functions in the median script); the fallback is actively misleading here |
| Go | 0.1% | 776 | fallback already starts sections at 75.9% of column-0 block openers and Go has no nesting to collapse — low urgency |
| Nix | 0.9% | 282 | fallback over-segments 2× on a small corpus (95 files); likely one fallback rule, not a summarizer |
| YAML | 0.5% | 649 | cheap: top-level-key scan, likely belongs in the fallback |
| SQL | 0.3% | 308 | `CREATE`/`ALTER`/`SELECT` verb heads |
| TOML | 0.3% | 141 | section headers `[a.b]` — trivial, likely belongs in the fallback |
| C / C++ | 0.2% | 1,394 | big on disk, tiny in reads (2 GB of vendored C++ in `~/code`) |
| Java | 0.05% | 443 | one real corpus (signal-cli) |
| Swift / CSS / HTML | <0.6% | ~1,200 | later |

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

## 5. Top 5 languages — the answer

| # | language | reads | files | fallback today | why this rank |
| --- | --- | ---: | ---: | --- | --- |
| 1 | **TypeScript / JavaScript** | 29.8% | 13,948 | 68.4% section-start | Uncontested. Larger than Haskell. 17× the next candidate; 5.2 MB actually read vs 0.7 MB for Python. |
| 2 | **Python** | 1.7% | 2,758 | 87.5% section-start | Fallback grouping is already strong, so this is the harness's validation case: it isolates "labels and kinds" from "grouping". 2,758 files makes it cheap to justify. |
| 3 | **Diff / patch** | 1.6% | 153* | ~50 lines/section | Fallback is useless, implementation is ~150 lines, and *every* code review reads one. *On-disk count is meaningless — they are generated. |
| 4 | **JSON / JSONL** | 1.1% | 2,067 | 1 section/file | Fallback fails hard (one item for the whole file), not softly — and there is no partial credit to lose. |
| 5 | **Rust** | 1.1% | 781 | 32.5% section-start | Mighty's stack; the worst under-segmentation measured (only a third of block openers start a section), and the most visible failure to the person using it. |

Tied 4/5 on read count (54 each) — order between them is a scheduling detail,
do both. **Together with the two existing formats these close 93.3% of all file
reads** (Haskell 29.6 + Markdown 27.4 + TS 29.8 + Python 1.7 + Diff 1.6 + JSON
1.1 + Rust 1.1 + `.txt` 1.1). The fallback covers the remaining 6.7% by
construction, so the closure is really 100% — the fallback is what makes the
list finite.

Deferred, with reason: **Shell** is 6th and would be 5th on "how bad is the
fallback" (~6× over-segmented) — if a week is spare, do Shell before Rust: it is easier and
the fallback is more misleading. **Go**, **Java**, **C/C++** have large on-disk
presence and small read presence; their fallback behaviour is already decent.
**Nix** over-segments 2× on 95 files at 0.9% of reads — probably one fallback rule, not a summarizer.

## 6. Sequencing rationale

Phase 0 → 1 → 2 → 3 → harness → 4 → 5 → 6.

- **Phase 0 first** because a panic on `--all-files` will fire exactly when the
  fallback starts walking every file, and debugging that through a new
  summarizer is worse than fixing it now.
- **Phase 1 before any language** because the fallback is the fallback: without
  it, `agr x.rs` errors, so we cannot even *measure* how badly a language needs
  custom support. The fallback is the control group.
- **Harness before Phase 4** because by then there are three custom summarizers
  (Haskell, TS, Python) — enough reference data to tune against, and the
  fallback-tuning question (§3) should be settled with evidence before it is
  copied into four more summarizers.
- **TypeScript second** because its absence is the largest single hole, not
  because it is easy. It is the hardest of the five (JSX masking, template
  literals, declaration merging). Do not let it block Python if a week opens up.

## 7. Open questions for Mighty

1. **Does the fallback become the default for every unknown extension, or does
   `agr foo.xyz` still require `--all-files` / `-t text`?** I argue default-on:
   the tool's promise is to look, and an error is a refusal to look. The cost is
   that `agr dir/` becomes noisier, which is handled by the text-plausibility
   filter.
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
