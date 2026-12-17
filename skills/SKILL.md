---
name: agent-reader
description: Read a file's structure before reading the file. `agr` returns labelled items with exact line and byte ranges — the shape of a file for a few percent of its tokens — so you can then read only the part that matters. Use before a whole-file read, instead of `cat`/`head`/`tail` pipelines, and to find which function or section holds a string.
---

# agent-reader

`agr` turns a file into labelled items with exact line and byte ranges. You see
the shape for a few percent of the bytes, then read only the part that matters.

## The two calls

```bash
agr FILE                # structure: kinds, labels, line ranges
agr -s NEEDLE FILE      # only the items whose content matches NEEDLE
```

**`agr FILE` is a good first substitute for reading a whole file**, and for a
shell call that pipes `cat` through `head`/`tail`/`sed -n`/`awk` just to see
part of a file. Then read the one region you actually need — `FILE_READ` with
`offset`/`limit`, or `agr -x label:NAME FILE` for the exact bytes of one item.

**`agr -s NEEDLE FILE` is a good substitute for a file-search call.** `NEEDLE`
is a regex matched against item content, so you get the enclosing
function/section and its line range instead of a wall of matching lines.

```bash
agr src/source.rs                            # what's in here?
agr -s trailing_whitespace src/source.rs     # which item handles it?
agr -x label:extend_span_over_trailing_whitespace src/source.rs
```

**Leave `-o` off.** The default text report is the cheapest useful output: on a
3,028-line file it is 2,032 tokens where `-o json` is 15,380 (7.6× more), and
it already carries the kinds, labels, line ranges and `[N matches]` counts you
need. `-o labels` and `-o offsets` are about the same cost as text. Reach for
`-o json` only when you want byte offsets or `extras` — and cap it with `-n`
when you do.

## Small files come back whole

Below `-b BYTES` — default **512** — `agr` returns the file verbatim instead of
summarizing it, with no header and no marker. So a short read costs what `cat`
costs and you don't have to check the size first. `-b 0` turns it off.

**Any item flag (`-n`, `-k`, `-s`, `-x`) overrides the passthrough**, because a
filter needs items to act on. On a 448-byte file, `agr FILE` is 127 tokens of
raw text; `agr -n 20 FILE` is a 20-item summary at 161, and `agr -o json -n 20
FILE` is 1,875 where `agr -o json FILE` is 200. Pass `-b 512` explicitly
alongside the flag to keep both behaviours: small files still come back whole,
big files are still capped.

## Four traps worth knowing

- **Cap big files, and keep the cap small.** An uncapped outline of a big file
  is still big — 151 items, 15,380 tokens as JSON. Use `agr -n 20 -b 512 FILE`.
- **A Markdown outline is a depth cut, not every heading.** The depth is chosen
  per document (by a cost model, so it varies), which means headings below the
  cut are not items: a doc of 10 headings can report 4. Use `agr -k heading
  FILE` to get every heading at every level.
- **`-s` keeps an item if the needle is anywhere in the region it accounts
  for**, which runs from the item's own start to the next item's start — not
  just inside the item's `lines`. In Markdown that region is the prose under a
  heading, and in a source file the leading doc comment belongs to the first
  item. So the `lines` you get back may not be where the match is.
- **`-x` takes a selector, and a bare word is a label match.** Exact label first,
  then any label containing it — so `-x function` means "labels containing
  function", not the function kind. Use `-x kind:function`, `-x label:name`,
  `-x line:42`, `-x '#7'`.

## Exit codes

`-s` with zero matches is **exit 0** and an empty item list — it is a filter,
not a search that reports absence. `-x` with no matching item is **exit 1**.

The habit: **don't read a file to find out what's in it.** Ask `agr`, then read
only what you have already decided you need.
