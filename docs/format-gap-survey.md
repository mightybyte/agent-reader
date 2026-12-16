# Text-format gap survey

Status: survey for review — **recommendation 2 (YAML) has since landed**; see
`src/lang/yaml.rs` and `CHANGELOG.md`. The measurements below are the ones the
implementation was held to, and the density figures in §4.3 are the ones the
shipped summarizer now reports (the pre-implementation columns are kept for
comparison).
Date: 2026-12-16
Method: measured, not guessed — 7,765 real `FILE_READ` calls across 306 harness
sessions, plus `agr` run over every candidate file in a 548k-file corpus.

---

## 1. The short answer

Three things, in order of what they are worth:

| # | Finding | Kind | Severity |
| --- | --- | --- | --- |
| 1 | **YAML** has no summarizer, and 43 of 376 files are *actively misdetected* as Markdown/HTML | missing format | high |
| 2 | **Prose `.txt` returns 0 items on 85% of files** — a confident empty answer | **bug**, not a gap | highest |
| 3 | **CSV** is the single largest context cost per read and yields one blob | missing format | medium |

Everything else — TOML, INI, XML, `.cabal`, `.proto`, PowerShell — is either
already served adequately by the `text` fallback or too rare to justify a
scanner. The detail is below so the ranking can be argued with.

---

## 2. How this was measured

Two independent sources, because each has a bias the other corrects:

1. **Read frequency.** Every `FILE_READ` path in every session transcript
   (`~/.seal/state/sessions/*/conversation.jsonl`): **7,765 calls over 306
   sessions**. This is the roadmap's §5 method and the only source that says
   what people actually open rather than what happens to be on disk.
2. **Current behaviour.** `agr` run over every candidate file in `~/code`
   (548,365 files) after filtering build output and vendored dependencies,
   recording the format assigned, items produced, and lines per item.

**The local bias to state plainly.** This corpus is Haskell-heavy: `.hs` is
32.9% of reads here against 0.1%–1% in a typical organisation. YAML's local
read share (0.45%) therefore *understates* it. The published 10k-repository
study (§6) puts `.yml` in **84.1% of repositories** — the most common extension
after `.md`, ahead of `.json`, `.txt`, `.sh` and `.js`. Both numbers are
reported below; the ranking uses the repo-presence figure for YAML and the
local one for everything else, and says so.

---

## 3. What is missing, ranked

`repos` is the count of the 64 top-level projects here that contain at least one
such file. `published` is repo presence from the 10k-repository study (§9), where
it exists; I did not invent a figure for formats that study does not cover.

| Format | Local reads | Local files | repos | published | `agr` today | Verdict |
| --- | ---: | ---: | ---: | ---: | --- | --- |
| **YAML** `.yml .yaml` | 36 (0.45%) | 2,081 | 14 | **84.1%** | 332→`text` @ 46.9 l/item; **42→`markdown`, 2→`html`** | **implement** |
| **CSV** `.csv .tsv` | 7 (0.09%) | 143 | 2 | — | 1 item per file, 100% of the time | **implement** |
| `.txt` prose | 64 (0.82%) | 235 | 14 | **56.9%** | **0 items on 85.1% of files** | **fix (bug)** |
| CMake `CMakeLists.txt` | — | 100 + 579 `.cmake` | 1 | — | **0 items on 76.6%** | **fix (bug)** |
| TOML `.toml` | 19 (0.24%) | 151 | 22 | — | `text` → one item per `[section]` — **correct** | leave alone |
| XML `.xml` | — | 136 | 2 | declining | `text`, 323 l/item | leave alone |
| `.cabal` | 37 (0.48%) | 1,111 | 22 | — | `text` → one item per stanza — adequate | leave alone |
| `.proto` | — | 99 | — | — | `text`, 13 l/item — adequate | leave alone |
| INI/`.cfg`/`.conf` | — | 89 | — | — | `text` — adequate | leave alone |
| PowerShell `.ps1` | — | 89 | — | — | `text`, 20.8 l/item | low priority |
| `.env`, `.lock`, `.gitignore` | 2 | 474 | — | — | `text`/`json` | low value (flat key lists) |

**Two candidates I expected to recommend and do not:**

- **TOML.** The roadmap called it "trivial, likely belongs in the fallback".
  Measurement says the fallback *already works*: `[build-system]`, `[project]`,
  `[tool.pytest.ini_options]` come out one item each with correct labels. A
  `toml` format would buy kinds (`key` instead of `section`) and not much else.
  Not worth a scanner.
- **XML.** 136 files, `text` at 323 lines/item, and the format is in structural
  decline (the 10k-repo study records XML losing share to YAML/TOML/JSON). The
  1,424 `.svg` files are XML too, but they are assets, not documents to read.

---

## 4. YAML — the one to build

### 4.1 It is the most-used format we do not have

`.yml` is present in **84.1% of the 10,000 sampled GitHub repositories** — the
third most common extension overall and the first that is not Markdown. It is
the configuration language for Kubernetes, GitHub Actions, GitLab CI, Ansible,
Docker Compose, Helm, OpenTofu/Terraform and CloudFormation. On this corpus
alone there are 2,081 `.yml`/`.yaml` files across 33 repositories.

### 4.2 What `agr` does with it today is worse than nothing

Of 376 YAML files ≥512 B:

| Assigned format | Files | Lines/item | What it means |
| --- | ---: | ---: | --- |
| `text` | 332 | **46.9** | blank-line segmentation; the document's keys are not surfaced |
| `markdown` | **42** | 4.2 | **actively wrong** — `#` comments read as headings |
| `html` | **2** | 54.4 | **confidently wrong** — YAML keys read as HTML elements |

The `markdown` column is the dangerous one, and it is the failure mode the
codebase already documents for Python and shell (`looks_like_markdown`'s own
comment: "getting it wrong fails *silently* … a summary full of 'headings' that
are comments, which looks like a successful read"). YAML is the same trap, and
the existing three discriminators do not catch it, because a commented-out
YAML block is dense `#` lines followed by more `#` lines.

The `html` case is worse. `seal-harness/.github/workflows/ci.yml` — a 151-line
CI workflow, read **9 times** in the sample — is reported as:

```
seal-harness/.github/workflows/ci.yml (html) 152 lines, 4 items
  doctype=true  elements=21  heading_count=1  scripts=3  title=Seal Harness API Docs
-- element
  99  title: Seal Harness API Docs
 103  div#swagger-ui
```

Those items are YAML *string values* inside a heredoc-ish `run:` block. The
summary describes a web page that does not exist, with a title, a doctype and
a script count, and reports none of the workflow's structure.

**12% of YAML files collapse to a single item** (45 of 376). The worst:

| Lines | Items | Keys | File |
| ---: | ---: | ---: | --- |
| 2,094 | 1 | many | `dstash/asyncapi.yaml` |
| 163 | 1 | 8 | `.github/ISSUE_TEMPLATE/bug_report.yml` |
| 147 | 1 | 6 | `scripts/k8s/manifests/deployment.yaml` |
| **142** | **1** | **27** | `.github/labeler.yml` |

`labeler.yml` is the clearest case: 27 top-level keys (`Apple Metal`, `SYCL`,
`CUDA`, `Vulkan`, `documentation`, `examples`, …), and the summary is
`1-141  https://github.com/actions/labeler` — one region labelled with the
first comment line in the file.

### 4.3 The high-value sub-case is GitHub Actions

**26 of the 36 YAML reads in the sample are `.github/workflows/*.yml`**, and
`seal-harness/.github/workflows/gate.yml` alone accounts for 16 of them. This is
the strongest signal in the survey: the YAML people actually open is the
workflow that just failed.

That gives a natural two-part design, and it matches how the project already
separated `gha` (Actions run logs) from `ci-log` (generic logs):

- **`yaml`** — the general summarizer: keys at the document's shallowest
  indent, nested as they nest, sequences summarised by count and first element.
  Reuses the containment-tree cut in `adaptive.rs` that Markdown, HTML and CSS
  already share, because a YAML document *is* a tree.
- **`gha-workflow`** (or a `workflow` metadata flag on `yaml`) — the Actions
  shape: `name`, `on`, `jobs.*`, and per job its `runs-on`, `needs` and steps,
  which is what a reader needs to answer "which job broke and what does it run".
  The precedent is exact: `gha` vs `ci-log` is already two formats over one
  document family.

### 4.4 The hazards, named before the code is written

YAML is genuinely harder to scan than the brace languages, and the traps are
specific:

- **Indentation is the entire grammar.** No braces, no statement terminators.
  Every sibling-detection rule is an indent comparison, and tabs are illegal
  but present anyway.
- **`on:` is a boolean.** YAML 1.1 parses bare `on` as `true`, so a *parser*
  reports the key as `true` and a reader looking for `on:` finds nothing. The
  `gha` summarizer must match it lexically. This is the single most common
  Actions key and the most embarrassing thing to get wrong.
- **Block scalars.** `|`, `>`, `|-`, `>+`, and their indentation indicators
  (`|2`) make everything to the right *data*, exactly as heredocs do in shell
  (`lang/shell.rs` — 43% of scripts contain one, and this is the same class of
  bug). A `run: |` block full of shell `#` comments and colons must not
  produce items. **This is what produced `div#swagger-ui` above.**
- **Multi-document files.** `---` separates documents. Kubernetes manifests
  are routinely several per file, and the summary should report each one.
- **Anchors, aliases and merge keys** (`&a`, `*a`, `<<:`) — indirection that a
  scanner should report rather than resolve.
- **Flow style** (`{a: 1, b: [2, 3]}`) mixes brace/paren structure into an
  indent-based format, which is where a naive indent scanner loses its base.

The acceptance test writes itself: on `seal-harness/.github/workflows/gate.yml`
(517 lines, read 16 times), the items are `name`, `on`, `jobs` and the jobs
under it — not six "headings" quoting the file's own comments.

---

## 5. The two bugs matter more than the new formats

Neither of these is a missing summarizer. Both are routing defects, both are
cheap, and both produce the failure shape the roadmap calls the worst the tool
has: *a confident, well-formed, empty answer*.

### 5.1 Prose `.txt` → 0 items, on 85% of files

```
$ agr seal-harness/file-sizes.txt
seal-harness/file-sizes.txt (ci-log) 760 lines, 0 items    exit=0
```

Measured over 235 `.txt`/`.text` files ≥512 B:

| | value |
| --- | ---: |
| zero-item summaries | **200 / 235 = 85.1%** |
| lines silently invisible | **26,611 / 30,850 = 86.3%** |

The same file forced through the right summarizer is fine:

```
$ agr -t text seal-harness/file-sizes.txt
seal-harness/file-sizes.txt (text) 760 lines, 4 items

$ agr -t text doctrine/.../brown-mercer-1993-extracted.txt
... (text) 4361 lines, 1295 items
```

**Root cause.** `.txt` is deliberately absent from `detect_by_exact_path` (its
doc comment explains that `.log`/`.txt` "says some kind of log but not which"),
so `detect` runs content sniffing first — correctly. But when sniffing finds
nothing, `detect` falls through to `detect_by_path`, which maps `.txt` to
`ci::CiLog` so the *walker* keeps the file. `ci-log` on prose yields zero items
rather than falling through to `text`.

This is roadmap Phase 0.2 ("Zero items is not an error"), documented as a known
defect and never closed. Two fixes are needed and they are independent:

1. **Route, don't stop.** When the chosen summarizer produces zero items on a
   plausibly-textual file, fall back to `text` rather than reporting emptiness.
   That single rule also fixes `.log` files that are not logs.
2. **Diagnose.** A zero-item summary should say so on stderr and set a metadata
   flag, so a caller can never mistake emptiness for success.

`.txt` is **56.9% of repositories** and 0.82% of reads here; a 4,361-line
research paper collapsing to "0 items" is a real loss.

### 5.2 `CMakeLists.txt` → 0 items on 77% of files

The same bug, reached a second way: `CMakeLists.txt` ends in `.txt`, so it is
routed to `ci-log`.

| | value |
| --- | ---: |
| zero-item summaries | **36 / 47 = 76.6%** |
| lines invisible | 6,282 |

There are 100 `CMakeLists.txt` and 579 `.cmake` files here. CMake is a real
declaration language (`project()`, `add_executable()`, `target_link_libraries()`,
functions, macros, options) and would make a decent summarizer — but the
**fix for the zero-item case comes first**, because it is one rule and it
repairs both this and `.txt`.

---

## 6. Why CSV is worth a format despite 7 reads

Local read count says no (0.09%). Context cost says yes, loudly:

| Format | reads | median file lines | cost index (reads × median) |
| --- | ---: | ---: | ---: |
| **CSV** | 7 | **18,773** | **131.4** |
| YAML | 36 | 82 | 2.9 |
| everything else | — | < 350 | < 1 |

The files actually read were `per-customer-monthly.csv`,
`catalyst_endurance_books.csv`, `bull_call_spread.csv` — analysis data, the
kind of thing that is *enormous* and that a reader opens to find one column or
one row range. Today `agr` answers with **one item covering the whole file**:

```
umath-validation-set-log2.csv (text) 1630 lines, 1 items
-- section
  1-1629  dtype,input,output,ulperrortol
```

The roadmap already specified this in Phase 1 §5 — "header + row count, sampled
rows" — and it never landed. It is also the cheapest summarizer in the project:
CSV parsing is `split` plus quote handling, and the item model already has
`key` for the column names. The one real hazard is RFC 4180 quoting (embedded
newlines, `""` escapes, `\r\n`), which is why a naive line-splitter misreports
a row count.

---

## 7. Recommendation

**Do these in this order:**

1. **Zero-item fallback + diagnostic** (§5.1). One rule, fixes 85% of `.txt`
   and 77% of `CMakeLists.txt`, and closes the roadmap's own Phase 0.2. This is
   the highest-value item in the survey and it is not a new format.
2. **YAML** (§4). The most-used missing format by repo presence, and 11.7% of
   its files are currently given a *wrong* format rather than a weak one.
   Build `yaml` first, then the GitHub Actions shape on top — 26 of 36 local
   reads are workflows.
3. **CSV** (§6). Cheap, and the largest per-read context cost by two orders of
   magnitude.
4. **CMake**, only if 1 does not make it good enough. Lower volume than the
   above, and its `.txt` siblings already work.

**Explicitly not recommended:** TOML, XML, INI, `.cabal`, `.proto`. The `text`
fallback already produces correct, navigable structure for all of them, and the
project's own standard is that a custom summarizer must beat the fallback on a
measured axis (`docs/roadmap.md` §2, move 2). None of these clears that bar.

---

## 8. Reproducing this

The measurement scripts are in the session workdir (`survey.py`, `yaml_deep.py`,
`txt_deep.py`, `rank.py`, `final.py`). Each takes the corpus root and the `agr`
binary as constants at the top. `rank.py` is the one that produces §3 and §6;
`final.py` produces the zero-item tables in §5.

**Caveat on the read counts:** 306 sessions is a small sample, and this
organisation writes Haskell. The `.hs` share (32.9%) is roughly 30× a typical
shop's, so every other share is deflated by that factor. The *ordering* within
the non-Haskell formats is what the local data supports; the YAML ranking rests
on the published repo-presence figure, not on the local 0.45%.

## 9. External sources

- *What's Inside a GitHub Repository? An Empirical Study on the Contents of 10K
  Projects* (ICSME 2026) — extension presence: `.md` 98.6%, `.gitignore` 95.0%,
  **`.yml` 84.1%**, `.json` 69.2%, `.txt` 56.9%, `.sh` 46.8%, `.yaml` 42.1%.
  Also records the rise of TOML/YAML/JSON and the decline of XML.
- *The State of CI/CD in 2025* (JetBrains) — GitHub Actions is the most popular
  CI tool for personal projects (62%) and 41% in organisations, which is why
  workflow YAML is the densest read pattern in the sample.
- *A Study of Language Usage Evolution in Open Source Software* — an older
  datapoint that XML was the most prevalent non-code format; the 2026 paper
  documents its displacement.
