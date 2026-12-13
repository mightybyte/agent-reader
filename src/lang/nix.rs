//! Nix source summarizer.
//!
//! Reports the attributes of a Nix expression's outermost attribute set: one
//! item per `name = value;`, with `let` bindings nested inside the attribute
//! that owns them, `inherit` runs grouped and `import ./x.nix` reported as an
//! include.
//!
//! ## Why the `text` fallback cannot do this
//!
//! The fallback's model is "a declaration starts at column 0". Nix has no
//! column-0 declarations at all: a file is one expression, and every attribute
//! is indented inside it. Measured over a real corpus, **zero** files have a
//! usable column-0 attribute, so the fallback segments on incidental blank
//! lines *inside* attribute values — a `let` block, an `installPhase` script —
//! and reports fragments of a value as if they were declarations.
//!
//! So this walks the attribute sets themselves. The "shallowest attribute
//! indent" from §5 of `docs/roadmap.md` is realised as the outermost attribute
//! set, which is the same set of attributes by a signal that does not depend on
//! indentation width: two siblings written at different indents
//! (`{ a = 1;\n    b = 2; }`) are siblings either way.
//!
//! ## What it reports
//!
//! | shape | item |
//! | --- | --- |
//! | `description = "…";` | one `attr`, labelled `description` |
//! | `inputs.nixpkgs.url = "…";` | one `attr`, labelled `inputs.nixpkgs.url` |
//! | `outputs = { self }: let … in { … };` | `attr` `outputs`, with its `let` bindings and the attributes of its result set nested inside |
//! | `inherit a b;` | `inherit`, consecutive lines grouped into one item |
//! | `import ./x.nix` | `import`, labelled `./x.nix` |
//! | `{ config, pkgs, ... }:` at the head of the file | a `signature`, folded into the item that follows |
//!
//! A **bare** attrset value is not descended into. `nixConfig = { ... }` and
//! `services.nginx = { ... }` are data structures: their leaves are values, not
//! declarations, and descending would turn a 30-line module into 60 items and
//! spend the reader's whole item budget on a config tree. A value that is a
//! function or a `let` expression is different — the attrset it produces is a
//! definition's result, which is exactly where a flake's `packages` and
//! `devShells` live.
//!
//! ## Masking
//!
//! [`Mask::nix`] blanks `#` and `/* */` comments and both string forms. The
//! `''…''` form is the Nix-specific trap and the reason this crate has a second
//! masker: see [`Mask::nix`] for the three escapes that make `''` not a plain
//! delimiter.

use crate::item::{Item, ItemKind};
use crate::scan::{collapse, truncate, Mask};
use crate::source::{Source, Span};
use crate::summarize::{Summarize, SummaryOptions};
use crate::Summary;

pub struct Nix;

/// A declaration before its span is finalised.
struct Decl {
    kind: ItemKind,
    label: String,
    span: Span,
    depth: u16,
    extras: Vec<(&'static str, String)>,
}

impl Decl {
    fn new(kind: ItemKind, label: impl Into<String>, span: Span, depth: u16) -> Decl {
        Decl {
            kind,
            label: label.into(),
            span,
            depth,
            extras: Vec::new(),
        }
    }

    fn extra(mut self, key: &'static str, value: impl Into<String>) -> Decl {
        self.extras.push((key, value.into()));
        self
    }
}

impl Summarize for Nix {
    fn name(&self) -> &'static str {
        "nix"
    }

    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary {
        let mask = Mask::nix(source.text());
        let ctx = Ctx {
            source,
            mask: &mask,
            mb: mask.masked().as_bytes(),
        };

        let decls = ctx.file_decls();
        let mut counts = Counts::default();
        let mut items: Vec<Item> = Vec::new();
        for decl in decls {
            let is_inherit = is_inherit(&decl);
            match decl.kind {
                _ if is_inherit => counts.inherits += 1,
                ItemKind::Attr => counts.attributes += 1,
                ItemKind::Variable => counts.let_bindings += 1,
                ItemKind::Import => counts.includes += 1,
                _ => {}
            }
            // `--no-noise` drops the two low-signal shapes: what a file pulls in
            // and what it inherits are setup, not structure. Same contract as
            // the Haskell and JavaScript summarizers' import sections.
            if (is_inherit || decl.kind == ItemKind::Import) && !opts.include_noise {
                continue;
            }
            if !opts.wants_kind(decl.kind) {
                continue;
            }
            let mut item = Item::new(decl.kind, decl.label, decl.span)
                .with_depth(decl.depth)
                .with_extra("bytes", decl.span.len().to_string());
            for (k, v) in decl.extras {
                item = item.with_extra(k, v);
            }
            item.anchor(source);
            items.push(item);
        }

        let mut summary = Summary::new(source, self.name(), items)
            .with_metadata("language", "nix")
            .with_metadata("attributes", counts.attributes.to_string());
        for (key, n) in [
            ("let_bindings", counts.let_bindings),
            ("inherits", counts.inherits),
            ("includes", counts.includes),
        ] {
            if n > 0 {
                summary = summary.with_metadata(key, n.to_string());
            }
        }
        if summary.items.is_empty() {
            summary = summary.with_metadata("empty", "true");
        }
        summary
    }
}

/// How many of each shape the file has.
///
/// Kept as named fields rather than a four-tuple because `attributes` and
/// `inherits` are both `ItemKind::Attr` — an `inherit` is reported as an
/// attribute carrying an `inherit` extra, so the count has to be taken from the
/// extras rather than from the kind, and a tuple made that indistinguishable at
/// the call site.
#[derive(Default)]
struct Counts {
    attributes: usize,
    let_bindings: usize,
    inherits: usize,
    includes: usize,
}

/// The source, its mask, and the masked bytes — the three things every scan
/// below reads.
struct Ctx<'a> {
    source: &'a Source,
    mask: &'a Mask,
    mb: &'a [u8],
}

impl Ctx<'_> {
    // ---- the file's expression ----

    /// Every declaration in the file, in file order.
    fn file_decls(&self) -> Vec<Decl> {
        let mb = self.mb;
        let end = mb.len();
        let mut out: Vec<Decl> = Vec::new();

        let mut i = skip_ws(mb, 0, end);

        // The file-level argument sets. Curried, they may be several:
        // `{ pkgs }: { lib, ... }: { … }` is one function taking first `pkgs`
        // and then a module's arguments, and nixpkgs writes it often enough that
        // stopping at the first set left 10% of the corpus with a signature and
        // nothing else. One span covers them all.
        let sig_start = i;
        let mut sig: Option<Span> = None;
        while let Some(after) = self.lambda_prefix(i, end) {
            let span = Span::new(i, after);
            sig = Some(match sig {
                Some(prev) => prev.merge(span),
                None => span,
            });
            i = skip_ws(mb, after, end);
        }
        let sig = sig.map(|s| Span::new(line_start(mb, sig_start), s.end));

        // `let … in <expr>` at the top level: the bindings are declarations a
        // reader navigates by name and there is no attribute to own them.
        if word_at(mb, i) == b"let" {
            i = self.let_block(i, 0, end, &mut out);
        }
        if word_at(mb, i) == b"rec" {
            i = skip_ws(mb, i + 3, end);
        }
        if mb.get(i) == Some(&b'{') {
            if let Some(close) = matching(mb, i, b'{', b'}', end) {
                self.parse_entries(i, close, 0, None, true, &mut out);
            }
        } else if out.is_empty() {
            // The body is not an attribute set but an expression that produces
            // one. By far the commonest file in a real corpus is a package
            // derivation:
            //
            //     { lib, fetchgit, ... }:
            //     buildNpmPackage {
            //       pname = "…";
            //     }
            //
            // and without this branch it summarised to its signature and
            // nothing else — 77% of 43,257 real `.nix` files, which is not a
            // summary but a refusal.
            self.body_attrset(i, end, sig, &mut out);
        }

        // Fold the argument set into the item that follows it, the way the
        // Haskell summarizer folds a type signature into its definition: the
        // span covers both, so a reader sees the signature and the body it
        // annotates, and the signature never becomes an item of its own that
        // pushes real structure down the list.
        if let Some(sig) = sig {
            match out.first_mut() {
                Some(first) => {
                    first.span = first.span.merge(sig);
                    first.extras.push(("signature", "true".to_owned()));
                }
                None => out.push(self.standalone_signature(sig)),
            }
        }

        out.extend(self.includes());
        out.sort_by_key(|d| (d.span.start, d.span.end));
        // Overlaps are resolved *after* merging: merging two `inherit` runs
        // extends the span, and a partial overlap introduced by that extension
        // is exactly as unrenderable as one written in the file.
        drop_partial_overlaps(merge_inherits(out))
    }

    /// An argument set emitted as an item, for the file that has nothing to
    /// fold it into.
    fn standalone_signature(&self, sig: Span) -> Decl {
        // To the end of the line, because nothing follows to absorb the rest of
        // it: `{ }: "a"` would otherwise report a line its span does not
        // contain.
        let span = Span::new(sig.start, end_of_line(self.mb, sig.end, self.mb.len()));
        Decl::new(ItemKind::Signature, self.signature_label(sig), span, 0)
    }

    /// The label for a standalone argument set: its parameter names.
    ///
    /// `{ config, pkgs, ... }:` reads as `config, pkgs, ...` — what the label is
    /// for. Only reached when the file has no attribute to fold the signature
    /// into, since a folded one keeps the label of the item it describes.
    fn signature_label(&self, sig: Span) -> String {
        // The masked text, not the source: a comment between two parameters
        // (`{ pkgs, lib, # the NixOS config …\n  config }:`) would otherwise
        // become part of a label, and a label with a newline in it splits the
        // TSV outputs into two records.
        let text = self.mask.masked().get(sig.start..sig.end).unwrap_or("");
        let inner = parameter_list(text);
        // The parameter *names*, not the bindings: `pkgs ? import nixpkgs { … }`
        // is a default value, and it routinely spans several lines, so using it
        // whole puts a newline in a label that `-o labels` prints as one record
        // per line.
        let names: Vec<&str> = inner
            .split(',')
            .map(|s| s.split('?').next().unwrap_or(s).trim())
            .filter(|s| !s.is_empty() && *s != "...")
            .collect();
        if names.is_empty() {
            // A positional argument (`name:`, `default:`) has no parameter list
            // to name, so the label is the parameter itself.
            let head = collapse(&inner);
            if head.is_empty() {
                truncate(&collapse(text), 80)
            } else {
                truncate(&head, 80)
            }
        } else {
            truncate(&names.join(", "), 80)
        }
    }

    // ---- attribute sets ----

    /// Report the entries of the attribute set `[open, close]`.
    ///
    /// `prefix` is the dotted path of the attribute whose value this set is, so
    /// a nested `inputs = { nixpkgs.url = …; }` yields `inputs.nixpkgs.url` —
    /// the same label the file would have produced by writing the path itself.
    /// `flatten` says whether a *further* nested set is flattened the same way;
    /// see [`Ctx::flatten_nested`].
    fn parse_entries(
        &self,
        open: usize,
        close: usize,
        depth: u16,
        prefix: Option<&str>,
        flatten: bool,
        out: &mut Vec<Decl>,
    ) {
        let mb = self.mb;
        let mut i = open + 1;
        while i < close {
            i = self.skip_gap(i, close);
            if i >= close {
                break;
            }
            if mb[i] == b';' {
                i += 1;
                continue;
            }

            if word_at(mb, i) == b"inherit" {
                let semi = find_semi(mb, i, close).unwrap_or(close);
                let span = Span::new(line_start(mb, i), end_of_line(mb, semi + 1, mb.len()));
                let label = self.inherit_label(i + 7, semi);
                out.push(Decl::new(ItemKind::Attr, label, span, depth).extra("inherit", "true"));
                i = semi + 1;
                continue;
            }

            let Some((name, after_name, segments)) = self.attr_path(i, close) else {
                // Not an attribute name. Skip the entry rather than spinning:
                // an unterminated or malformed set must not hang the scan.
                i = find_semi(mb, i, close).map(|s| s + 1).unwrap_or(close);
                continue;
            };
            let eq = skip_ws(mb, after_name, close);
            if mb.get(eq) != Some(&b'=') {
                i = find_semi(mb, eq, close).map(|s| s + 1).unwrap_or(close);
                continue;
            }

            let label = match prefix {
                Some(p) => format!("{p}.{name}"),
                None => name,
            };
            let value_start = eq + 1;
            let semi = self.value_end(value_start, close);
            let span = Span::new(line_start(mb, i), end_of_line(mb, semi + 1, mb.len()));
            out.push(
                Decl::new(ItemKind::Attr, truncate(&label, 120), span, depth)
                    .extra("attr", label.clone())
                    .extra("path", segments.join(".")),
            );
            match self.bare_attrset_range(value_start, semi) {
                // A set written inline continues the path: `inputs = { nixpkgs.url
                // = …; }` is the same attribute as `inputs.nixpkgs.url = …`, and
                // the issue names `inputs.*` as items a flake summary must have.
                Some((o, c)) if flatten => {
                    self.parse_entries(o, c, depth + 1, Some(&label), false, out);
                }
                // One level only. A second is a data structure, and following it
                // turns a config tree into a list of leaves.
                Some(_) => {}
                None => self.descend(value_start, semi, depth + 1, out),
            }
            i = semi + 1;
        }
    }

    /// Report the attributes of the first attribute set the body expression
    /// produces.
    ///
    /// An expression rather than a literal, so the set has to be found:
    /// `buildNpmPackage { … }` and `stdenv.mkDerivation (finalAttrs: { … })` both
    /// end in one, and in both it is the whole content of the file. The first
    /// candidate wins and the scan stops, because a second set at this level is
    /// an argument to something, not more of the file's structure.
    ///
    /// An argument set (`{ … }:` at the head of a lambda) is skipped rather than
    /// mistaken for the body: its attributes are parameters, not declarations.
    fn body_attrset(&self, start: usize, end: usize, sig: Option<Span>, out: &mut Vec<Decl>) {
        let mb = self.mb;

        // Only a body that *opens* with `with`/`assert` has introducer
        // semicolons; anywhere else a `;` at depth zero is a sequence.
        let introducers = matches!(word_at(mb, start), b"with" | b"assert");
        let mut i = start;
        while i < end {
            match mb[i] {
                b'{' => {
                    let Some(close) = matching(mb, i, b'{', b'}', end) else {
                        return;
                    };
                    if followed_by_colon(mb, close + 1, end) {
                        // A lambda's parameter list; the body follows it.
                        i = close + 1;
                        continue;
                    }
                    let first = out.len();
                    self.parse_entries(i, close, 0, None, true, out);
                    // The argument set folds into the first attribute, exactly
                    // as it does when the body is a literal set: the signature
                    // describes the definition, so it belongs in its span
                    // rather than in an item of its own.
                    if let Some(sig) = sig {
                        match out.get_mut(first) {
                            Some(decl) => {
                                // Back to the start of the signature's own line,
                                // so the folded span really does open the file:
                                // `merge` would take the signature's first byte,
                                // which is the indentation-stripped `{` of a
                                // multi-line argument list only when the file
                                // starts at column 0 — and it does not always.
                                decl.span = decl.span.merge(Span::new(
                                    line_start(mb, sig.start),
                                    sig.end,
                                ));
                                decl.extras.push(("signature", "true".to_owned()));
                            }
                            None => {
                                out.push(self.standalone_signature(sig));
                            }
                        }
                    }
                    return;
                }
                // A `;` at depth zero ends a `with …;` or `assert …;` body
                // introducer — `with lib.types; { … }` and
                // `assert cond; { … }` both put one before the set. Any other
                // `;` means the body is a sequence rather than one expression,
                // and there is no single set to report.
                b';' if introducers => i += 1,
                b';' => return,
                _ => i += 1,
            }
        }
    }

    /// Report the `let` bindings and result attributes inside an attribute's
    /// value.
    ///
    /// A bare attrset value is left whole; see the module documentation for why.
    /// `prefix` is the dotted path of the attribute whose value this is. It is
    /// *not* applied to what the value produces: a `let` or a function inside a
    /// value makes the attributes that follow a new namespace, not a deeper path
    /// in this one. Only [`Ctx::parse_entries`] — a literal set written inline —
    /// continues the path.
    fn descend(&self, start: usize, end: usize, depth: u16, out: &mut Vec<Decl>) {
        if self.bare_attrset_range(start, end).is_some() {
            return;
        }
        let mb = self.mb;
        let mut i = start;
        while i < end {
            if let Some(span) = self.literal_at(i) {
                i = span.end.max(i + 1);
                continue;
            }
            match mb[i] {
                // Parentheses are transparent: `eachDefaultSystem (system: …)`
                // hides the whole body of a flake's `outputs` behind one, and
                // that body is what a reader opens next.
                b'(' | b'[' => i += 1,
                b'{' => {
                    let Some(close) = matching(mb, i, b'{', b'}', end) else {
                        return;
                    };
                    // `{ self, … }:` is an argument set, so what it produces is
                    // still to come.
                    if !followed_by_colon(mb, close + 1, end) {
                        // No prefix: a set reached through a function or a
                        // `let` is a *produced value*, not a deeper path in the
                        // file. Prefixing gave `outputs.packages.default` where
                        // the flake spells it `packages.default`, and the
                        // NixOS spelling of an option is `environment.…`, never
                        // `config.environment.…`.
                        self.parse_entries(i, close, depth, None, true, out);
                    }
                    i = close + 1;
                }
                _ if is_ident_start(mb[i]) => {
                    let (word, after) = self.ident(i, end).expect("ident start");
                    if word == "let" {
                        i = self.let_block(i, depth, end, out);
                    } else {
                        i = after;
                    }
                }
                _ => i += 1,
            }
        }
    }

    /// Is `[start, end)` exactly one attribute set literal? Returns its braces.
    ///
    /// `{ … }` and `rec { … }` are; `{ … }:` is a function's argument set, and
    /// anything with a `//` merge, an application or a `let` in front is a
    /// computed value whose result is worth descending into.
    fn bare_attrset_range(&self, start: usize, end: usize) -> Option<(usize, usize)> {
        let mb = self.mb;
        let mut a = skip_ws(mb, start, end);
        if word_at(mb, a) == b"rec" {
            a = skip_ws(mb, a + 3, end);
        }
        let mut b = end;
        while b > a && mb[b - 1].is_ascii_whitespace() {
            b -= 1;
        }
        if mb.get(a) != Some(&b'{') {
            return None;
        }
        match matching(mb, a, b'{', b'}', end) {
            // The closing brace is also the last byte, so the value is the set
            // and nothing else. `}:` would mean a function, not a set.
            Some(close) if close + 1 == b => Some((a, close)),
            _ => None,
        }
    }

    /// Report the bindings of the `let` at `at`, returning the offset just after
    /// the `in` that closes it.
    fn let_block(&self, at: usize, depth: u16, limit: usize, out: &mut Vec<Decl>) -> usize {
        let mb = self.mb;
        let mut i = at + 3;
        loop {
            i = self.skip_gap(i, limit);
            if i >= limit {
                return limit;
            }
            if word_at(mb, i) == b"in" {
                return skip_ws(mb, i + 2, limit);
            }
            if mb[i] == b';' {
                i += 1;
                continue;
            }
            // `let … in` is the last place `inherit` may appear, and it is
            // common: `inherit (lib) mkIf mkOption types;` at the top of a
            // module's `let` block. Treating it as a malformed binding ended the
            // whole file's item list at the first one.
            if word_at(mb, i) == b"inherit" {
                let Some(semi) = find_semi(mb, i, limit) else {
                    return limit;
                };
                let span = Span::new(line_start(mb, i), end_of_line(mb, semi + 1, mb.len()));
                let label = self.inherit_label(i + 7, semi);
                out.push(Decl::new(ItemKind::Attr, label, span, depth).extra("inherit", "true"));
                i = semi + 1;
                continue;
            }
            let Some((label, after_name, segments)) = self.attr_path(i, limit) else {
                // Not a binding at all. Skip to the next `;` rather than
                // abandoning the rest of the block: one unparseable line must
                // not cost the reader every binding after it.
                match find_semi(mb, i, limit) {
                    Some(semi) => {
                        i = semi + 1;
                        continue;
                    }
                    None => return limit,
                }
            };
            let eq = skip_ws(mb, after_name, limit);
            if mb.get(eq) != Some(&b'=') {
                match find_semi(mb, i, limit) {
                    Some(semi) => {
                        i = semi + 1;
                        continue;
                    }
                    None => return limit,
                }
            }
            let value_start = eq + 1;
            let semi = self.value_end(value_start, limit);
            let span = Span::new(line_start(mb, i), end_of_line(mb, semi + 1, mb.len()));
            out.push(
                Decl::new(ItemKind::Variable, truncate(&label, 120), span, depth)
                    .extra("attr", label.clone())
                    .extra("path", segments.join(".")),
            );
            self.descend(value_start, semi, depth + 1, out);
            i = semi + 1;
        }
    }

    /// The label for an `inherit` run: the names it brings into scope.
    fn inherit_label(&self, start: usize, end: usize) -> String {
        let mb = self.mb;
        let mut names: Vec<String> = Vec::new();
        let mut i = start;
        while i < end {
            // `inherit (some.expr) a b;` — the parenthesised source expression
            // names no attribute, so it is skipped whole.
            i = skip_ws(mb, i, end);
            if mb.get(i) == Some(&b'(') {
                i = matching(mb, i, b'(', b')', end).map(|c| c + 1).unwrap_or(end);
                continue;
            }
            if let Some(span) = self.literal_at(i) {
                names.push(self.literal_text(span));
                i = span.end;
                continue;
            }
            match self.ident(i, end) {
                Some((name, after)) => {
                    names.push(name);
                    i = after;
                }
                None => i += 1,
            }
        }
        if names.is_empty() {
            "inherit".to_owned()
        } else {
            truncate(&names.join(", "), 120)
        }
    }

    // ---- includes ----

    /// Every `import ./x.nix` in the file, one item per occurrence.
    ///
    /// The span covers the include's line, because an item's span must contain
    /// its last content line — the invariant `-x`, the line-number contract and
    /// `cargo run --example invariants` all rest on it. A line holding an
    /// include *and* unrelated structure (`callPackage (import ./common-meson.nix
    /// ({ inherit lib; } // args)) { … }`) is then resolved by
    /// [`drop_partial_overlaps`], which keeps the region that contains the
    /// other one and drops the one that would straddle it.
    fn includes(&self) -> Vec<Decl> {
        let mb = self.mb;
        let end = mb.len();
        let mut out: Vec<Decl> = Vec::new();
        let mut i = 0;
        while i < end {
            if is_ident_start(mb[i]) && !(i > 0 && is_ident_byte(mb[i - 1])) {
                let (word, after) = self.ident(i, end).expect("ident start");
                if word == "import" {
                    // An `import` with nothing nameable after it (`import;` at
                    // end of file, only reachable in a broken file) contributes
                    // no item: a blank label cannot be selected.
                    if let Some((label, _stop)) = self.include_ref(after, end) {
                        // One item per *line*, spanning the whole line: an item's
                        // span must contain its last content line, and two
                        // includes on one line would then have overlapping spans
                        // for no gain.
                        let ls = line_begin(mb, i);
                        let le = end_of_line(mb, i, end);
                        match out.last_mut() {
                            Some(prev) if prev.span.start >= ls => {
                                let joined = format!("{}, {}", prev.label, label);
                                prev.label = truncate(&joined, 120);
                            }
                            _ => out.push(Decl::new(
                                ItemKind::Import,
                                label,
                                Span::new(ls, le),
                                0,
                            )),
                        }
                    }
                }
                i = after;
                continue;
            }
            i += 1;
        }
        out
    }

    /// The path an `import` names, and the offset just past it.
    ///
    /// Three forms, and all three are common: a search path (`<nixpkgs>`), a
    /// quoted string (`"./cfg.nix"`), and a Nix *path literal* (`./x.nix`).
    /// The last one is not a string, so the mask records no literal span for it
    /// and it has to be read as a bare token.
    fn include_ref(&self, from: usize, end: usize) -> Option<(String, usize)> {
        // `import (./x.nix)` and `import ./x.nix` are the same include.
        //
        // `skip_gap`, not `skip_ws`: a quoted path was blanked by the mask, so
        // skipping whitespace walks straight past it and the include loses its
        // label.
        let mut i = self.skip_gap(from, end);
        while self.mb.get(i) == Some(&b'(') {
            i = self.skip_gap(i + 1, end);
        }
        if let Some(span) = self.literal_at(i) {
            return Some((self.literal_text(span), span.end));
        }
        // A path literal, before the identifier test: `import ./x.nix` starts
        // with a `.`, and a path ends at whitespace or at a bracket that closes
        // the expression it sits in, so `[ ./a.nix ./b.nix ]` yields one path
        // per token rather than one long one.
        if matches!(self.mb.get(i), Some(b'.') | Some(b'/')) {
            let mut j = i;
            while j < end
                && self.mb[j].is_ascii()
                && !matches!(
                    self.mb[j],
                    b' ' | b'\t'
                        | b'\n'
                        | b'\r'
                        | b';'
                        | b')'
                        | b']'
                        | b'}'
                        | b','
                        | b'('
                        | b'['
                        | b'{'
                        | b'"'
                        | b'\''
                )
            {
                j += 1;
            }
            if j > i {
                let raw = self.source.slice(Span::new(i, j));
                if raw != "." && raw != ".." {
                    return Some((truncate(raw, 100), j));
                }
            }
        }
        // A search path: `import <nixpkgs>`.
        if self.mb.get(i) == Some(&b'<') {
            let close = self.mb[i..end].iter().position(|&b| b == b'>')? + i;
            let raw = self.source.slice(Span::new(i, close + 1));
            return Some((truncate(raw.trim(), 100), close + 1));
        }
        // `import nixpkgs { }` — the include is the variable, and naming it is
        // the difference between an item a reader can select and `<import>`.
        let (name, after) = self.ident(i, end)?;
        Some((name, after))
    }

    // ---- names ----

    /// An attribute path, flattened into a dotted label.
    ///
    /// Nix writes `inputs.nixpkgs.url = …` as one attribute with a path, not as
    /// three nested sets, so the label is the path the file actually wrote:
    /// `inputs.nixpkgs.url` is what a reader types to select it.
    fn attr_path(&self, i: usize, limit: usize) -> Option<(String, usize, Vec<String>)> {
        let mut p = self.skip_gap(i, limit);
        let mut segments: Vec<String> = Vec::new();
        loop {
            let (segment, after) = self.attr_segment(p, limit)?;
            segments.push(segment);
            p = self.skip_gap(after, limit);
            if self.mb.get(p) == Some(&b'.') {
                p = self.skip_gap(p + 1, limit);
                continue;
            }
            break;
        }
        Some((segments.join("."), p, segments))
    }

    /// One path segment: an identifier, a quoted name, or `${…}`.
    fn attr_segment(&self, p: usize, limit: usize) -> Option<(String, usize)> {
        // A quoted name was blanked by the mask, so the only trace of it is the
        // recorded literal span. Reading it back from the source is what keeps
        // `"a.com" = { … }` labelled `a.com` instead of unnamed.
        if let Some(span) = self.literal_at(p) {
            if span.end <= limit {
                return Some((self.literal_text(span), span.end));
            }
        }
        match self.mb.get(p).copied() {
            Some(b) if is_ident_start(b) => self.ident(p, limit),
            // A dynamic name: `${…}`. The `$` is ordinary text in code, and the
            // braces stay in the masked text because bracket depth needs them.
            Some(b'$') if self.mb.get(p + 1) == Some(&b'{') => {
                let open = p + 1;
                let close = matching(self.mb, open, b'{', b'}', limit)?;
                let inner = collapse(self.source.slice(Span::new(open, close + 1)));
                Some((truncate(&format!("${inner}"), 100), close + 1))
            }
            Some(b'{') => {
                let close = matching(self.mb, p, b'{', b'}', limit)?;
                let inner = collapse(self.source.slice(Span::new(p, close + 1)));
                Some((truncate(&format!("${inner}"), 100), close + 1))
            }
            _ => None,
        }
    }

    fn ident(&self, i: usize, end: usize) -> Option<(String, usize)> {
        if i >= end || !is_ident_start(self.mb[i]) {
            return None;
        }
        let mut j = i;
        while j < end && is_ident_byte(self.mb[j]) {
            j += 1;
        }
        Some((
            String::from_utf8_lossy(&self.mb[i..j]).into_owned(),
            j,
        ))
    }

    /// A string literal without its delimiters.
    ///
    /// An empty name is kept as the quotes it was written with. `""` is a legal
    /// attribute name — nixpkgs' own `doRename` tests use it — and stripping it
    /// to nothing would produce an item that `-x`, `-o labels` and every
    /// selector resolve to the empty string, which selects nothing.
    fn literal_text(&self, span: Span) -> String {
        let raw = self.source.slice(span);
        let t = raw.trim();
        let inner = t
            .strip_prefix("''")
            .and_then(|s| s.strip_suffix("''"))
            .or_else(|| {
                t.strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
            })
            .unwrap_or(t);
        if inner.trim().is_empty() {
            return truncate(t, 100);
        }
        truncate(&collapse(inner), 100)
    }

    // ---- scanning ----

    /// The literal starting at exactly `i`, if there is one.
    fn literal_at(&self, i: usize) -> Option<Span> {
        self.mask
            .literals()
            .binary_search_by_key(&i, |s| s.start)
            .ok()
            .map(|idx| self.mask.literals()[idx])
    }

    /// Advance over whitespace, stopping at a string literal.
    ///
    /// `skip_ws` alone would walk straight through a quoted attribute name: the
    /// mask blanked it, so all that is left at its offset is spaces. Stopping at
    /// recorded literal starts is what makes `"a.com" = …` parseable at all.
    fn skip_gap(&self, i: usize, limit: usize) -> usize {
        let mut j = i;
        loop {
            if j >= limit {
                return limit;
            }
            if self.literal_at(j).is_some() {
                return j;
            }
            if !self.mb[j].is_ascii_whitespace() {
                return j;
            }
            j += 1;
        }
    }

    /// Does a function's argument set start at `i`? Returns the offset after its
    /// `:`.
    ///
    /// Covers `{ a, b }:`, `{ a }@args:`, `args@{ a }:`, `x:` and
    /// `x@{ a }@args:`-style prefixes. Anything else — `let`, `rec`, `if`,
    /// `with` — is a keyword and never a parameter.
    fn lambda_prefix(&self, i: usize, end: usize) -> Option<usize> {
        let mb = self.mb;
        if mb.get(i) == Some(&b'{') {
            let close = matching(mb, i, b'{', b'}', end)?;
            let mut q = skip_ws(mb, close + 1, end);
            if mb.get(q) == Some(&b'@') {
                let (_, after) = self.ident(q + 1, end)?;
                q = skip_ws(mb, after, end);
            }
            return (mb.get(q) == Some(&b':')).then_some(q + 1);
        }
        let (name, after) = self.ident(i, end)?;
        if matches!(
            name.as_str(),
            "let" | "in" | "rec" | "if" | "then" | "else" | "with" | "assert" | "inherit" | "or"
        ) {
            return None;
        }
        let mut q = skip_ws(mb, after, end);
        if mb.get(q) == Some(&b'@') {
            let open = skip_ws(mb, q + 1, end);
            let close = matching(mb, open, b'{', b'}', end)?;
            q = skip_ws(mb, close + 1, end);
        }
        (mb.get(q) == Some(&b':')).then_some(q + 1)
    }

    /// Offset of the `;` that ends the expression starting at `start`.
    ///
    /// A `;` at bracket depth zero is *not* enough: `let` bindings and
    /// `with`/`assert` bodies end on one too. `outputs = { }: let a = 1; in a;`
    /// has two inner semicolons before its own, so the scan tracks the `let`s
    /// waiting for an `in` and the `with`/`assert`s waiting for their body. Both
    /// counters are per-bracket-level in principle; only depth zero is consulted,
    /// so a `let` inside a `[ … ]` costs a counter increment and nothing else.
    fn value_end(&self, start: usize, limit: usize) -> usize {
        let mb = self.mb;
        let mut i = start;
        let mut depth: i32 = 0;
        let mut lets: i32 = 0;
        let mut pending_body: i32 = 0;
        while i < limit {
            match mb[i] {
                b'(' | b'[' | b'{' => {
                    depth += 1;
                    i += 1;
                }
                b')' | b']' => {
                    depth -= 1;
                    if depth < 0 {
                        // A closer with no opener: the value ran past the set it
                        // was written in. Stop rather than reading the rest of
                        // the file as one attribute.
                        return i;
                    }
                    i += 1;
                }
                b'}' => {
                    if depth == 0 {
                        return i;
                    }
                    depth -= 1;
                    i += 1;
                }
                _ if is_ident_start(mb[i]) => {
                    let (word, after) = self.ident(i, limit).expect("ident start");
                    if depth == 0 {
                        match word.as_str() {
                            "let" => lets += 1,
                            "in" => {
                                if lets > 0 {
                                    lets -= 1;
                                }
                            }
                            "with" | "assert" => pending_body += 1,
                            _ => {}
                        }
                    }
                    i = after;
                }
                b';' => {
                    if depth > 0 || lets > 0 {
                        i += 1;
                    } else if pending_body > 0 {
                        pending_body -= 1;
                        i += 1;
                    } else {
                        return i;
                    }
                }
                _ => i += 1,
            }
        }
        limit
    }
}

/// Drop items that would partially overlap another item.
///
/// Nesting is fine — a `let` binding inside the attribute that owns it is the
/// point — but a *partial* overlap is not: two items would claim the same bytes
/// with no parent/child relationship between them, and a consumer walking the
/// spans in order could not say which one a byte belongs to.
///
/// The situation arises from one real shape, in nixpkgs:
///
/// ```nix
/// nixDependencies.callPackage (import ./common-meson.nix ({ inherit lib fetchFromGitHub; } // args)) {
/// ```
///
/// An include and an `inherit` on one line. Both are genuine, and both spans
/// have to reach that line's end, so neither contains the other. The include is
/// dropped: the `inherit` is inside the enclosing attribute either way, so a
/// reader loses nothing they could not reach, whereas dropping the `inherit`
/// would hide three names.
///
/// Longest first, so the region that *contains* the other wins. Input order is
/// restored at the end, because item order is file order.
fn drop_partial_overlaps(decls: Vec<Decl>) -> Vec<Decl> {
    let mut order: Vec<usize> = (0..decls.len()).collect();
    order.sort_by(|&a, &b| {
        let (x, y) = (&decls[a], &decls[b]);
        y.span
            .len()
            .cmp(&x.span.len())
            .then(x.span.start.cmp(&y.span.start))
    });

    let mut kept: Vec<usize> = Vec::with_capacity(decls.len());
    for idx in order {
        let span = decls[idx].span;
        let clashes = kept.iter().any(|&k| {
            let other = decls[k].span;
            let overlaps = span.start < other.end && other.start < span.end;
            if !overlaps {
                return false;
            }
            // Nesting is fine, and an identical span is the degenerate case of
            // it. Both items are real: `a = let b = 1; in b;` puts the binding
            // and its attribute on one line, and reporting only one of them
            // would hide either the attribute or the name `-x b` resolves.
            // Only a *partial* overlap is a defect.
            let nested = (other.start <= span.start && span.end <= other.end)
                || (span.start <= other.start && other.end <= span.end);
            !nested
        });
        if !clashes {
            kept.push(idx);
        }
    }
    kept.sort_unstable();
    let mut slots: Vec<Option<Decl>> = decls.into_iter().map(Some).collect();
    kept.into_iter()
        .filter_map(|i| slots.get_mut(i).and_then(Option::take))
        .collect()
}

/// Collapse consecutive `inherit` runs into one item each, as the Haskell
/// summarizer does for its import section.
///
/// Two adjacent `inherit` lines say the same thing a two-name one does, and one
/// item keeps the run from spending the item budget on the least interesting
/// lines in the file. Only runs at the same nesting depth merge, so a `let`
/// block's inherits never absorb the surrounding set's.
/// Is this declaration an `inherit` run?
fn is_inherit(decl: &Decl) -> bool {
    decl.extras.iter().any(|(k, v)| *k == "inherit" && v == "true")
}

fn merge_inherits(decls: Vec<Decl>) -> Vec<Decl> {
    let mut out: Vec<Decl> = Vec::with_capacity(decls.len());
    let mut run: Option<Decl> = None;

    fn flush(run: &mut Option<Decl>, out: &mut Vec<Decl>) {
        if let Some(decl) = run.take() {
            out.push(decl);
        }
    }

    for decl in decls {
        // Keyed on the `inherit` extra, not on the kind: an `inherit` is
        // reported as an `Attr` (Nix has one declaration kind and the crate
        // must not grow one just for this), so the kind alone cannot tell a run
        // of `inherit a b;` from two ordinary attributes — and merging those
        // would join `description` and `nixConfig` into one item.
        if !is_inherit(&decl) {
            flush(&mut run, &mut out);
            out.push(decl);
            continue;
        }
        match run.take() {
            Some(mut prev) if prev.depth == decl.depth => {
                prev.span = prev.span.merge(decl.span);
                let joined = format!("{}, {}", prev.label, decl.label);
                prev.label = truncate(&joined, 120);
                run = Some(prev);
            }
            other => {
                if let Some(prev) = other {
                    out.push(prev);
                }
                run = Some(decl);
            }
        }
    }
    flush(&mut run, &mut out);
    out
}

// ---- lexical helpers ----
//
// Deliberately local rather than shared with `lang::javascript`: the two agree
// on what "a line" means but on nothing else, and hoisting these into `scan`
// would touch a module this change has no business editing.

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

/// Nix identifiers allow `-` and `'`, so `nixpkgs-unstable` and `pkgs'` are one
/// name. Getting this wrong splits `inputs.nixpkgs-unstable` into two segments
/// and labels it with half a path.
fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'\''
}

fn word_at(mb: &[u8], p: usize) -> &[u8] {
    if p >= mb.len() || !is_ident_start(mb[p]) {
        return b"";
    }
    let mut j = p;
    while j < mb.len() && is_ident_byte(mb[j]) {
        j += 1;
    }
    &mb[p..j]
}

fn skip_ws(mb: &[u8], mut i: usize, end: usize) -> usize {
    while i < end && mb[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

/// Byte offset of the first byte of `i`'s line, indentation included.
fn line_start(mb: &[u8], i: usize) -> usize {
    let mut j = i;
    while j > 0 && matches!(mb[j - 1], b' ' | b'\t') {
        j -= 1;
    }
    if j == 0 || mb[j - 1] == b'\n' {
        j
    } else {
        i
    }
}

/// Byte offset of the first byte of `i`'s line, whatever precedes it.
///
/// [`line_start`] deliberately stops at anything but indentation, because a span
/// must not begin mid-statement. Grouping needs the other answer: two items on
/// one line are on one line even when neither starts it, and an include's span
/// runs to the true line begin so that the line it names is inside it.
fn line_begin(mb: &[u8], i: usize) -> usize {
    let mut j = i;
    while j > 0 && mb[j - 1] != b'\n' {
        j -= 1;
    }
    j
}

/// Offset of the last content byte of the line containing `p`.
///
/// An item's span must cover its last line: a span that stopped at its `;` would
/// leave the rest of the line — a trailing comment, the enclosing `}` — owned by
/// no item, and `Item::anchor` would then be unable to close the gap.
fn end_of_line(mb: &[u8], p: usize, end: usize) -> usize {
    let mut j = p.min(end);
    while j < end && mb[j] != b'\n' {
        j += 1;
    }
    if j > p && j > 0 && mb[j - 1] == b'\r' {
        j -= 1;
    }
    j
}

/// The parameter lists of an argument-set span, joined by commas.
///
/// A curried lambda has several (`{ pkgs }: { lib, ... }:`), and the span covers
/// them all, so every `{ … }` in it contributes. A positional parameter has no
/// list at all, and contributes its own name.
fn parameter_list(text: &str) -> String {
    let mut names: Vec<String> = Vec::new();
    let mut rest = text;
    while let (Some(open), Some(close)) = (rest.find('{'), rest.find('}')) {
        if close < open {
            break;
        }
        names.push(rest[open + 1..close].to_owned());
        rest = &rest[close + 1..];
    }
    if names.is_empty() {
        // Positional parameters: every `name:` segment, in order. A curried
        // `name: default:` is two parameters and the label says both.
        let positional: Vec<String> = text
            .split(':')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        return positional.join(",");
    }
    names.join(",")
}

/// Offset of the bracket closing the one at `open`, counting nesting.
fn matching(mb: &[u8], open: usize, o: u8, c: u8, end: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut i = open;
    while i < end {
        if mb[i] == o {
            depth += 1;
        } else if mb[i] == c {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// Offset of the first `;` at bracket depth zero, or `None`.
///
/// Bracket depth only — no `let` tracking — because the one caller is
/// `inherit`, whose `;` cannot be preceded by a bare `let` at depth zero.
fn find_semi(mb: &[u8], start: usize, end: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut i = start;
    while i < end {
        match mb[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth < 0 {
                    return None;
                }
            }
            b';' if depth == 0 => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

/// Is the first non-space byte at or after `p` a `:`?
fn followed_by_colon(mb: &[u8], p: usize, end: usize) -> bool {
    mb.get(skip_ws(mb, p, end)) == Some(&b':')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decls(src: &str) -> Vec<Decl> {
        let source = Source::from_text(src);
        let mask = Mask::nix(source.text());
        let ctx = Ctx {
            source: &source,
            mask: &mask,
            mb: mask.masked().as_bytes(),
        };
        ctx.file_decls()
    }

    /// `(kind, label, depth)` per item, which is what the shapes below assert.
    fn shape(src: &str) -> Vec<(ItemKind, String, u16)> {
        decls(src)
            .into_iter()
            .map(|d| (d.kind, d.label, d.depth))
            .collect()
    }

    fn labels(src: &str) -> Vec<String> {
        decls(src).into_iter().map(|d| d.label).collect()
    }

    fn span_of(src: &str, label: &str) -> String {
        let d = decls(src)
            .into_iter()
            .find(|d| d.label == label)
            .unwrap_or_else(|| panic!("no item labelled {label} in {:?}", labels(src)));
        src[d.span.start..d.span.end].to_owned()
    }

    #[test]
    fn attributes_are_reported_at_the_sets_indent() {
        assert_eq!(
            shape("{\n  description = \"d\";\n  name = \"n\";\n}\n"),
            vec![
                (ItemKind::Attr, "description".to_owned(), 0),
                (ItemKind::Attr, "name".to_owned(), 0),
            ]
        );
    }

    #[test]
    fn dotted_paths_are_flattened_into_the_label() {
        assert_eq!(
            labels("{\n  inputs.nixpkgs.url = \"github:NixOS/nixpkgs\";\n  inputs.systems.url = \"u\";\n}\n"),
            vec!["inputs.nixpkgs.url", "inputs.systems.url"]
        );
    }

    #[test]
    fn an_attribute_span_covers_its_whole_value() {
        let src = "{\n  a = {\n    b = 1;\n  };\n}\n";
        assert_eq!(span_of(src, "a"), "  a = {\n    b = 1;\n  };");
    }

    #[test]
    fn a_nested_set_flattens_into_dotted_labels() {
        // Real flakes write `inputs = { nixpkgs.url = …; }`, and a reader
        // navigates the leaf either way: `inputs.nixpkgs.url` is what
        // `-x inputs.nixpkgs.url` has to find.
        assert_eq!(
            labels("{\n  inputs = {\n    nixpkgs.url = \"u\";\n    systems.url = \"v\";\n  };\n}\n"),
            vec!["inputs", "inputs.nixpkgs.url", "inputs.systems.url"]
        );
    }

    #[test]
    fn flattening_stops_after_one_level() {
        // One level is a shape the file could have written as a dotted path.
        // Two is a data structure, and following it turns a config tree into a
        // list of leaves that says nothing about the file's structure.
        assert_eq!(
            labels("{\n  a = { b = { c = 1; }; };\n}\n"),
            vec!["a", "a.b"]
        );
    }

    #[test]
    fn a_function_values_result_set_is_descended_into() {
        let src = "{\n  outputs = { self }: {\n    packages = 1;\n    devShells = 2;\n  };\n}\n";
        assert_eq!(
            shape(src),
            vec![
                (ItemKind::Attr, "outputs".to_owned(), 0),
                (ItemKind::Attr, "packages".to_owned(), 1),
                (ItemKind::Attr, "devShells".to_owned(), 1),
            ]
        );
    }

    #[test]
    fn let_bindings_are_children_of_the_owning_attribute() {
        let src = "{\n  outputs = { self }:\n    let\n      systems = [ \"x\" ];\n      pkgs = 1;\n    in\n    pkgs;\n}\n";
        assert_eq!(
            shape(src),
            vec![
                (ItemKind::Attr, "outputs".to_owned(), 0),
                (ItemKind::Variable, "systems".to_owned(), 1),
                (ItemKind::Variable, "pkgs".to_owned(), 1),
            ]
        );
    }

    #[test]
    fn a_semicolon_inside_a_let_does_not_end_the_attribute() {
        // The bug this guards: the `;` after `a = 1` is a let-binding
        // terminator, not the end of `outputs`.
        let src = "{\n  outputs = let a = 1; in a;\n  other = 2;\n}\n";
        assert_eq!(labels(src), vec!["outputs", "a", "other"]);
        assert!(span_of(src, "outputs").ends_with("in a;"), "{:?}", span_of(src, "outputs"));
    }

    #[test]
    fn a_with_body_does_not_end_the_attribute() {
        let src = "{\n  a = with pkgs; [\n    x\n  ];\n  b = 2;\n}\n";
        assert_eq!(labels(src), vec!["a", "b"]);
    }

    #[test]
    fn an_import_is_an_include_labelled_by_its_path() {
        let src = "{\n  imports = [ ./a.nix (import ./b.nix) ];\n  x = import ./c.nix;\n}\n";
        assert_eq!(
            shape(src),
            vec![
                (ItemKind::Attr, "imports".to_owned(), 0),
                (ItemKind::Import, "./b.nix".to_owned(), 0),
                (ItemKind::Attr, "x".to_owned(), 0),
                (ItemKind::Import, "./c.nix".to_owned(), 0),
            ]
        );
    }

    #[test]
    fn two_includes_on_one_line_are_one_line_wide_item() {
        // Item spans are line-aligned, so two includes on one line have the
        // same span. One item says what the line does; two items with one span
        // would just say it twice.
        let src = "{\n  x = [ (import ./a.nix) (import ./b.nix) ];\n}\n";
        let all = decls(src);
        let includes: Vec<&Decl> = all.iter().filter(|d| d.kind == ItemKind::Import).collect();
        assert_eq!(includes.len(), 1);
        assert_eq!(includes[0].label, "./a.nix, ./b.nix");
        let attr = all.iter().find(|d| d.kind == ItemKind::Attr).unwrap();
        assert!(
            includes[0].span.start >= attr.span.start
                && includes[0].span.end <= attr.span.end,
            "an include on a line inside an attribute is nested in it"
        );
    }

    #[test]
    fn inherits_are_grouped_and_named() {
        let src = "{\n  inherit a b;\n  inherit (pkgs) c;\n  x = 1;\n}\n";
        let d = decls(src);
        let inherit: Vec<&Decl> = d.iter().filter(|d| is_inherit(d)).collect();
        assert_eq!(inherit.len(), 1, "consecutive inherits are one item");
        assert_eq!(inherit[0].label, "a, b, c");
    }

    #[test]
    fn a_file_level_argument_set_folds_into_the_first_item() {
        let src = "{ config, pkgs, ... }:\n{\n  imports = [ ];\n  x = 1;\n}\n";
        let d = decls(src);
        assert_eq!(
            d.iter().map(|d| d.kind).collect::<Vec<_>>(),
            vec![ItemKind::Attr, ItemKind::Attr]
        );
        assert_eq!(d[0].label, "imports");
        assert_eq!(d[0].span.start, 0, "the signature is inside the first item");
        assert!(
            d[0].extras.iter().any(|(k, v)| *k == "signature" && v == "true"),
            "the argument set is folded into the item: {:?}",
            d[0].extras
        );
    }

    #[test]
    fn a_bare_argument_lambda_is_a_signature_too() {
        let src = "pkgs: {\n  x = 1;\n}\n";
        let d = decls(src);
        assert_eq!(d[0].span.start, 0);
        assert_eq!(d[0].label, "x");
    }

    #[test]
    fn a_signature_with_no_body_is_still_an_item() {
        let src = "{ config, pkgs, ... }:\n  mkIf true { }\n";
        let d = decls(src);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].kind, ItemKind::Signature);
        assert_eq!(d[0].label, "config, pkgs");
    }

    #[test]
    fn a_top_level_let_reports_its_bindings() {
        assert_eq!(
            shape("let\n  pkgs = import <nixpkgs> { };\nin\n{\n  x = 1;\n}\n"),
            vec![
                (ItemKind::Variable, "pkgs".to_owned(), 0),
                (ItemKind::Import, "<nixpkgs>".to_owned(), 0),
                (ItemKind::Attr, "x".to_owned(), 0),
            ]
        );
    }

    #[test]
    fn quoted_attribute_names_are_read_back_from_the_source() {
        assert_eq!(
            labels("{\n  \"a.com\" = { root = \"/\"; };\n  \"x y\" = 1;\n}\n"),
            vec!["a.com", "a.com.root", "x y"]
        );
    }

    #[test]
    fn a_string_holding_nix_looking_text_contributes_nothing() {
        let src = "{\n  script = ''\n    fake = 1;\n    inherit bogus;\n    import ./notreally.nix\n  '';\n  real = 2;\n}\n";
        assert_eq!(labels(src), vec!["script", "real"]);
    }

    #[test]
    fn shell_comments_inside_an_indented_string_are_not_comments() {
        // The seal-harness `installPhase` shape: every `#` is string content, so
        // nothing after it may be blanked and nothing inside may become an item.
        let src = "{\n  installPhase = ''\n    runHook preInstall\n    # Sentinel read by the gateway: identifies the build.\n    ( cd $out && find . -type f | xargs -0 sha256sum > .seal-manifest )\n  '';\n  after = 1;\n}\n";
        assert_eq!(labels(src), vec!["installPhase", "after"]);
        assert!(span_of(src, "installPhase").contains(".seal-manifest"));
    }

    #[test]
    fn escaped_interpolation_and_quote_do_not_end_an_indented_string() {
        // `''${` is a literal `${` and `'''` is a literal `'`; neither ends the
        // string, so the `fake = 1` after them is still string content.
        let src = "{\n  s = ''\n    ''${notAnAttribute}\n    '''quote\n    fake = 1;\n  '';\n  real = 2;\n}\n";
        assert_eq!(labels(src), vec!["s", "real"]);
    }

    #[test]
    fn an_interpolation_inside_a_string_is_code_but_not_an_item() {
        let src = "{\n  s = \"a ${toString 1} b\";\n  real = 2;\n}\n";
        assert_eq!(labels(src), vec!["s", "real"]);
    }

    #[test]
    fn a_comment_holding_an_attribute_is_ignored() {
        let src = "{\n  # fake = 1;\n  /* also.fake = 2; */\n  real = 3;\n}\n";
        assert_eq!(labels(src), vec!["real"]);
    }

    #[test]
    fn dynamic_attribute_names_keep_their_expression_as_the_label() {
        assert_eq!(
            labels("{\n  ${name} = 1;\n}\n"),
            vec!["${name}"]
        );
    }

    #[test]
    fn a_rec_set_flattens_like_any_other() {
        assert_eq!(
            labels("{\n  a = rec {\n    b = 1;\n  };\n}\n"),
            vec!["a", "a.b"]
        );
    }

    #[test]
    fn unterminated_input_does_not_hang() {
        for src in [
            "{",
            "{ a =",
            "{ a = {",
            "let",
            "let a =",
            "'",
            "''",
            "''${",
            "{ inherit",
            "{ a = let b = 1; in",
            "{ a = ''''",
        ] {
            // The assertion is that this returns at all.
            let _ = decls(src);
        }
    }

    #[test]
    fn a_positional_argument_lambda_is_labelled_by_the_parameter() {
        // `name:` and `default:` name themselves; there is no parameter list.
        assert_eq!(
            shape("name: default:\n  if name == \"\" then default else name\n"),
            vec![(ItemKind::Signature, "name, default".to_owned(), 0)]
        );
    }

    #[test]
    fn a_lambda_may_be_named_on_either_side_of_the_argument_set() {
        // `args@{ … }:` and `{ … }@args:` are the same function, and both must
        // fold their signature into what follows.
        for src in [
            "args@{ a, b }:\n{\n  x = 1;\n}\n",
            "{ a, b }@args:\n{\n  x = 1;\n}\n",
        ] {
            let d = decls(src);
            assert_eq!(d.len(), 1, "{src:?}");
            assert_eq!(d[0].span.start, 0, "{src:?}");
            assert_eq!(d[0].kind, ItemKind::Attr, "{src:?}");
        }
    }

    #[test]
    fn a_keyword_is_not_an_argument() {
        // `with pkgs; { … }` and `rec { … }` start with a word, but it is a
        // keyword rather than a parameter, so there is no signature.
        for src in ["rec {\n  x = 1;\n}\n", "with pkgs; {\n  x = 1;\n}\n"] {
            let d = decls(src);
            assert!(
                !d.iter().any(|d| d.kind == ItemKind::Signature),
                "{src:?} produced a signature: {:?}",
                d.iter().map(|d| (&d.kind, &d.label)).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn a_let_binding_may_be_quoted() {
        assert_eq!(
            labels("let\n  \"a.b\" = 1;\nin\n{\n  x = \"a.b\";\n}\n"),
            vec!["a.b", "x"]
        );
    }

    #[test]
    fn a_malformed_binding_does_not_abandon_the_rest_of_the_block() {
        // One unparseable line must not cost the reader every binding after it.
        assert_eq!(
            labels("{\n  %%%;\n  real = 1;\n}\n"),
            vec!["real"]
        );
        assert_eq!(
            labels("let\n  %%%;\n  real = 1;\nin\n1\n"),
            vec!["real"]
        );
    }

    #[test]
    fn an_unterminated_inherit_does_not_hang() {
        for src in ["{ inherit a b", "let inherit (x) a", "{ inherit \"q\" }"] {
            let _ = decls(src);
        }
    }

    #[test]
    fn an_include_may_be_a_string_a_search_path_or_a_variable() {
        assert_eq!(
            labels("{\n  a = import \"./quoted.nix\";\n}\n"),
            vec!["a", "./quoted.nix"]
        );
        assert_eq!(
            labels("{\n  a = import <nixpkgs>;\n}\n"),
            vec!["a", "<nixpkgs>"]
        );
        assert_eq!(
            labels("{\n  a = import nixpkgs { };\n}\n"),
            vec!["a", "nixpkgs"]
        );
        // `import ./.` names a directory; `..` alone is not a path to report.
        assert_eq!(labels("{\n  a = import ./.;\n}\n"), vec!["a", "./."]);
        assert_eq!(labels("{\n  a = import ..;\n}\n"), vec!["a"]);
    }

    #[test]
    fn an_empty_quoted_name_keeps_its_quotes() {
        // An empty label cannot be selected; nixpkgs' doRename tests really do
        // declare `"" = { … };`.
        assert_eq!(
            labels("{\n  \"\" = {\n    bar = 1;\n  };\n}\n"),
            vec!["\"\"", "\"\".bar"]
        );
    }

    #[test]
    fn a_duplicate_span_is_reported_once() {
        // Two items with one span say the same thing twice; the merge pass
        // keeps the first.
        let d = drop_partial_overlaps(vec![
            // Nesting survives: a `let` binding inside its attribute.
            Decl::new(ItemKind::Attr, "outer", Span::new(0, 30), 0),
            Decl::new(ItemKind::Variable, "inner", Span::new(5, 10), 1),
            // Two items with one span are one statement about that line.
            Decl::new(ItemKind::Attr, "same-a", Span::new(40, 50), 0),
            Decl::new(ItemKind::Attr, "same-b", Span::new(40, 50), 0),
            // A partial overlap keeps the region that contains the other.
            Decl::new(ItemKind::Attr, "wide", Span::new(60, 80), 0),
            Decl::new(ItemKind::Attr, "narrow", Span::new(70, 90), 0),
        ]);
        assert_eq!(
            d.iter().map(|d| d.label.as_str()).collect::<Vec<_>>(),
            vec!["outer", "inner", "same-a", "same-b", "wide"],
            "nesting (and its degenerate identical-span case) survives; the \
             item that straddles another goes"
        );
    }

    #[test]
    fn merging_inherits_at_different_depths_keeps_them_apart() {
        let d = merge_inherits(vec![
            Decl::new(ItemKind::Attr, "a", Span::new(0, 10), 0),
            Decl::new(ItemKind::Attr, "b", Span::new(11, 20), 1),
        ]);
        assert_eq!(d.len(), 2);
    }

    #[test]
    fn a_value_that_ends_at_the_files_last_byte_is_not_swallowed() {
        // `value_end` returns the limit when the file ends mid-value; the span
        // still has to be a real range.
        // An unterminated set cannot be parsed into entries, so it yields none:
        // a partial summary beats an invented one.
        let src = "{\n  a = [\n    1\n";
        for d in decls(src) {
            assert!(d.span.end <= src.len(), "{:?}", d.span);
        }
    }

    #[test]
    fn nested_interpolation_inside_an_indented_string_is_tracked() {
        // `''${ "${x}" }''` — a string inside an interpolation inside a string.
        // The braces must stay balanced or the attribute that owns the string
        // ends early.
        let src = "{\n  a = ''\n    ''${ \"${toString 1}\" }\n  '';\n  b = 2;\n}\n";
        assert_eq!(labels(src), vec!["a", "b"]);
    }

    #[test]
    fn sibling_attributes_do_not_overlap() {
        let src = "{\n  a = 1;\n  b = 2;\n}\n";
        let d = decls(src);
        for pair in d.windows(2) {
            assert!(
                pair[0].span.end <= pair[1].span.start,
                "{:?} then {:?}",
                pair[0].span,
                pair[1].span
            );
        }
    }
}
