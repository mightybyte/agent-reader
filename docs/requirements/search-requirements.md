# Agent Reader — search-model requirements

Status: draft, awaiting review
Scope: adding **search-model** support — input is the data **plus a needle**, output is
matches with exact coordinates back into the original bytes.

Requirement keywords: **MUST**, **SHOULD**, **MAY** per RFC 2119. Requirements are
numbered `R<section>.<n>` so they can be referenced from issues, tests and commits.

---

## 1. The argument this document starts from

Agent Reader is a **read-model** tool. `Agent Reader Foo.hs` takes data and returns structure: every
top-level declaration, labelled, with coordinates. The user supplies no specification of
interest, and the answer is "here is what is in this file".

Search is a different interaction: the user supplies data **and** a needle, and the answer
is "here is where your needle occurs". The two are not the same operation with a flag
difference — they differ in what the output *is*:

| | read model | search model |
| --- | --- | --- |
| input | data | data + needle |
| unit of output | item | match |
| coordinates describe | a region worth reading | a region that answers the query |
| correct answer to "nothing there" | an empty or thin summary | zero matches, non-zero exit |
| failure mode | summary too weak to navigate by | matches you cannot slice the file with |

Agent Reader today is **read-model-primary with a weak search-model escape hatch**: `-x`
selects items by metadata, but `re:` matches item *labels*, not file content. Nothing in
the tool can answer "where does `drift:` appear in this 6,152-line log". And the escape
hatch that does exist (`-x job:1`) is item-shaped, so it can only be used by someone who
already has a summary and therefore already knows what is there.

The thesis of this document: **a weak read model forces the user into the search model** —
you must know what you are looking for before you can learn what is there — and that is
backwards for a tool whose purpose is cheap orientation. Adding search must therefore not
weaken the read model; it must make search a precise, cheap *supplement* that hands its
results back to the read model (attribution, item coordinates, extractable spans) rather
than competing with it.

---

## 2. Vocabulary

- **Needle** — what is being looked for: a literal string or a regex.
- **Match** — one occurrence of a needle in a file's bytes, identified by a half-open
  byte span `[start, end)` into the **original file bytes**.
- **Enclosing item** — the innermost item whose span contains the match span, or none.
- **Attribution** — the match → enclosing item link. This is what makes a search result
  more than a grep hit: it carries `kind`, `label` and the enclosing item's coordinates,
  and it composes with every existing item filter.
- **Snippet** — the bytes reported alongside a match for human/LLM reading, derived from
  the match's line(s) plus context.

---

## 3. Design principles

**P1. Spans are the primitive; text is a view.** A match is reported as byte offsets. Any
text shown is derived from those offsets at render time, never stored as the source of
truth. This is the same discipline `Source`/`Span` already enforces for items.

**P2. Attribution over isolation.** A match that can be attributed to an item MUST be,
because "which step of which job printed this" is the question the tool exists to answer.
But attribution is a *bonus*, never a filter on existence: a match outside every item is
still a match.

**P3. Search is lower-level than summarization.** Content search does not need a
summarizer. A file whose format is unrecognized can still be searched. This is a
capability the read model cannot offer, and the design should not accidentally give it up.

**P4. Position is the ranking.** Results come back in file order. See R4.

**P5. Nothing is silently hidden.** Truncation, filtering, dropped unattributed matches
and skipped files are all reported with counts. `docs/formats.md` already holds the
codebase to this standard ("a flag that some summarizers silently ignore is worse than no
flag");
search must meet it too.

---

## 4. Requirements

### R1 — Search scope and matching domain

**R1.1 (MUST)** Search operates on **raw file content**, not on item metadata.

**R1.2 (MUST)** A match's span MUST be a valid half-open byte range into the original
bytes of the file as it exists on disk, such that `file_bytes[start..end]` yields exactly
the matched bytes — including files with CRLF line endings, ANSI escapes, NUL bytes and
invalid UTF-8.

> This is a hard requirement because it is currently false for the read model, and a
> search feature would inherit the bug. `Source::from_bytes` decodes lossily and stores
> only the decoded `String`; every span, including item spans, indexes the *decoded* text.
> Measured: a 34-byte file `module M where\nfoo = "\xff\xfe"\nbar = 2\n` has `bar` at raw
> byte 26, but Agent Reader reports the `bar` item at bytes `30..37`. Lossy decoding never
> shortens (each invalid byte becomes a 3-byte U+FFFD), so offsets drift forward after the
> first invalid byte and `file[start..end]` reads the wrong bytes. `docs/usage.md`
> promises the opposite. See R7.

**R1.3 (MUST)** Attribution is computed from the match span against the summarized items:
the enclosing item is the **innermost** item whose span contains the match span. "Innermost"
is defined by the total order `(span length ascending, span start descending, item index
descending)` — smallest region wins, then the later-starting one, then the later item — and
is therefore independent of item order. So an `error` item nested inside a 485 KB
`JOB LOG:` item attributes to the `error`, not to the job. The result MUST be deterministic
across runs and MUST NOT depend on the order of `Summary::items`, which formats do not
guarantee.

**R1.4 (MUST)** A match with no enclosing item MUST still be reported, with
`item_index: null`. Dropping it would make the tool claim "no matches" where grep finds
some.

**R1.5 (MUST)** A match MUST also report its **ancestor chain**: every item whose span
contains the match span, ordered outermost-first. Rationale: the tool's differentiator is
the job → step → diagnostic path, and a match inside a 485 KB `JOB LOG:` item (real
example, `ci-1283.log`) is useless without knowing which step it belongs to.

**R1.6 (SHOULD)** Search MUST be restrictable to matches **inside** items only
(`--in-items`), which is the mode for "search the structure I was given". Matches dropped
by this restriction MUST be counted in the output.

**R1.7 (MUST NOT)** Search MUST NOT match against item `extras` values as if they were
content. Metadata matching already has a language (`key:value` selectors) and duplicating
it here would produce two ways to say the same thing with different results.

---

### R2 — Relationship to the existing `-x` selector language

The existing selector language (`src/select.rs`) is a **metadata predicate language over
items**: index, label, substring, kind, line, byte offset, label-regex, extras key/value.
Content search is a new predicate over bytes. The question is whether these are one
language or two.

**Decision: one needle language, two result granularities.** Not two languages, and not
one verb.

**R2.1 (MUST)** There is exactly one grammar for specifying a needle:

```
NEEDLE := <literal>            # case-sensitive literal substring
        | lit:<literal>        # explicit literal (for needles that begin with "re:")
        | re:<rust-regex>      # regex, rust `regex` crate syntax
```

A needle beginning with `lit:` is itself a literal, so `lit:lit:x` searches for the six
bytes `lit:x`. No escape character is introduced — the grammar is prefix-disambiguated,
which is the same trick the selector language already uses.

**R2.2 (MUST)** The needle grammar is reachable from both verbs:

| verb | granularity | meaning |
| --- | --- | --- |
| `Agent Reader -e NEEDLE PATH...` | match | report every occurrence with coordinates |
| `Agent Reader -x 'has:NEEDLE' PATH...` | item | print the exact bytes of every item containing a match |

`has:` is the **only** selector addition. It consumes the remainder of the selector
verbatim, so `has:re:^get` is a content regex and `re:^get` remains a label regex.

**R2.3 (MUST)** `re:` and `regex:` in the selector language MUST continue to mean
**label** regex. They MUST NOT be redefined to mean content regex.

> Tradeoff, stated plainly: the naming is now a wart — `re:` means label, `has:re:` means
> content, and a typo between them changes results silently. The alternative is to rename
> `re:` to `label-re:` and let `re:` mean content, which is cleaner but silently changes
> the meaning of existing invocations (`-x re:^get`). Users would get file-content hits
> where they asked for label hits, with no error. A silent semantic change on an existing
> flag is worse than an ugly name. `label-re:` SHOULD be added as an explicit alias (MAY),
> and the wart MUST be documented in `--help` and `docs/usage.md`.

**R2.4 (MUST NOT)** `-e` MUST NOT accept the full selector language
(`-e 'kind:error text:foo'`). Selectors and needles have different result cardinality;
composing them into one predicate string creates an ordering semantics ("are filters
applied to matches, to items, or between needles?") that no user will predict. Composition
is expressed with the existing item filters (`-k`, `-s`, `--failures-only`), or with
`-x 'kind:error,has:foo'`.

**R2.5 (MUST)** `has:` and `-e` MUST produce identical match sets for the same needle.
`has:` is defined as "the item contains ≥ 1 match of NEEDLE", evaluated by the same
matcher.

**R2.6 (SHOULD)** The selector list splitter MUST accept `\,` as an escaped comma inside a
selector, and MUST NOT split on a comma that appears inside a regex group or quantifier.

Verified current behavior: `-x 're:a{2,3}'` splits on the comma into `re:a{2` and `3}`,
neither of which compiles as a regex, and `matches()` returns `false` on a failed compile —
so the user gets "no item matches" for a selector that is perfectly well formed. A silent
wrong answer, not an error. The same trap makes `-x 'has:re:a{2,3}'` unusable, which is the
main reason `-e` (no comma splitting) is the preferred surface for regexes.

**R2.7 (MUST)** `-e` and `-x` are mutually exclusive; supplying both MUST be a usage error
(exit 2), not a precedence rule.

---

### R3 — Needle kinds

Minimum viable set, and nothing speculative.

**R3.1 (MUST)** Literal substring, case-sensitive.

**R3.2 (MUST)** Literal substring, case-insensitive (`-i/--ignore-case`).
*Fold ASCII only* (`A-Z` ↔ `a-z` on raw bytes). Non-ASCII case folding requires
`re:(?i)…`; this MUST be documented, because the alternative — a full Unicode simple-case
folding table on raw bytes — is slow, wrong for byte sequences that are not valid UTF-8,
and not what a log scanner needs.

**R3.3 (MUST)** Regex, using the `regex` crate (already a dependency), compiled over
`regex::bytes` so spans index raw bytes. `-i` MUST apply to regexes as `(?i)`.

**R3.4 (MUST)** Multiple needles, **OR** semantics: repeated `-e` matches files/lines
containing *any* needle. This mirrors `grep -e`.

**R3.5 (MUST)** Word-boundary match (`-w/--word`) for literal needles: the match is
accepted iff the byte before `start` and the byte at `end` are both absent-or-not-word,
where *word* is `[A-Za-z0-9_]`. Unicode word boundaries require `re:\b…\b`; documented.

**R3.6 (MUST)** Negation, **line** granularity (`--not NEEDLE`): a match is discarded when
the line containing it also matches the negated needle. This is `grep -v` semantics —
explainable in one sentence and testable in one assertion. A file-level or item-level
negation is expressed with item filters instead.

**R3.7 (SHOULD)** Conjunction across needles (`--all`): an item matches when it contains at
least one match for *every* needle. Conjunction is inherently item-scoped (a single match
cannot satisfy two needles unless they are equal), so `--all` MUST switch output to
per-item grouping (R5.4) and MUST NOT be mixed into per-match output.

**R3.8 (MUST NOT)** Lookaround, backreferences, or PCRE syntax. The `regex` crate does not
support them; an unsupported construct MUST produce a clear compile error naming the
offending pattern, not a silent no-match.

**R3.9 (MUST NOT)** Fuzzy, semantic, embedding, or "approximate" matching. Out of scope by
design: this tool reports coordinates, and a coordinate for a fuzzy hit is a coordinate for
something the user did not ask for.

---

### R4 — Ordering and ranking

**Decision: results are ordered positionally (file order, then ascending byte offset).
There is no relevance ranking, and BM25-style scoring is a non-goal for this tool.**

**R4.1 (MUST)** Within a file, matches MUST be returned in ascending byte order.

**R4.2 (MUST)** Across files, results MUST be returned in walk order (which `walk::expand`
already makes deterministic by sorting paths). Cross-file ordering MUST NOT depend on
match counts, timing, or hash iteration order.

**R4.3 (MUST NOT)** No relevance score, no BM25/TF-IDF, no "best match first".

Justification — this is a real tradeoff and the wrong choice is easy to make:

1. **The coordinates are the ranking.** A reader reconstructing context wants to read
   `ci-1283.log` from line 2743 onwards, and then line 5895 onwards. Ranked output
   destroys locality: two hits in one item arrive non-adjacently, and the caller has to
   re-sort to reconstruct the file. Positional order is *already* the useful order.
2. **Scoring needs corpus statistics.** IDF requires term frequencies over the whole
   corpus. That means a complete first pass over every file before emitting any result —
   incompatible with the streaming, per-file render loop the tool uses, and with the
   single-pass performance requirement in R12. A search that must read everything twice to
   rank is worse than grep for every interactive use.
3. **Determinism.** Positional order is stable across runs and reproducible in tests and
   diffs. BM25 scores change when any file in the corpus changes, which makes output
   unstable in exactly the scenario (`Agent Reader dir/`) where stability matters most.
4. **The failure mode is invisible.** A ranking bug looks like a good result set with one
   relevant hit missing from the top N. A positional bug is a missing coordinate, which is
   immediately obvious. Prefer the failure mode you can see.
5. **grep-like by default, deliberately.** Every tool a user might substitute for this one
   returns file order. Matching that expectation means search output can be piped, diffed,
   and re-read without surprises.

**R4.4 (MAY)** A `--sort=count` mode that orders files by match count descending, ties
broken by path, is permitted as a *presentational* convenience. It MUST NOT be the default
and MUST NOT be described as relevance.

**R4.5 (MUST)** When results are truncated (R5.5), truncation MUST take the **first N in
positional order** and MUST report the true total. Truncation MUST NOT sample,
round-robin across files, or bias toward short files.

---

### R5 — Match multiplicity

**Decision: one result per match by default; per-item grouping is a mode, not the default.**

**R5.1 (MUST)** Default output is **one record per match**. A needle occurring 50 times in
one item yields 50 records.

Justification: item spans in this tool are frequently enormous — `ci-1283.log` contains a
`JOB LOG:` item spanning lines 30–2956 (485 KB). One result per item would collapse 50
occurrences into a single coordinate and force the caller to re-search the item to find the
rest, defeating the purpose. General rule: when items are regions that can be arbitrarily
large, the match must be the unit.

**R5.2 (MUST)** Every match record carries its own span, its line range, and its
`item_index`. Per-match output therefore satisfies every per-item query as well, by
grouping on the client side.

**R5.3 (MUST)** Matches reported for a single needle MUST be non-overlapping and MUST be in
ascending order. After a match ending at `e`, the next candidate starts at `e`
(leftmost-first; empty matches advance by one character, not one byte, so a zero-width
match can never land mid-codepoint).

**R5.4 (SHOULD)** `--group-by-item` MUST produce one record per item containing
`{ item_index, match_count, matches: [...] }`, plus a file-level `items_with_matches`
count. This is the mode a token-conscious consumer wants when it only needs "which items
mention X".

**R5.5 (MUST)** A per-file match cap (`--max-matches`, default **200**, `0` = unlimited)
MUST be applied, and the output MUST always report `total_matches` (pre-cap),
`returned_matches` and `truncated: true|false`.

The default is deliberately not unlimited. Agent Reader exists to make reading cheap; a search
on a 2.2 M-line log where every line matches would otherwise emit 2.2 M snippets into a
context window. The cap is safe because it is *reported*: a caller that wants everything
passes `--max-matches 0` or raises the cap.

**R5.6 (MUST)** Zero-width matches MUST be supported and MUST terminate. A regex such as
`^` yields one match per line position it can match; `x*` yields one per position. A
pattern that can match empty MUST NOT cause an infinite loop or a panic (the classic regex
bug; needs an explicit test).

**R5.7 (MUST)** A match MAY span multiple lines (e.g. a regex with `(?s)`). When it does,
`lines` MUST report first and last line, and the snippet MUST cover all lines touched.

---

### R6 — Snippet extraction

**R6.1 (MUST)** Each match record MUST include a snippet: the line(s) touched by the match,
widened by `-C/--context N` lines on each side (default `N = 0`, i.e. the matched line(s)
only).

Default is "the line", not "nothing": a bare offset is not reviewable without a second
lookup, and the whole point is to answer the question in one read.

**R6.2 (MUST)** The snippet MUST report its own span (`snippet.bytes`, `snippet.lines`) and
the invariant `match.span ⊆ snippet.span` MUST hold for every record.

**R6.3 (MUST)** The snippet MUST be clamped to the file boundaries and MUST NOT be clamped
to the enclosing item. Context is a property of the *file*, not of the item; clamping to
the item hides the surrounding lines precisely where a diagnostic sits at an item's first
line. Both spans are reported, so a consumer that wants item-clamped context can intersect
them itself.

**R6.4 (MUST)** Snippet text MUST be capped (`--snippet-bytes`, default 2048) to survive
pathological lines. If the match itself is longer than the cap, the cap MUST be raised to
`match_len + 64` so the match is never truncated. Truncation MUST be recorded as
`snippet.truncated: true` and indicated in text output.

**R6.5 (MUST)** `--no-snippet` MUST omit snippet text and keep snippet coordinates. The
match span is never omitted.

**R6.6 (MUST)** Snippet text for invalid UTF-8 MUST be rendered lossily (U+FFFD) for
display, while snippet and match spans MUST retain raw byte offsets (R1.2). Lossiness is a
display concern, not a coordinate concern.

---

### R7 — Coordinates and invariants

**R7.1 (MUST)** Every reported span — match, snippet, item — MUST index the **original
file bytes**. This requires `Source` to retain the bytes it read.

Pseudo-shape (illustrative, not prescriptive):

```rust
impl Source {
    pub fn bytes(&self) -> &[u8];                 // original bytes as read
    pub fn slice_bytes(&self, s: Span) -> &[u8];  // never panics; clamped
    pub fn slice(&self, s: Span) -> &str;         // lossy view for display
}
```

**R7.2 (MUST)** All span arithmetic in summarizers and in search MUST derive from the byte
buffer. The lossy `String` MUST NOT be used to compute any offset, line start, or span.
Where a summarizer wants text for a *label*, lossy conversion is fine — a label is display.

**R7.3 (MUST)** `Source::from_bytes` (currently private) MUST be the single construction
path for both file and stdin input, so the byte-fidelity fix applies uniformly. It MUST be
`pub`, or the library MUST otherwise expose a from-bytes constructor, so callers can search
in-memory buffers and tests can construct non-UTF-8 sources.

**R7.4 (MUST)** For every match: `match.span ⊆ item.span` for its `item_index`, and
`match.span ⊆ ancestor.span` for every ancestor. This is a mechanically checkable
consistency property and MUST have a property test over a real corpus, including at least
one file with invalid UTF-8.

**R7.5 (MUST)** Match coordinates MUST be reported in three redundant forms, because
different consumers want different ones and they are all cheap to derive from the line
index:
- `bytes: [start, end)` — absolute, for slicing;
- `lines: [first, last]` — 1-based inclusive, for scrolling and `git log -L`;
- `col_bytes` (1-based byte column within `lines[0]`) and `col_chars` (1-based character
  column) — for editors, LSP-shaped consumers, and human output. When the line is not
  valid UTF-8, `col_chars` MUST equal `col_bytes` and this MUST be documented; a
  character-index implementation silently drifting on unicode is the exact bug class
  `docs/usage.md` documents fixing for extraction.

**R7.6 (MUST)** A match at end-of-file (`offset == bytes.len()`, e.g. a zero-width match at
EOF) MUST be reported with the last line and MUST NOT panic or produce an out-of-range
span.

---

### R8 — Interaction with existing flags

**R8.1 (MUST)** Pipeline order MUST be: **summarize → search (over the full file) → item
filters → caps → render.** Search MUST run before `max_items` truncation and before
severity/kind/failures filtering.

This is a correctness requirement, and it is currently violated for `-x`: today `-n` is
applied before selection, so `Agent Reader -x d -n 2 t.hs` on a 4-item file exits 1 with "no
item matches" for an item that plainly exists. Verified. If search inherited that ordering,
`-e X -n 20` would silently hide matches — the worst possible failure for a search tool,
because the user cannot distinguish "not there" from "not in the first 20 items".

**R8.2 (MUST)** `-k/--kinds`, `-l/--log-level`, `--failures-only` and `--no-noise` filter
on the **enclosing item**. A match is kept iff its chain of enclosing items is kept.

Caveat the implementation must be honest about: `--no-noise` and the Markdown heading-level
selection are applied **inside** the summarizer (`SummaryOptions::include_noise`,
`markdown.rs`), so they remove items before search runs at all. Their effect is therefore
"no such item exists", not "the item was filtered out" — a match inside a dropped item ends
up *unattributed*, and R8.3 then drops it as an unattributed match when any item filter is
active. That is the right end result (the user asked to see only errors), but the counter
must not double-report it as both `filtered` and `unattributed_dropped`. Attribution counts
and filter counts MUST be mutually exclusive and MUST sum to the number of matches removed.

**R8.3 (MUST)** When an item-level filter is active, unattributed matches MUST be dropped
(a match with no item cannot be of kind `error`). The number dropped MUST be reported as
`unattributed_dropped`.

**R8.4 (MUST)** `-n/--max-items` retains its meaning of "max items", applied to the item
records emitted under `--group-by-item` and to the attributed item set in per-match mode;
it MUST NOT be silently reinterpreted as a match cap. Match capping is `--max-matches`
(R5.5). Two caps, two flags, both reported.

**R8.5 (MUST)** `--failures-only` MUST NOT silently reduce the match set: matches it
removes MUST be counted in `filtered_by_failures`.

**R8.6 (MUST)** In search mode (`-e` present), a file whose format is not recognized MUST
NOT be an error and MUST NOT be skipped: it is searched without attribution (P3). The
existing "unrecognized format" diagnostic MUST NOT appear in search mode.

**R8.7 (MUST)** `-t/--type` still forces a summarizer, which affects attribution only, not
whether content is searched.

**R8.8 (MUST)** `-o/--output` MUST accept the same four values in search mode, with
search-appropriate rendering (R10).

**R8.9 (MAY)** `--code-only` restricts matches to regions that are not comments, string
literals, or fenced code blocks, using the format's existing mask.

The default is **off**: a user typing a needle knows what they typed, and searching for a
string inside a comment is legitimate and common (finding a TODO, finding a deprecated API
in haddock). Masking is *added* precision, not a correction.

Important: `--code-only` MUST have defined behavior for **every** format, per the standard
`docs/formats.md` sets for `--failures-only`. Logs have no comment syntax, so every byte is code and the flag is a
well-defined no-op there — and MUST NOT build a mask; Markdown masks fenced code blocks
(the code already computes this for heading detection); Haskell uses `Mask::haskell`. A
match is accepted iff every byte of `match.span` is unmasked, i.e.
`original[i] == masked[i]` for all `i` in the span. That definition is exact, cheap, and
testable, and it needs no per-line allocation.

Two details the definition forces out into the open:
- `Mask::haskell` also blanks **pragmas** (`{-# ... #-}`), so `--code-only` would hide
  matches inside pragmas. Pragmas are arguably code, and they are recorded separately in
  `Mask::pragmas()`, so a match whose span lies inside a recorded pragma span MUST be
  treated as code. Without this, `--code-only -e LANGUAGE` returns nothing, which is a
  confusing result for a flag whose name promises "code".
- The mask is an O(file) allocation (a full copy of the text). It MUST be built lazily and
  only when `--code-only` is passed, and it MUST NOT be built in the default path — R12.6's
  memory ceiling assumes no mask.

**R8.10 (MAY)** `--in-comments` — the complement of R8.9, "only inside masked regions".
Explicitly deferred; listed so the flag does not get invented ad hoc with different
semantics later.

---

### R9 — Multi-file and directory search

**R9.1 (MUST)** Directories are expanded by the existing walker with unchanged semantics
(build-dir skipping, hidden-file skipping, deterministic order, `--max-files` guard).

**R9.2 (MUST)** In search mode the walker MUST include files with unrecognized extensions,
i.e. `-e` implies `--all-files`.

Rationale: content search needs no summarizer, so restricting a search walk to files
Agent Reader can summarize would silently miss the `.rs`, `.yml`, `.json` and `.toml` files in a
repo — which are most of the files. Silently not searching a file is the "no matches" lie
again.

**R9.3 (MUST)** Results aggregate **per file**, in walk order, with per-file counts and
file-level totals. Cross-file ranking is explicitly not performed (R4).

**R9.4 (MUST)** A file that cannot be read MUST NOT abort the run. It MUST be reported on
stderr, counted in the JSON as a skipped entry with a reason, and MUST NOT affect the exit
code when at least one other file was searched.

**R9.5 (MUST)** `-` (stdin) MUST work with `-e`. The path MUST be reported as `<stdin>` and
spans MUST index the bytes read from stdin. The walker's `-` passthrough already supports
this; only the search path needs to not assume a path exists.

**R9.6 (SHOULD)** `-c/--counts` MUST emit `path<TAB>count` per file plus a total, and
nothing else. This is the cheapest possible answer to "does X appear anywhere in this
tree", the most common search question an LLM asks, and it costs one line of context
instead of N snippets. Files with zero matches MUST be omitted (like `grep -c` over a
filtered set) — the absence of a path is the information.

---

### R10 — Output shape

**R10.1 (MUST)** Search MUST have a single, additive JSON document, distinct from the
summary document. Search MUST NOT reuse `-o json`'s current multi-file behavior of emitting
concatenated top-level objects — that is not a valid JSON document, and a search consumer
needs one result set, not a stream it has to re-parse by hand.

**R10.2 (MUST)** The JSON document MUST be streamable: an implementation MAY write the
opening brace, then per-file records as they are produced, then the closing brace, without
buffering all matches. Deterministic key order is not required; stable key *presence* is.

**R10.3 (MUST)** Schema:

```jsonc
{
  "query": {
    "needles": ["re:DRIFT"],
    "ignore_case": false,
    "word": false,
    "not": [],
    "context_lines": 0,
    "code_only": false
  },
  "files": [
    {
      "path": "ci-1283.log",
      "format": "gha",            // null when not recognized (P3)
      "total_lines": 6152,
      "total_bytes": 1011529,
      "total_matches": 2,         // before --max-matches
      "returned_matches": 2,
      "truncated": false,
      "unattributed_dropped": 0,
      "filtered_by_failures": 0,
      "items": [                  // ONLY items referenced by a returned match
        { "index": 4, "kind": "failure",
          "label": "drift: frontend/e2e/fixtures/seal.css is not a copy of ...",
          "lines": [2743, 2743], "bytes": [469028, 469140], "depth": 0 }
      ],
      "matches": [
        {
          "bytes": [469057, 469062],
          "lines": [2743, 2743],
          "col_bytes": 30,
          "col_chars": 30,
          "text": "DRIFT",
          "snippet": {
            "bytes": [469028, 469140],
            "lines": [2743, 2743],
            "text": "2026-12-09T20:14:02.6633100Z DRIFT: frontend/e2e/fixtures/seal.css is not a copy of frontend/src/styles/seal.css",
            "truncated": false
          },
          "item_index": 4,
          "ancestors": [2]
        }
      ]
    }
  ],
  "total_files": 1,
  "files_with_matches": 1,
  "files_skipped": 0,
  "total_matches": 2,
  "returned_matches": 2,
  "truncated": false
}
```

**R10.4 (MUST)** `Match` is a **new type, alongside `Item`** — not a variant of it, and not
`Item` with `kind: "match"`.

Justification: `Item` is a labelled region with `kind`, `severity`, `depth`, `occurrences`
and merge semantics (`repeats` collapses duplicate diagnostics). Forcing matches into it
would (a) require inventing an `ItemKind::Match` that participates in `rank()` and
`kind_counts()` and therefore in text-report grouping and `--failures-only` logic, (b)
require stuffing needle/match/snippet data into `extras: BTreeMap<String,String>`, where it
is stringly-typed and unorderable, and (c) risk the dedup path merging matches — which must
never happen, since two matches are two positions. A parallel `Match` type costs one struct
and keeps both models honest.

Pseudo-shape:

```rust
pub struct Match {
    pub span: Span,               // original bytes
    pub item: Option<usize>,      // index into Summary::items
    pub ancestors: Vec<usize>,    // outermost-first
}
```

Snippet text and columns are derived at render time from `(source, span)` — never stored —
which is what keeps memory bounded (R12.5).

**R10.5 (MUST)** `matches[].item_index` MUST index `files[].items[]` in the same document,
and only referenced items MUST be emitted there. Repeating an item's label and coordinates
inside every match record would blow up output size quadratically for a widely-matching
item (a 485 KB `JOB LOG:` item with 200 matches would duplicate its metadata 200 times).

**R10.6 (MUST)** Text output MUST be grep-shaped and greppable:
`<path>:<line>:<col_bytes>: <snippet first line>`, with item attribution as a trailing
field, e.g.

```
ci-1283.log:2743:30: 2026-12-09T20:14:02.6633100Z DRIFT: frontend/e2e/fixtures/seal.css is not a copy of ...   [failure: drift: frontend/e2e/...]
```

Multi-file runs MUST print the existing `==> path <==` banner (or an equivalent file
header) and a per-file match count, matching `-o text` conventions.

**R10.7 (MUST)** `-o offsets` in search mode MUST emit one line per match:
`path<TAB>match_start<TAB>match_end<TAB>item_kind_or_dash<TAB>item_label`, so it stays a
drop-in for existing offsets consumers (same column count and meaning, plus `path`, with
`-` marking an unattributed match).

**R10.8 (MUST)** `-o labels` in search mode MUST emit `matched_text<TAB>path:line:col`,
mirroring the existing `label<TAB>path:start-end` shape.

---

### R11 — Exit codes and diagnostics

**R11.1 (MUST)**

| condition | exit |
| --- | --- |
| ≥ 1 match found | 0 |
| search complete, zero matches | 1 |
| invalid needle / invalid regex / usage error | 2 |
| I/O or other error that prevents any result | 2 |

**R11.2 (MUST)** Zero matches MUST print nothing to stdout for non-JSON formats (grep
semantics) and MUST NOT print an error. With `-o json` it MUST still print a valid document
with `total_matches: 0`.

**R11.3 (MUST)** Invalid needles MUST be validated **once, at startup, before opening any
file**, and MUST fail with exit 2 naming the offending needle. Scanning 10,000 files and
then failing on file 9,999 with a regex error is not acceptable.

**R11.4 (MUST)** An empty needle (`-e ''`, `-e 're:'`) MUST be a usage error (exit 2). An
empty literal matches at every position; supporting it would mean "return 2.2 M matches" by
accident.

**R11.5 (MUST)** Non-search behavior MUST NOT change exit codes. A summary with zero items
still exits 0; `-x` with no matching item still exits 1.

**R11.6 (MUST NOT)** A needle that fails to compile MUST NOT be treated as "matches
nothing". `select::matches` currently does exactly that (`Err(_) => false`), turning a
malformed selector into a confident empty result — indistinguishable from "not present".
That behavior MUST NOT be inherited by `has:` or `-e`.

---

### R12 — Performance and memory

Baselines measured for this document (release build, warm cache):

| operation | input | time |
| --- | --- | --- |
| `Agent Reader -l error` (summarize) | 162 MB / 2.2 M lines | 1.55 s (402 MB peak RSS) |
| summarize (`docs/usage.md` claim) | 139 MB / 545 k lines | 0.85 s |
| `grep -Fc` literal | 162 MB | 0.06 s |
| `grep -Ec` regex, literal prefix | 162 MB | 0.16 s |
| `grep -Ec` regex, no literal prefix | 162 MB | 0.21 s |
| naive byte-compare loop in Rust | 162 MB | 0.37 s |
| line-index pass only | 162 MB | 0.03 s |
| first-byte `position()` + compare (memchr shape, ~3 GB/s) | 162 MB | 0.05 s |
| the same, storing one `Span` per match (2.2 M spans) | 162 MB | 0.05 s, +35 MB RSS |

**R12.1 (MUST)** Literal search throughput MUST be ≥ **800 MB/s** on warm-cache input
(single needle, `memchr`-based first-byte scan then compare).

The floor is set above what a naive byte-by-byte comparison achieves (measured: 438 MB/s)
and well below what the memchr shape achieves (measured: ~3 GB/s), so the requirement fails
the implementation people reach for first and passes the one that is correct. A floor of
150 MB/s would be satisfied by an implementation nobody should ship.

**R12.2 (MUST)** Regex search throughput MUST be ≥ **400 MB/s** on the same input.

Measured reference: `grep -E` on this input runs at 770–1000 MB/s, and the `regex`
crate's literal prefilter lands in the same band, so 400 MB/s leaves headroom without being
a rubber stamp.

**R12.3 (MUST)** End-to-end, `Agent Reader -e X -l error big.log` on a 139 MB / 545 k-line log
MUST stay under **3 s** and SHOULD stay under **1.5 s** — i.e. the search pass MUST NOT
cost more than roughly one extra summary pass. The tool's selling point is "0.85 s on a
139 MB log"; a search that makes the common case 10 s is a regression in the feature's own
value proposition.

**R12.4 (MUST)** Single pass per file. Search MUST NOT re-scan the file once per needle;
multi-needle literal sets MUST be combined (`aho-corasick`, already in the dependency tree
via `regex`) or scanned in one pass. MUST NOT re-scan per context window, per snippet, or
per filter.

**R12.5 (MUST)** No per-line allocation. The search loop MUST NOT allocate a `String` or
`Vec` per line. Matches are stored as `Span`s (16 bytes); snippet text is materialized at
render time from `(source, span)`. `--max-matches 0` on a file where every line matches is
the stress case: it must be linear in input plus 16 bytes per match.

**R12.6 (MUST)** Peak RSS for a default search over the 162 MB baseline input MUST NOT
exceed the summary baseline by more than **64 MB**.

**R12.7 (SHOULD)** Search on `regex::bytes` so no UTF-8 validation pass is required ahead
of matching (validation is already paid once by `Source`), and so spans are produced
directly in the coordinate space that is reported.

**R12.8 (MUST NOT)** No on-disk index or cache. An index is a correctness liability (stale
after any edit), a privacy liability (persisted copies of searched files), and unnecessary:
grep-class throughput on a 139 MB file is sub-second.

---

### R13 — Edge cases and failure behavior

**R13.1 (MUST)** Empty file: zero matches, exit 1 (non-JSON) / valid document (JSON). No
panic.

**R13.2 (MUST)** Binary / non-UTF-8 files: MUST be searched as raw bytes and MUST NOT be
skipped or auto-detected as binary. A build log with a few stray bytes is not a binary
file, and "we decided not to search it" is a silent lie. `--binary=skip` is a MAY for a
future version; heuristics MUST NOT be introduced by default.

**R13.3 (MUST)** NUL bytes and every other byte value MUST be searchable literally.

**R13.4 (MUST)** A needle containing newlines MUST work (a literal needle may span lines;
the regex crate handles `\n` naturally).

**R13.5 (MUST)** Matches MUST NOT be dropped, deduplicated, or merged. Identical needles at
different positions are different results. (Contrast: `Item` merges duplicates into
`occurrences`/`repeats`. `Match` must never do this.)

**R13.6 (MUST)** A pathological regex MUST be bounded by the `regex` crate's linear-time
guarantee; the implementation MUST NOT swap in a backtracking engine.

**R13.7 (MUST)** An empty file, a one-byte file with no newline, and a file ending without a
newline MUST all produce in-range spans (reuse the existing `line_end`/`line_of` clamping,
and cover the final-line-without-terminator case for match spans specifically).

**R13.8 (MUST)** `--code-only` on a format with no comment syntax MUST be a documented,
well-defined no-op (every byte is code), not an error and not an undeclared silent ignore
(R8.9).

**R13.9 (MUST)** If the enclosing item's span is itself wrong (overlapping items exist in
the wild: `ci-1283.log`'s `job` item contains `step`/`failure`/`error` items), attribution
MUST still be deterministic (R1.3) and MUST NOT panic.

---

### R14 — Backward compatibility

**R14.1 (MUST)** Search MUST be opt-in. With no `-e` and no `has:` selector, output for
every existing invocation MUST be byte-identical.

**R14.2 (MUST)** No existing flag may change meaning. `re:`/`regex:` stay label-scoped
(R2.3). `-n` stays an item cap (R8.4). `-x` gains one selector form (R2.2).

**R14.3 (MUST)** The byte-fidelity fix (R1.2/R7) deliberately changes reported offsets for
files that are not valid UTF-8. This MUST be called out in the commit message and the
release notes as a bug fix that changes output, because a caller who sliced files with the
old offsets got wrong bytes and needs to know the numbers moved. For valid UTF-8 files (the
overwhelming majority) output is unchanged.

**R14.4 (MUST)** The library API MUST be additive: a new find function, a new `Match` type,
new `Source` accessors. No existing public signature may change.

**R14.5 (SHOULD)** `SummaryOptions` SHOULD NOT grow search fields. Search is a separate
phase with its own options struct (`FindOptions`), because a summarizer has no business
knowing a needle.

---

## 5. Non-goals

Explicit, so they are not re-litigated:

1. **Relevance ranking** (BM25, TF-IDF, learned scoring) — R4.3.
2. **Fuzzy / semantic / embedding search** — R3.9.
3. **Persistent index or cache** — R12.8.
4. **Binary detection heuristics** — R13.2.
5. **`.gitignore`-aware walking** — pre-existing walker semantics, unchanged by this work.
6. **PCRE features** (lookaround, backreferences, recursion).
7. **Replace / refactor / rewrite** — this is a read-side tool. It reports coordinates; it
   does not edit.
8. **Syntax highlighting or ANSI-colored matches** in text output.
9. **Searching item metadata as content** — R1.7.
10. **Unifying the summary JSON's multi-file output** into one document. It has the same
    invalid-JSON shape that R10.1 forbids for search; fixing it is a separate,
    behavior-changing cleanup (MAY follow-up, not part of this work).
11. **Cross-file ranking** — R4.2.
12. **An interactive/TUI mode.**

---

## 6. Conformance checklist

Each requirement above needs a test. The checks that matter most, in order:

1. **Byte fidelity (R1.2, R7.4)** — a file with invalid UTF-8; assert
   `file_bytes[match.bytes[0]..match.bytes[1]] == expected` for every match, and
   `match.span ⊆ item.span` for every attributed match. This test fails today.
2. **Ordering (R4.1)** — assert matches ascend by `bytes[0]`, including across items and
   across needles.
3. **Pipeline order (R8.1)** — assert `-e d -n 2` still finds `d` in a 4-item file (the
   current `-x` ordering bug, as a regression test).
4. **Unification (R2.5)** — assert `-x 'has:re:X'` and `-e 're:X'` select the same items for
   a fixture with matches in, between, and outside items.
5. **No matches (R11.1, R11.2)** — exit 1, empty stdout, valid JSON document.
6. **Zero-width (R5.6)** — `-e 're:^'` and `-e 're:x*'` terminate and produce one match per
   line position.
7. **Unattributed (R1.4, R8.3)** — a match in a file with no recognized format is reported
   with `item_index: null` and `format: null`; with `-k error` it is dropped and counted.
8. **Snippet bounds (R6.2, R6.4)** — a match on the first line of an item gets context from
   the previous *file* line, not item-clamped; a line longer than `--snippet-bytes` is
   truncated with the flag set, and an over-long match is never truncated.
9. **Truncation (R5.5, R4.5)** — a file where every line matches: `--max-matches 5` returns
   the first 5 by position and reports the true total.
10. **Non-UTF-8 snippet (R6.6)** — snippet text lossy, spans raw.
11. **Performance (R12)** — a benchmark asserting the throughput floors on a generated
    fixture, run in CI on the release profile (not per-commit if too slow).
12. **Multi-file (R9.3, R9.6)** — counts mode, and walk-order aggregation over a tree
    fixture.
13. **Code-only (R8.9)** — on a Haskell fixture, a match inside a comment is found by
    default and hidden by `--code-only`; on a log fixture the flag changes nothing.

---

## 7. Shape of the change

Not a design, just a map so the work lands in the right files and the estimate is not a
guess:

| file | change |
| --- | --- |
| `src/source.rs` | retain raw bytes; `bytes()`, `slice_bytes()`; `from_bytes` public; **all line/span arithmetic moved onto the byte buffer** (R7.1–R7.3). This is the one invasive change: every summarizer currently computes offsets from `&str`, and the fix is to compute them from `&[u8]`. The mask and line index already preserve byte positions, so the edits are mechanical but they touch all four `lang/` modules. |
| `src/find.rs` (new) | `Needle` (parse + compile once), `FindOptions`, `find(source, item_index, opts) -> Vec<Match>`; the single scan. Literal path via `memchr`, multi-needle via `aho-corasick`, regex via `regex::bytes`. |
| `src/match.rs` or `src/item.rs` | the `Match` type (R10.4) + attribution (`item`, `ancestors`) and the attribution order (R1.3). |
| `src/select.rs` | `Selector::Has(Needle)`; escaped-comma splitting (R2.6); compile-once validation so a bad pattern errors instead of matching nothing (R11.6). |
| `src/summarize.rs` | nothing, if R14.5 holds. `SummaryOptions` stays summarizer-facing. |
| `src/output.rs` | `render_find(...)` for text/json/labels/offsets (R10). Deliberately a separate renderer, not a branch inside `render`. |
| `src/main.rs` | `-e`, `-i`, `-w`, `-C`, `-c`, `--not`, `--max-matches`, `--group-by-item`, `--in-items`, `--no-snippet`, `--code-only`; startup needle validation (R11.3); the pipeline reorder (R8.1); `-e` implies `--all-files` (R9.2). |
| `src/walk.rs` | no change. |
| `tests/` | a fixture set including at least one invalid-UTF-8 file, one file where every line matches, and one file with matches inside / between items. |

Sequencing note: **R7 (byte fidelity) is a prerequisite, not a parallel workstream.** The
`match.span ⊆ item.span` invariant is unprovable while item spans index a lossy copy, so the
`Source` change should be its own commit (tests pass before and after; no new flags) landing
before `find.rs`.

Landmine found while mapping this, unrelated to search but in the way: **there are two
`Summary` types** — `crate::Summary` in `src/lib.rs` (the one every summarizer returns) and
a second `crate::item::Summary` in `src/item.rs`, which is dead internally but *public*, so
it is part of the library API and a consumer can import the wrong one and get a type that
nothing produces. Anyone adding the search result model to the existing JSON/render code
will hit this. Deleting the duplicate is a non-behavioral cleanup and SHOULD be folded into
the `Source` commit rather than mixed into search.

---

## 8. Open questions for Mighty

These I could not settle from the code and the prior discussion, and they change the surface
in ways I don't want to guess at:

1. **Default `--max-matches`.** I chose 200/file, on the grounds that Agent Reader is a
   context-economy tool and 2.2 M snippets is never wanted. But a grep-minded user will read
   a cap as a bug even with `truncated: true`. Unlimited-by-default with the count reported
   is the other defensible answer. Your call.
2. **Flag names.** `-e/--find` vs `--grep` vs `-g`; `--not` vs `-v`; `--code-only` vs
   `--no-comments`. I picked names that don't collide and that echo grep where the semantics
   match, but this is taste and it's cheap to change now and expensive later.
3. **`has:` vs a scope modifier.** I unified by making the needle language reachable from
   `-x` through `has:<needle>`. The alternative is a scope flag (`-x re:X --in content`)
   which reads better but reintroduces two switches for one concept. If you'd rather have
   the flag, it's a one-paragraph change to R2.
4. **Does `--failures-only` belong in search at all?** It is implemented for every format
   and R8.3/R8.5 make it honest, but "search the whole file, then pretend only 14 items
   exist" may be a combination nobody wants. I kept it because dropping it would make the
   flag's behavior depend on another flag's presence.
5. **Whether to fix the lossy-offset bug now or in the search commit.** R7 ties them
   together (the `match.span ⊆ item.span` invariant forces it), but it is a behavior-changing
   fix to shipped output. If you want it isolated, the search work depends on it and must
   land after.

---

## 9. Decisions most likely to be contested

Recorded here so the argument is on the record, not just the outcome:

- **No relevance ranking (R4.3).** The strongest counter is that a cross-file search over
  2,000 files wants the best file first. I still reject it: the cost is a full corpus pass
  before any output, non-deterministic output, and an invisible failure mode, against a
  benefit the caller can get by sorting on the per-file counts we already report.
- **`re:` keeps meaning "label regex" (R2.3).** The counter is that the wart will bite
  someone forever. I reject the rename because it silently changes existing behavior: a
  loud, ugly, documented wart beats a quiet semantics change.
- **One result per match, not per item (R5.1).** The counter is that per-item output is
  smaller and matches the item-centric rest of the tool. I reject it because items here are
  up to 485 KB, so per-item output throws away the coordinate that makes the result
  actionable.
- **Attribution never filters existence (R1.4).** The counter is that unattributed matches
  are noise. I reject it because "no matches" when there is a match is the one answer a
  search tool may never give.
