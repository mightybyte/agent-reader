# Language Implementation Guide for agent-reader

## Architecture

agent-reader is a Rust tool (`agr` binary) that summarizes source files into
navigable items with byte offsets. Each language gets a summarizer in
`src/lang/<lang>.rs`, registered in three places:

1. `src/lang/mod.rs` — `pub mod <lang>;`
2. `src/summarize.rs` — import in `use crate::lang::{...}`, add to `all()`,
   and add extensions to `detect_by_exact_path` and `detect_by_path`.
3. `src/find.rs` — already done (search infrastructure)

## The Pattern (follow exactly)

Each summarizer follows this pattern (see `src/lang/rust.rs` or
`src/lang/python.rs` for full examples):

```rust
pub struct <Lang>;

impl Summarize for <Lang> {
    fn name(&self) -> &'static str { "<lang>" }
    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary {
        let mask = Mask::c_family(source.text()); // or custom mask
        let mb = mask.masked().as_bytes();
        // ... scan for declarations ...
        // ... build items ...
        Summary::new(source, self.name(), items)
            .with_metadata("language", "<lang>")
    }
}
```

## C-family masker

`Mask::c_family(text)` is already implemented in `src/scan.rs`. It handles:
- `//` line comments
- `/* */` block comments (non-nesting)
- `"..."` string literals (with `\` escapes, ends at newline if unterminated)
- `'...'` char literals

Use this for: C, C++, C#, Go, Swift, Java (already done), PHP, Dart, Kotlin.

For languages with different comment/string syntax (Ruby, Lua, R, SQL), you
need to add a custom masker or use `Mask::none()` if the language has no
comments/strings that would confuse a scanner (rare — most do).

## Item kinds

Use existing `ItemKind` variants where possible:
- `Class` — class/struct/record declarations
- `Interface` — interface/protocol/trait declarations
- `Enum` — enum declarations
- `Function` — top-level functions
- `Method` — methods inside a class/type
- `Variable` — constants/fields
- `Import` — import/use/include statements
- `Module` — package/namespace/module declarations
- `Struct`, `Trait`, `Impl`, `Mod`, `MacroRules`, `Static` — Rust-specific
- `TypeDecl` — type aliases
- `Namespace` — namespace declarations

If you need a new `ItemKind`, add it to `src/item.rs` in the enum, `ALL`
array, `as_str()`, and `rank()`.

## Key utilities in scan.rs

- `collapse(s)` — collapse whitespace to single spaces
- `truncate(s, max)` — truncate on char boundary with ellipsis
- `blank(out, start, end)` — replace bytes with spaces (preserving newlines)

## Key utilities in source.rs

- `Source::from_text(s)` — create from text
- `source.text()` — decoded text for scanning
- `source.raw_bytes()` — original bytes
- `source.slice(span)` — decoded text for a span
- `source.line_of(offset)` — 1-based line number
- `source.line_end(line)` — byte offset of end of line

## Detection registration

In `detect_by_exact_path` (the authoritative extension→summarizer map):
```rust
"<ext>" => Some(Box::new(<lang>::<Lang>)),
```

Also add the same line to `detect_by_path` (used by the walker).

## Test fixtures

Create `tests/fixtures/<lang>/<name>.<ext>` with realistic code exercising:
- All declaration kinds the summarizer reports
- Comments and strings containing fake declarations
- Nested structures (classes inside classes, methods inside classes)
- Imports/package declarations

## The no-gaps test

`tests/lang_agnostic.rs` has `SUPPORTED_EXTENSIONS` — add your extensions
there. The test `every_supported_extension_is_detected` verifies each
extension is recognized by `detect_by_exact_path`.

## Search test

`tests/lang_agnostic.rs` has `search_match_counts_match_ripgrep` which
verifies `agr -s <pattern>` match counts equal `rg --count-matches` on
every fixture. This runs automatically on all fixtures.

## Build and test commands

```bash
export PATH="$HOME/.cargo/bin:$PATH"
cd agent-reader
cargo build 2>&1
cargo test 2>&1
cargo run -- tests/fixtures/<lang>/<file> 2>/dev/null
```

## Branch strategy

Each language is implemented on the `lang-expansion` accumulator branch
directly. Commit with `git add -A && git commit -m "feat: <Lang> summarizer"`.

## Popularity order (implement in this order)

1. Java ✅ (done)
2. C — .c, .h
3. C++ — .cpp, .cxx, .cc, .hpp, .hxx, .hh (also .h, shared with C)
4. C# — .cs
5. SQL — .sql
6. PHP — .php
7. Go — .go
8. Kotlin — .kt, .kts
9. Lua — .lua
10. R — .r, .R
11. Ruby — .rb
12. Swift — .swift
13. Dart — .dart
