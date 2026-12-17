# Development

The source layout, how to build and test, and what CI enforces.

## Layout

```
src/
  source.rs       Source + Span: byte-offset primitive, line index
  item.rs         Item, ItemKind, Severity
  scan.rs         Comment/string masking, depth-aware scanning, helpers
  summarize.rs    Summarize trait, options, detection
  output.rs       text / json / labels / offsets rendering
  select.rs       selector parsing and byte extraction
  walk.rs         directory walking
  passthrough.rs  `-b` / `--cat-below`: print small files verbatim
  lang/
    adaptive.rs   the depth-cost model Markdown, HTML and CSS share
    diff.rs       unified diff / patch: files and hunks
    haskell.rs    top-level declarations
    javascript.rs TypeScript / JavaScript declarations
    nix.rs        Nix attributes, let bindings, inherits and includes
    python.rs     Python declarations
    rust.rs       Rust items, with fns nested under their impl
    gha.rs        GitHub Actions run / job logs
    ci.rs         build + CI logs
    markdown.rs   heading outline
    html.rs       HTML regions and headings
    css.rs        CSS rules and at-rules, grouped by subject
    json.rs       JSON/JSONL keys, with a real parser
    shell.rs      functions, case arms, includes, command runs, banners
    java.rs       Java types and their members
    c.rs          C functions, structs, enums, typedefs, macros
    cpp.rs        C++ as C, plus classes and namespaces
    csharp.rs     C# namespaces, types, methods, properties
    sql.rs        top-level SQL statements
    php.rs        PHP namespaces, types, functions, methods
    go.rs         Go functions, types, vars and consts
    kotlin.rs     Kotlin funs, classes, objects, typealiases
    lua.rs        Lua functions, locals, requires
    r.rs          R functions and assignments
    ruby.rs       Ruby defs, classes, modules, requires
    swift.rs      Swift funcs, types, protocols
    dart.rs       Dart classes, enums, typedefs
    yaml.rs       YAML keys as a tree, with block scalars skipped
    text.rs       the fallback: blank-line sections
examples/
  compare.rs      custom summarizer vs the `text` fallback, per roadmap §4
  invariants.rs   the span invariants, checked on whatever it is pointed at
```

Adding a format means implementing `Summarize` (two methods) and registering it
in `summarize::all`.

## Build

```
cargo build --release      # produces target/release/agr
cargo test
```

The crate is `agent-reader`; the binary is `agr` (set via `[[bin]]` in
`Cargo.toml`), so the command stays short without claiming the taken `agr`
crate name.

## Continuous integration

[`.github/workflows/ci.yml`](../.github/workflows/ci.yml) runs on every push to
`main` and every pull request:

- **test** — `cargo build --locked --all-targets`, `cargo test --locked
  --all-targets` and the doc tests, on Ubuntu and macOS.
- **coverage** — the same suite under
  [`cargo llvm-cov`](https://github.com/taiki-e/cargo-llvm-cov), which writes an
  `lcov.info` tracefile. The per-file table goes into the run's job summary, and
  both the tracefile and the table are attached as the `coverage` artifact. The
  build fails if total line coverage drops below 90%.

To reproduce the coverage run locally:

```
rustup component add llvm-tools-preview
cargo install cargo-llvm-cov --locked
cargo llvm-cov --lcov --output-path lcov.info    # the tracefile CI uploads
cargo llvm-cov --html                            # or a browsable report in
                                                 # target/llvm-cov/html/
```
