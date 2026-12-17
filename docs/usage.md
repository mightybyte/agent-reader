# Usage

The command line, the item model behind it, and the two features that go past
summarizing: `--extract` and `--search`.

Three things to know before reading on:

- An **item** is a region of a file with a kind, a label, a line range and a
  byte range. Both coordinate systems are exact.
- **Small files are printed verbatim.** Under 512 bytes a summary costs more
  than the file, so `agr` is `cat` there.
- **`-k`, `-s` and `-x` compose.** Kind, content and position are three
  independent tests on an item.

## The command line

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
section; see [the import list is one item](design.md#the-import-list-is-one-item).
