//! The format-agnostic item model.
//!
//! A summary is a list of [`Item`]s. Each item is a labelled, addressable
//! region of the file: a caller can turn `(path, span)` back into the exact
//! bytes it refers to, so a summary is a *navigable* index rather than a
//! lossy description.

use std::collections::BTreeMap;

use crate::source::{Source, Span};

/// What an item represents. One enum across all formats keeps JSON consumers
/// simple; not every format uses every kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ItemKind {
    // Haskell
    Module,
    Pragma,
    Import,
    Data,
    Newtype,
    TypeAlias,
    TypeFamily,
    TypeInstance,
    TypeClass,
    Instance,
    Function,
    Signature,
    PatternSynonym,
    ForeignImport,
    Fixity,
    Default,
    Deriving,
    OtherDecl,
    // GitHub Actions / build structure
    Job,
    Step,
    // Markdown
    Heading,
    // JavaScript / TypeScript
    /// `interface Foo { … }`
    Interface,
    /// `type Foo = …`
    TypeDecl,
    /// `enum Foo { … }` and `const enum`
    Enum,
    /// `class Foo { … }`
    Class,
    /// A method inside a class or object literal.
    Method,
    /// `const x = …` / `let` / `var` at module scope.
    Variable,
    /// A `namespace` (or the legacy `module`) block.
    Namespace,
    /// A re-export: `export { a } from './b'`, `export * from '…'`,
    /// `export default …`.
    Export,
    /// An ambient `declare …` statement.
    Declare,
    // Nix
    /// A Nix attribute: `name = value;`, or a dotted path
    /// `inputs.nixpkgs.url = …` flattened into one label.
    ///
    /// One kind for Nix's declarations, because Nix has exactly one: an
    /// attribute. A `let` binding is reported as [`ItemKind::Variable`] (its
    /// nearest existing relative — a named local) and an `import ./x.nix`
    /// include as [`ItemKind::Import`], so no other kind has to be invented for
    /// a construct the crate already has a vocabulary for.
    Attr,
    // CSS
    /// One CSS rule: a qualified rule (`.card { … }`) or an at-rule
    /// (`@media (max-width: 800px) { … }`).
    ///
    /// One kind for both, because in CSS they are one construct — a prelude and
    /// a block — and the difference is a property of the prelude, which the
    /// label carries (`@media …`). A rule that contains rules (an at-rule with
    /// a block, or CSS nesting) keeps its own item and its contents nest one
    /// level under it, so `extras.at` names the at-keyword where there is one.
    Rule,
    // Rust
    /// `struct Foo { … }`
    Struct,
    /// `impl Trait for Type { … }` / `impl Type { … }`
    Impl,
    /// `trait Foo { … }`
    Trait,
    /// `mod foo;` / `mod foo { … }`
    Mod,
    /// `macro_rules! foo { … }`
    MacroRules,
    /// `static NAME: T = …;`
    Static,
    // Diff / patch
    /// One file's changes: a `diff --git` section, or a bare `--- `/`+++ `
    /// pair.
    File,
    /// An `@@ … @@` block.
    Hunk,
    /// `rename from` / `rename to`, or `copy from` / `copy to`.
    Rename,
    /// `old mode` / `new mode`, `new file mode`, `deleted file mode`.
    ModeChange,
    /// A binary file's diff, which has no hunks by definition.
    Binary,
    // Python
    /// The `if __name__ == "__main__":` block.
    ///
    /// A kind of its own rather than a `Section`, because it is the one region
    /// of a Python file a reader looks for by name, and because `-k main` has to
    /// be able to ask for it.
    Main,
    /// A module docstring, or a class's own.
    ///
    /// The one item whose label is prose rather than an identifier, because the
    /// docstring *is* prose and quoting its opening line is what a reader wants
    /// — `"""Masking: nothing inside a comment becomes an item."""` names the
    /// file better than any single token could. That makes it the Python
    /// analogue of a Markdown heading: the file describing itself.
    Doc,
    // JSON / JSONL
    /// A JSON object key (top level), or a field of a JSONL record.
    Key,
    /// A sampled element of a top-level JSON array — or an element of an HTML
    /// document.
    ///
    /// One kind for both, because both are "one element of a document, named by
    /// what it is rather than by an identifier". An HTML element's name is its
    /// tag (`div#app`, `section: Installation`), which lands in the label the
    /// same place a JSON array index does, and `extras.tag` disambiguates the
    /// two: a JSON element has no tag, an HTML element always does. `-k element`
    /// therefore asks the same question of either file — "the document's
    /// elements" — which is why it is one kind and not two.
    Element,
    // CI / build logs
    Section,
    Error,
    Warning,
    Failure,
    Note,
    // Shell
    /// A `case … in` arm: `Darwin)` / `a|b)`.
    Case,
    /// A run of top-level shell commands, grouped between blank lines.
    Command,
    // Fallback
    Unknown,
}

impl ItemKind {
    /// Every kind, in the order `--list-formats` prints them.
    ///
    /// One list, used by both the CLI's kind parser and the `--list-formats`
    /// report, because two lists drift. The drift is not hypothetical: `job` and
    /// `step` were emitted by the Actions summarizers while both hand-written
    /// lists omitted them, so `agr -k step run.log` exited 2 with "unknown item
    /// kind" for an item the tool had just printed. A kind that a summarizer can
    /// emit must be a kind `-k` accepts, and the only way to guarantee that is to
    /// have one list.
    pub const ALL: &'static [ItemKind] = &[
        ItemKind::Module,
        ItemKind::Pragma,
        ItemKind::Import,
        ItemKind::Data,
        ItemKind::Newtype,
        ItemKind::TypeAlias,
        ItemKind::TypeFamily,
        ItemKind::TypeInstance,
        ItemKind::TypeClass,
        ItemKind::Instance,
        ItemKind::Function,
        ItemKind::Signature,
        ItemKind::PatternSynonym,
        ItemKind::ForeignImport,
        ItemKind::Fixity,
        ItemKind::Default,
        ItemKind::Deriving,
        ItemKind::OtherDecl,
        ItemKind::Job,
        ItemKind::Step,
        ItemKind::Heading,
        ItemKind::Interface,
        ItemKind::TypeDecl,
        ItemKind::Enum,
        ItemKind::Class,
        ItemKind::Method,
        ItemKind::Variable,
        ItemKind::Namespace,
        ItemKind::Export,
        ItemKind::Declare,
        ItemKind::Attr,
        ItemKind::Rule,
        ItemKind::Struct,
        ItemKind::Impl,
        ItemKind::Trait,
        ItemKind::Mod,
        ItemKind::MacroRules,
        ItemKind::Static,
        ItemKind::File,
        ItemKind::Hunk,
        ItemKind::Rename,
        ItemKind::ModeChange,
        ItemKind::Binary,
        ItemKind::Main,
        ItemKind::Doc,
        ItemKind::Key,
        ItemKind::Element,
        ItemKind::Section,
        ItemKind::Error,
        ItemKind::Warning,
        ItemKind::Failure,
        ItemKind::Note,
        ItemKind::Case,
        ItemKind::Command,
        ItemKind::Unknown,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ItemKind::Module => "module",
            ItemKind::Pragma => "pragma",
            ItemKind::Import => "import",
            ItemKind::Data => "data",
            ItemKind::Newtype => "newtype",
            ItemKind::TypeAlias => "type",
            ItemKind::TypeFamily => "type-family",
            ItemKind::TypeInstance => "type-instance",
            ItemKind::TypeClass => "class",
            ItemKind::Instance => "instance",
            ItemKind::Function => "function",
            ItemKind::Signature => "signature",
            ItemKind::PatternSynonym => "pattern",
            ItemKind::ForeignImport => "foreign",
            ItemKind::Fixity => "fixity",
            ItemKind::Default => "default",
            ItemKind::Deriving => "deriving",
            ItemKind::OtherDecl => "decl",
            ItemKind::Job => "job",
            ItemKind::Step => "step",
            ItemKind::Heading => "heading",
            ItemKind::Interface => "interface",
            ItemKind::TypeDecl => "type",
            ItemKind::Enum => "enum",
            ItemKind::Class => "class",
            ItemKind::Method => "method",
            ItemKind::Variable => "const",
            ItemKind::Namespace => "namespace",
            ItemKind::Export => "export",
            ItemKind::Declare => "declare",
            ItemKind::Attr => "attr",
            ItemKind::Rule => "rule",
            ItemKind::Struct => "struct",
            ItemKind::Impl => "impl",
            ItemKind::Trait => "trait",
            ItemKind::Mod => "mod",
            ItemKind::MacroRules => "macro",
            ItemKind::Static => "static",
            ItemKind::File => "file",
            ItemKind::Hunk => "hunk",
            ItemKind::Rename => "rename",
            ItemKind::ModeChange => "mode",
            ItemKind::Binary => "binary",
            ItemKind::Main => "main",
            ItemKind::Doc => "doc",
            ItemKind::Key => "key",
            ItemKind::Element => "element",
            ItemKind::Section => "section",
            ItemKind::Error => "error",
            ItemKind::Warning => "warning",
            ItemKind::Failure => "failure",
            ItemKind::Note => "note",
            ItemKind::Case => "case",
            ItemKind::Command => "command",
            ItemKind::Unknown => "unknown",
        }
    }

    /// Triage order for the human-readable report.
    ///
    /// Not the enum discriminant: what a reader scanning a failure wants is
    /// errors first, then structure, then noise. Errors and failures share a
    /// rank because both stop a build.
    pub fn rank(self) -> u8 {
        match self {
            ItemKind::Error | ItemKind::Failure => 0,
            ItemKind::Warning => 1,
            ItemKind::Note => 2,
            ItemKind::Section => 3,
            ItemKind::Module => 10,
            ItemKind::Pragma => 11,
            ItemKind::Import => 12,
            ItemKind::Data => 13,
            ItemKind::Newtype => 14,
            ItemKind::TypeAlias => 15,
            ItemKind::TypeFamily => 16,
            ItemKind::TypeInstance => 17,
            ItemKind::TypeClass => 18,
            ItemKind::Instance => 19,
            ItemKind::Function => 20,
            ItemKind::Signature => 21,
            ItemKind::PatternSynonym => 22,
            ItemKind::ForeignImport => 23,
            ItemKind::Fixity => 24,
            ItemKind::Default => 25,
            ItemKind::Deriving => 26,
            ItemKind::OtherDecl => 27,
            ItemKind::Job => 3,
            ItemKind::Step => 4,
            // A JSON key or a sampled array element is the only structure the
            // format has, so it ranks just below the log sections that play the
            // same role in a log.
            ItemKind::Key => 5,
            ItemKind::Element => 6,
            // Ranked with the Haskell declaration kinds: a reader looking at a
            // TypeScript file wants the interfaces and functions before the
            // bindings, and the bindings before nothing at all.
            ItemKind::Interface => 15,
            ItemKind::TypeDecl => 16,
            ItemKind::Enum => 17,
            ItemKind::Namespace => 18,
            ItemKind::Class => 14,
            ItemKind::Export => 12,
            ItemKind::Declare => 19,
            // Ranked beside the TypeScript declaration kinds: a reader opening a
            // Rust file wants the types and traits before the functions, and the
            // functions before the constants.
            ItemKind::Struct => 14,
            ItemKind::Trait => 16,
            ItemKind::Impl => 18,
            ItemKind::Mod => 11,
            ItemKind::MacroRules => 21,
            ItemKind::Static => 28,
            ItemKind::Method => 20,
            ItemKind::Main => 21,
            ItemKind::Doc => 9,
            ItemKind::Variable => 28,
            // Nix: an attribute is the file's structure, so it ranks with the
            // declaration kinds.
            ItemKind::Attr => 13,
            // CSS: a rule is the file's structure, and an at-rule holding rules
            // is a container rather than a leaf, so it ranks with the
            // declaration kinds. The nesting carries the rest of the
            // distinction, as it does for a Rust `impl`.
            ItemKind::Rule => 14,
            // A diff is its own structure: which files changed, then how much
            // changed in each. Ranked above the declaration kinds because the
            // file list is the diff's table of contents.
            ItemKind::File => 5,
            ItemKind::Hunk => 6,
            ItemKind::Rename => 7,
            ItemKind::ModeChange => 8,
            ItemKind::Binary => 9,
            ItemKind::Heading => 30,
            // Shell: a case arm is a named branch of a command, so it ranks
            // with a function rather than below a command run — a reader
            // looking at a `case` wants the arms, not the commands around them.
            ItemKind::Case => 21,
            ItemKind::Command => 29,
            ItemKind::Unknown => 40,
        }
    }

    /// Every kind whose `as_str` is `name`, in `ItemKind::ALL` order.
    ///
    /// A name is not unique. `type` is both Haskell's [`ItemKind::TypeAlias`]
    /// and Rust/Go/Swift/TypeScript's [`ItemKind::TypeDecl`], and `class` is
    /// both [`ItemKind::TypeClass`] and [`ItemKind::Class`]. A single-name to
    /// single-kind lookup therefore makes the second spelling unreachable: it
    /// resolves `type` to the Haskell kind and `-k type` returns an empty
    /// summary on every language that uses the other one — a silent wrong
    /// answer, which is the worst shape a filter bug can take.
    ///
    /// So a name expands to *all* the kinds that spell it. `-k` and the
    /// `kind:` selector both work this way; only `Selector` — which compares
    /// one kind at a time — takes the first.
    pub fn from_str_all(name: &str) -> Vec<ItemKind> {
        ItemKind::ALL
            .iter()
            .copied()
            .filter(|k| k.as_str() == name)
            .collect()
    }

    /// The distinct kind names, in `ItemKind::ALL` order, without repeats.
    ///
    /// This is what `--list-formats` prints: the names a user may pass to `-k`,
    /// not the internal enum variants. Printing `type` twice — once for each
    /// variant — advertises a distinction the CLI cannot express.
    pub fn distinct_names() -> Vec<&'static str> {
        let mut seen = Vec::new();
        for kind in ItemKind::ALL {
            let name = kind.as_str();
            if !seen.contains(&name) {
                seen.push(name);
            }
        }
        seen
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Info,
    Warning,
    Error,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Info => "info",
            Severity::Warning => "warning",
            Severity::Error => "error",
        }
    }
}

/// A single addressable region of a file.
#[derive(Clone, Debug)]
pub struct Item {
    pub kind: ItemKind,
    pub label: String,
    pub span: Span,
    /// 1-based inclusive line range, filled in by [`Item::anchor`].
    pub first_line: usize,
    pub last_line: usize,
    /// Nesting depth, where the format has one (log groups, headings).
    pub depth: u16,
    pub severity: Option<Severity>,
    /// How many times this item occurred. Duplicate log errors are collapsed,
    /// so a single item can stand for many regions; the extra spans live in
    /// [`Item::repeats`].
    pub occurrences: u32,
    pub repeats: Vec<Span>,
    pub extras: BTreeMap<String, String>,
    /// Number of `--search` matches in this item's byte range, or `None` when
    /// no `--search` was given. See [`crate::search::Search::retain`].
    pub num_matches: Option<usize>,
}

impl Item {
    pub fn new(kind: ItemKind, label: impl Into<String>, span: Span) -> Item {
        Item {
            kind,
            label: label.into(),
            span,
            first_line: 0,
            last_line: 0,
            depth: 0,
            severity: None,
            occurrences: 1,
            repeats: Vec::new(),
            extras: BTreeMap::new(),
            num_matches: None,
        }
    }

    pub fn with_depth(mut self, depth: u16) -> Item {
        self.depth = depth;
        self
    }

    pub fn with_severity(mut self, severity: Severity) -> Item {
        self.severity = Some(severity);
        self
    }

    pub fn with_extra(mut self, key: &str, value: impl Into<String>) -> Item {
        let v = value.into();
        if !v.is_empty() {
            self.extras.insert(key.to_owned(), v);
        }
        self
    }

    /// Resolve line numbers from the source. Called once per item, after all
    /// spans are final.
    ///
    /// Also extends the span forward over trailing whitespace within the last
    /// line it covers, so consecutive items leave fewer gaps between them. See
    /// [`Source::extend_span_over_trailing_whitespace`] for why the extension is
    /// bounded to the current line rather than running to the next item.
    pub fn anchor(&mut self, source: &Source) {
        // Line numbers describe the item's *content*, so they are taken before
        // the span absorbs trailing whitespace. The span may therefore end on a
        // blank line while `last_line` still names the last line with content on
        // it — which is what "what a human scrolls to" means.
        let (a, b) = source.lines_of(self.span);
        self.first_line = a;
        self.last_line = b;
        self.span = source.extend_span_over_trailing_whitespace(self.span);
        // Repeat spans are real regions of the file too, so they get the same
        // treatment. Missing this is what leaves a whitespace-only gap at a
        // deduplicated diagnostic's repeat: the primary span absorbs its
        // newline, the repeat does not, and the caller walking `all_spans()`
        // trips over the leftover byte.
        for repeat in &mut self.repeats {
            *repeat = source.extend_span_over_trailing_whitespace(*repeat);
        }
    }

    pub fn line_count(&self) -> usize {
        self.last_line.saturating_sub(self.first_line) + 1
    }

    /// Every span this item stands for, primary span first.
    pub fn all_spans(&self) -> impl Iterator<Item = Span> + '_ {
        std::iter::once(self.span).chain(self.repeats.iter().copied())
    }
}

/// The result of summarizing one file.
#[derive(Clone, Debug)]
pub struct Summary {
    pub path: String,
    pub format: String,
    pub total_lines: usize,
    pub total_bytes: usize,
    pub items: Vec<Item>,
    pub metadata: BTreeMap<String, String>,
    /// True when items were dropped by `max_items`.
    pub truncated: bool,
    /// Item count before truncation.
    pub total_items: usize,
}

impl Summary {
    pub fn new(source: &Source, format: &str, items: Vec<Item>) -> Summary {
        let total_items = items.len();
        Summary {
            path: source.display_name(),
            format: format.to_owned(),
            total_lines: source.line_count(),
            total_bytes: source.byte_len(),
            items,
            metadata: BTreeMap::new(),
            truncated: false,
            total_items,
        }
    }

    pub fn with_metadata(mut self, key: &str, value: impl Into<String>) -> Summary {
        let v = value.into();
        if !v.is_empty() {
            self.metadata.insert(key.to_owned(), v);
        }
        self
    }

    /// Bytes of the file covered by at least one item span (best effort: spans
    /// are allowed to overlap).
    pub fn covered_bytes(&self) -> usize {
        let mut spans: Vec<Span> = self
            .items
            .iter()
            .flat_map(|i| i.all_spans().collect::<Vec<_>>())
            .collect();
        if spans.is_empty() {
            return 0;
        }
        spans.sort();
        let mut total = 0;
        let mut cur = spans[0];
        for s in spans.into_iter().skip(1) {
            if s.start <= cur.end {
                cur.end = cur.end.max(s.end);
            } else {
                total += cur.len();
                cur = s;
            }
        }
        total + cur.len()
    }

    /// Count items per kind, most frequent first.
    pub fn kind_counts(&self) -> Vec<(ItemKind, usize)> {
        let mut counts: BTreeMap<ItemKind, usize> = BTreeMap::new();
        for item in &self.items {
            *counts.entry(item.kind).or_default() += 1;
        }
        let mut v: Vec<(ItemKind, usize)> = counts.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.rank().cmp(&b.0.rank())));
        v
    }
}
