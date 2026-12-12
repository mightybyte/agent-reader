//! Haskell source summarizer.
//!
//! Reports every top-level declaration with the byte span of its body:
//! modules, pragmas, imports, data/newtype/type/family/class/instance
//! declarations, type signatures (folded into the definitions they describe),
//! value bindings, fixities, pattern synonyms and foreign imports.
//!
//! The import list is the one exception to "one item per declaration": it is
//! reported as a single item covering the whole section, so it costs one entry
//! rather than one per `import` line.
//!
//! ## Layout
//!
//! A declaration at column 1 starts a new top-level item. It runs until the
//! next column-1 line that cannot continue it (an operator continuation,
//! `deriving`, `where`, `|`, `,`, `=`, ...). Working from column-1 lines
//! rather than real indentation columns keeps this robust against the tabs and
//! spaces mix found in real files: a declaration can never be mis-nested
//! because a stray tab made it look deeper than it is.
//!
//! ## Why not a parser
//!
//! GHC's parser needs a package environment and cannot tolerate a partial or
//! broken file — exactly when a summary is most useful. A tolerant line
//! scanner answers for every input, including files mid-edit, and its offsets
//! are exact because they are taken from the original bytes.

use crate::item::{Item, ItemKind};
use crate::scan::{
    collapse, find_at_depth0, is_symbol, is_symbol_char, split_word, take_ident, truncate, Mask,
};
use crate::source::{Source, Span};
use crate::summarize::{Summarize, SummaryOptions};
use crate::Summary;

pub struct Haskell;

impl Summarize for Haskell {
    fn name(&self) -> &'static str {
        "haskell"
    }

    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary {
        let items = collect(source, opts);
        Summary::new(source, self.name(), items).with_metadata("language", "haskell")
    }
}

/// A declaration before its span is finalised.
struct Decl {
    kind: ItemKind,
    label: String,
    /// Binding name, used to match a signature to its definition.
    name: String,
    span: Span,
    depth: u16,
    extras: Vec<(&'static str, String)>,
}

fn collect(source: &Source, opts: &SummaryOptions) -> Vec<Item> {
    let mask = Mask::haskell(source.text());
    let masked = mask.masked();
    let lines: Vec<&str> = masked.lines().collect();

    let mut decls: Vec<Decl> = pragma_decls(source, &mask);

    // A signature awaiting the definition it belongs to.
    let mut pending: Option<(Span, Vec<String>)> = None;

    for block in top_level_blocks(&lines) {
        let head = lines[block.start].trim_end();
        let Some(decl) = classify(
            head,
            source.span_of_lines(block.start + 1, block.end + 1),
            &lines,
            &block,
        ) else {
            continue;
        };

        if decl.kind == ItemKind::Signature {
            let names = decl
                .extras
                .iter()
                .find(|(k, _)| *k == "names")
                .map(|(_, v)| v.split(", ").map(str::to_owned).collect())
                .unwrap_or_default();
            pending = Some(match pending.take() {
                // Consecutive signatures group together.
                Some((prev, mut prev_names)) => {
                    prev_names.extend(names);
                    (prev.merge(decl.span), prev_names)
                }
                None => (decl.span, names),
            });
            continue;
        }

        // Fold a preceding signature into the definition it describes. The
        // merged span covers both, so a reader gets the type and the body.
        if matches!(decl.kind, ItemKind::Function | ItemKind::OtherDecl) {
            if let Some((sig_span, names)) = pending.take() {
                if names.is_empty() || names.contains(&decl.name) {
                    let mut d = Decl {
                        span: sig_span.merge(decl.span),
                        extras: decl.extras,
                        ..decl
                    };
                    d.extras.push(("signature", "true".to_string()));
                    decls.push(d);
                    continue;
                }
                // Signature for something else: emit it on its own, keeping
                // file order intact by pushing before this declaration.
                decls.push(signature_decl(source, sig_span, &names));
            }
        } else if let Some(rest) = pending.take() {
            decls.push(signature_decl(source, rest.0, &rest.1));
        }

        decls.push(decl);
    }

    if let Some((span, names)) = pending {
        decls.push(signature_decl(source, span, &names));
    }

    decls.sort_by_key(|d| (d.span.start, d.span.end));

    // Drop declarations swallowed by a containing one. The common case is
    // `instance {-# OVERLAPPABLE #-} ...`: the pragma is only a *modifier* of
    // the instance, so listing it separately both duplicates structure and
    // makes spans overlap. A real top-level pragma never sits inside another
    // declaration.
    let mut kept: Vec<Decl> = Vec::with_capacity(decls.len());
    for decl in decls {
        let contained = kept.iter().any(|outer: &Decl| {
            outer.span.start <= decl.span.start && decl.span.end <= outer.span.end
        });
        if !contained {
            kept.push(decl);
        }
    }
    let decls = kept;

    // One item for the whole import list, not one per `import` line.
    let decls = merge_imports(decls);

    decls
        .into_iter()
        // `--no-noise` is documented to drop the import list, and it is the
        // one item in a Haskell summary that a reader asking for "the
        // structure" is least likely to want.
        .filter(|d| opts.include_noise || d.kind != ItemKind::Import)
        .filter(|d| opts.wants_kind(d.kind))
        .map(|d| {
            let mut item = Item::new(d.kind, d.label, d.span)
                .with_depth(d.depth)
                .with_extra("bytes", d.span.len().to_string());
            for (k, v) in d.extras {
                item = item.with_extra(k, v);
            }
            item.anchor(source);
            item
        })
        .collect()
}

/// Collapse the file's import list into a single item.
///
/// Imports are rarely what a reader came for: they are a block of setup lines
/// between the module header and the code. One item per `import` line spends
/// the reader's attention — and, with `--max-items`, the item budget — on the
/// least interesting part of the file, and pushes the declarations that do
/// matter down the list.
///
/// Merging them keeps the section fully addressable: the item's span covers
/// every import (comments and blank lines between them included), so
/// `-x kind:import` returns the whole section byte for byte, and `line:N` on
/// any import line still lands on it.
///
/// Only *adjacent* imports merge. A pragma or a declaration between two
/// imports keeps them apart, so a merged span never silently swallows
/// something that is not an import.
fn merge_imports(decls: Vec<Decl>) -> Vec<Decl> {
    let mut out: Vec<Decl> = Vec::with_capacity(decls.len());
    // The import section under construction, and the modules it names.
    let mut section: Option<Decl> = None;
    let mut modules: Vec<String> = Vec::new();

    for decl in decls {
        if decl.kind != ItemKind::Import {
            flush_imports(&mut section, &mut modules, &mut out);
            out.push(decl);
            continue;
        }
        modules.push(decl.name.clone());
        section = Some(match section.take() {
            Some(mut prev) => {
                prev.span = prev.span.merge(decl.span);
                prev
            }
            None => decl,
        });
    }
    flush_imports(&mut section, &mut modules, &mut out);
    out
}

/// Finish the import section accumulated in `section` and push it to `out`.
fn flush_imports(section: &mut Option<Decl>, modules: &mut Vec<String>, out: &mut Vec<Decl>) {
    let Some(mut decl) = section.take() else {
        return;
    };
    // An `import` with no module after it (`import` alone on a line, only
    // reachable in a file mid-edit) contributes no name; a blank label would
    // make the item unselectable.
    let modules: Vec<String> = std::mem::take(modules)
        .into_iter()
        .filter(|m| !m.is_empty())
        .collect();

    // One import keeps its module name as the label, as before. A section is
    // labelled by every module it imports, so the item says what it contains
    // rather than just that imports exist, and it stays distinguishable from
    // the other sections of a CPP-heavy file. Long lists are truncated like
    // every other label in this crate, because `-o labels` is one line per
    // item; `import_count` keeps the count that truncation drops.
    decl.label = if modules.is_empty() {
        "<import>".to_owned()
    } else if decl.label.is_empty() || modules.len() > 1 {
        truncate(&modules.join(", "), 120)
    } else {
        decl.label.clone()
    };
    decl.name = "imports".to_owned();
    // Always present, so `-x import_count:N` works uniformly and a label cut
    // off by the length limit still says how many imports it stands for.
    decl.extras
        .push(("import_count", modules.len().to_string()));
    out.push(decl);
}

fn signature_decl(source: &Source, span: Span, names: &[String]) -> Decl {
    let label = names.join(", ");
    Decl {
        kind: ItemKind::Signature,
        label: label.clone(),
        name: label,
        span,
        depth: 0,
        extras: vec![("names", names.join(", "))],
    }
    .tap_lines(source)
}

impl Decl {
    /// Signatures emitted standalone carry no body; trim nothing but keep the
    /// span as-is. Present for symmetry with definitions.
    fn tap_lines(self, _source: &Source) -> Decl {
        self
    }
}

fn pragma_decls(source: &Source, mask: &Mask) -> Vec<Decl> {
    let text = source.text();
    mask.pragmas()
        .iter()
        // Only line-initial pragmas are top-level declarations. `import {-# SOURCE #-} M`
        // and `{-# UNPACK #-} !Int` in a record field belong to the
        // declaration around them; reporting them separately invents items
        // that overlap their parent and bury the real structure in noise.
        .filter(|&&span| {
            let line_start = source.line_start(source.line_of(span.start));
            text[line_start..span.start].trim().is_empty()
        })
        .map(|&span| {
            let inner = text[span.start..span.end]
                .trim_start_matches("{-#")
                .trim_end_matches("#-}")
                .trim();
            let (word, rest) = split_word(inner);
            let detail = if word == "LANGUAGE" {
                collapse(&rest.replace(',', " "))
            } else {
                collapse(rest)
            };
            let label = if word.is_empty() {
                "pragma".to_owned()
            } else if detail.is_empty() {
                word.to_owned()
            } else {
                format!("{word}: {detail}")
            };
            Decl {
                kind: ItemKind::Pragma,
                label,
                name: word.to_owned(),
                span,
                depth: 0,
                extras: vec![("pragma", word.to_owned())],
            }
        })
        .collect()
}

#[derive(Debug)]
struct Block {
    /// 0-based index of the first line.
    start: usize,
    /// 0-based index of the last line belonging to the block.
    end: usize,
}

/// Split masked lines into column-1 blocks.
fn top_level_blocks(lines: &[&str]) -> Vec<Block> {
    let mut blocks = Vec::new();
    let n = lines.len();
    let mut i = 0;

    while i < n && lines[i].trim().is_empty() {
        i += 1;
    }

    while i < n {
        let start = i;
        let mut end = i;
        i += 1;
        while i < n {
            let line = lines[i];
            if line.trim().is_empty() {
                // Interior blank lines do not extend the block; trailing ones
                // are excluded automatically.
                i += 1;
                continue;
            }
            if !line.starts_with(char::is_whitespace) {
                if continues_block(line) && !starts_new_decl(line) {
                    end = i;
                    i += 1;
                    continue;
                }
                break;
            }
            end = i;
            i += 1;
        }
        blocks.push(Block { start, end });
    }
    blocks
}

/// A column-1 line that continues the preceding declaration.
fn continues_block(line: &str) -> bool {
    let t = line.trim_end();
    let word = t.split_whitespace().next().unwrap_or("");
    matches!(word, "deriving" | "where" | "in" | "then" | "else")
        || t.starts_with('|')
        || t.starts_with(',')
        || t.starts_with('=')
        || t.starts_with("->")
        || t.starts_with("=>")
        || t.starts_with("deriving")
        || (word == "where")
}

/// Heuristic: does this column-1 line begin a new top-level declaration?
fn starts_new_decl(line: &str) -> bool {
    let (word, _) = split_word(line);
    matches!(
        word,
        "module"
            | "import"
            | "data"
            | "newtype"
            | "type"
            | "class"
            | "instance"
            | "foreign"
            | "default"
            | "infix"
            | "infixl"
            | "infixr"
            | "pattern"
    )
}

fn classify(head: &str, span: Span, lines: &[&str], block: &Block) -> Option<Decl> {
    let t = head.trim_start();
    if t.starts_with('#') {
        return None;
    }
    let (word, rest) = split_word(t);

    let base = |kind: ItemKind, label: String, name: String| Decl {
        kind,
        label,
        name,
        span,
        depth: 0,
        extras: Vec::new(),
    };

    match word {
        "module" => {
            let name = take_ident(rest).to_owned();
            let label = if name.is_empty() {
                "module".to_owned()
            } else {
                name.clone()
            };
            Some(base(ItemKind::Module, label, name))
        }
        "import" => {
            let name = import_target(rest);
            let label = if name.is_empty() {
                "<import>".to_owned()
            } else {
                name.clone()
            };
            Some(base(ItemKind::Import, label, name))
        }
        "data" | "newtype" => {
            let r = rest.trim_start();
            if word == "data" && r.starts_with("family") {
                let name = take_ident(r.trim_start_matches("family")).to_owned();
                let label = format!("family {name}");
                return Some(base(ItemKind::TypeFamily, label, name));
            }
            let name = data_name(r);
            let kind = if word == "data" {
                ItemKind::Data
            } else {
                ItemKind::Newtype
            };
            let mut decl = base(kind, name.clone(), name);
            decl.extras = constructors(lines, block);
            Some(decl)
        }
        "type" => {
            let r = rest.trim_start();
            if r.starts_with("family") {
                let name = take_ident(r.trim_start_matches("family")).to_owned();
                let label = format!("family {name}");
                return Some(base(ItemKind::TypeFamily, label, name));
            }
            if let Some(after) = r.strip_prefix("instance") {
                let name = take_ident(after).to_owned();
                let label = format!("instance {name}");
                return Some(base(ItemKind::TypeInstance, label, name));
            }
            if let Some(after) = r.strip_prefix("role") {
                let name = take_ident(after).to_owned();
                let label = format!("role {name}");
                return Some(base(ItemKind::TypeAlias, label, name));
            }
            let name = take_ident(r).to_owned();
            Some(base(ItemKind::TypeAlias, name.clone(), name))
        }
        "class" => {
            let name = class_name(rest);
            Some(base(ItemKind::TypeClass, name.clone(), name))
        }
        "instance" => {
            let head_text = instance_head(rest, lines, block);
            Some(base(ItemKind::Instance, head_text.clone(), head_text))
        }
        "foreign" => {
            let name = take_ident(foreign_name(rest)).to_owned();
            let label = format!("foreign {name}");
            Some(base(ItemKind::ForeignImport, label, name))
        }
        "default" => Some(base(ItemKind::Default, collapse(t), "default".to_owned())),
        "infix" | "infixl" | "infixr" => Some(base(ItemKind::Fixity, collapse(t), word.to_owned())),
        "pattern" => {
            let name = take_ident(rest).to_owned();
            Some(base(ItemKind::PatternSynonym, name.clone(), name))
        }
        "deriving" => Some(base(ItemKind::Deriving, collapse(t), "deriving".to_owned())),
        _ => {
            if let Some(names) = signature_names(t) {
                let label = names.join(", ");
                let mut decl = base(ItemKind::Signature, label, names.join(", "));
                decl.extras.push(("names", names.join(", ")));
                return Some(decl);
            }
            binding_name(t).map(|name| base(ItemKind::Function, name.clone(), name))
        }
    }
}

/// `import qualified "pkg" Data.Map as M` -> `Data.Map`
/// The name a `data`/`newtype` head declares.
///
/// Prefix (`data Foo a = ...`) is the common case and the first identifier is
/// the name. But Haskell also allows infix heads, where the declared name is
/// the *operator* and the identifiers before it are type variables:
///
/// ```text
/// data a :<|> b = a :<|> b
/// data (path :: k) :> (a :: Type) = ...
/// ```
///
/// Taking the first identifier there yields `a`, or nothing at all when the
/// head opens with a parenthesised kind signature. Both are what an earlier
/// version of this scanner did: `data a :<|> b` was labelled `a` and
/// `data (path :: k) :> (a :: Type)` was labelled the empty string. The span
/// was always right; only the label was wrong, which matters because the label
/// is what `-x`, `-o labels` and every selector are keyed on.
///
/// So: blank out parenthesised groups (they hold kind signatures, never the
/// declared name), and if an operator symbol appears, that is the name.
fn data_name(rest: &str) -> String {
    // Blank parenthesised groups, preserving nothing but the separation --
    // nesting is handled by repeated passes because the input is a single
    // declaration head, not a whole file.
    let mut flat = String::with_capacity(rest.len());
    let mut depth = 0usize;
    for c in rest.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ if depth == 0 => flat.push(c),
            _ => {}
        }
    }

    // An operator after `data`/`newtype` means an infix head.
    if let Some((idx, sym)) = first_symbol_token(&flat) {
        // Guard against `data Foo = Bar | Baz` where the operator-looking token
        // is the `=` or `|` that separates constructors.
        if sym != "=" && sym != "|" && idx > 0 {
            return sym;
        }
    }

    take_ident(&flat).to_owned()
}

/// First run of operator characters that is not attached to an identifier.
fn first_symbol_token(s: &str) -> Option<(usize, String)> {
    let mut start = None;
    for (i, c) in s.char_indices() {
        if is_symbol_char(c) {
            if start.is_none() {
                start = Some(i);
            }
        } else if let Some(b) = start.take() {
            let tok = &s[b..i];
            // `::` is a signature operator, never a declared name.
            if is_symbol(tok) && tok != "::" {
                return Some((b, tok.to_owned()));
            }
        }
    }
    if let Some(b) = start {
        let tok = &s[b..];
        if is_symbol(tok) && tok != "::" {
            return Some((b, tok.to_owned()));
        }
    }
    None
}

fn import_target(rest: &str) -> String {
    let mut r = rest.trim_start();
    if let Some(s) = r.strip_prefix("qualified") {
        r = s.trim_start();
    }
    // Optional explicit package name: `import "base" Data.List`.
    if r.starts_with('"') {
        if let Some(close) = r[1..].find('"') {
            r = r[2 + close..].trim_start();
        }
    }
    if let Some(s) = r.strip_prefix("safe") {
        r = s.trim_start();
    }
    take_ident(r).to_owned()
}

/// `class (Eq a) => Ord a | a -> b where` -> `Ord`
fn class_name(rest: &str) -> String {
    let r = rest.trim_start();
    if let Some((i, _)) = find_at_depth0(r, &["=>"]) {
        return take_ident(r[i + 2..].trim_start()).to_owned();
    }
    take_ident(r).to_owned()
}

/// Reconstruct `instance <head>`, stopping before the `where` body.
fn instance_head(rest: &str, lines: &[&str], block: &Block) -> String {
    let mut head = String::new();
    let mut idx = block.start;
    let mut first = true;
    while idx <= block.end && idx < lines.len() {
        let chunk: &str = if first {
            first = false;
            rest
        } else {
            lines[idx].trim()
        };
        if let Some((i, _)) = find_at_depth0(chunk, &["where"]) {
            head.push_str(&chunk[..i]);
            break;
        }
        head.push_str(chunk);
        head.push(' ');
        idx += 1;
    }
    collapse(&head)
}

fn foreign_name(rest: &str) -> &str {
    let mut r = rest.trim_start();
    for kw in [
        "import",
        "export",
        "ccall",
        "capi",
        "javascript",
        "stdcall",
        "prim",
        "unsafe",
        "safe",
        "interruptible",
    ] {
        while let Some(s) = r.strip_prefix(kw) {
            r = s.trim_start();
        }
    }
    if r.starts_with('"') {
        if let Some(close) = r[1..].find('"') {
            r = r[2 + close..].trim_start();
        }
    }
    r
}

/// Constructor names of a `data`/`newtype` declaration.
fn constructors(lines: &[&str], block: &Block) -> Vec<(&'static str, String)> {
    let mut ctors: Vec<String> = Vec::new();

    #[derive(PartialEq)]
    enum Mode {
        /// Looking for the `=` (algebraic) or `where` (GADT) that starts the
        /// constructors.
        Head,
        Algebraic,
        Gadt,
    }
    let mut mode = Mode::Head;

    let last = block.end.min(lines.len().saturating_sub(1));
    for line in lines.iter().take(last + 1).skip(block.start) {
        let trimmed = line.trim();
        // A deriving clause ends the constructor list; its class names are
        // not constructors.
        if trimmed.starts_with("deriving") {
            break;
        }
        match mode {
            Mode::Head => {
                if let Some((i, _)) = find_at_depth0(line, &["="]) {
                    mode = Mode::Algebraic;
                    collect_alternatives(&line[i + 1..], &mut ctors);
                } else if find_at_depth0(line, &["where"]).is_some() {
                    mode = Mode::Gadt;
                }
            }
            Mode::Algebraic => collect_alternatives(line, &mut ctors),
            Mode::Gadt => {
                // `Ctor :: Type -> Ctor`.
                if let Some((i, _)) = find_at_depth0(trimmed, &["::"]) {
                    if let Some(name) = ctor_name(trimmed[..i].trim()) {
                        push_unique(&mut ctors, name);
                    }
                }
            }
        }
    }

    if ctors.is_empty() {
        Vec::new()
    } else {
        vec![("constructors", ctors.join(", "))]
    }
}

/// Collect constructor names from the alternatives in `chunk`.
///
/// A constructor is the identifier that follows `=` or `|` at bracket depth 0,
/// or an infix `:`-operator. Nothing else counts: a field's type (`Maybe`,
/// `Text`) and a deriving class (`Eq`, `Show`) are also capitalised, and
/// treating every capitalised token as a constructor — the obvious
/// implementation — reports them all as constructors.
fn collect_alternatives(chunk: &str, out: &mut Vec<String>) {
    let bytes = chunk.as_bytes();
    let mut depth: i32 = 0;
    let mut expect = true;
    let mut i = 0;

    while i < bytes.len() {
        let c = bytes[i];

        // A deriving clause can share the line with the last constructor.
        if depth == 0 && chunk[i..].starts_with("deriving") {
            return;
        }

        match c {
            b'(' | b'[' | b'{' => {
                depth += 1;
                i += 1;
                expect = false;
                continue;
            }
            b')' | b']' | b'}' => {
                depth = (depth - 1).max(0);
                i += 1;
                continue;
            }
            b'|' | b'=' if depth == 0 => {
                expect = true;
                i += 1;
                continue;
            }
            b',' if depth == 0 => {
                // A comma at depth 0 separates declaration arguments, not
                // constructors; ignore.
                i += 1;
                expect = false;
                continue;
            }
            _ => {}
        }

        if depth > 0 {
            i += 1;
            continue;
        }

        // Infix constructor: `a :+: b`, `a :| b`. The operator sits *after*
        // the first argument, so it is found outside the `expect` state.
        if c == b':' {
            let start = i;
            while i < bytes.len() && (bytes[i] == b':' || (bytes[i] as char).is_ascii_punctuation())
            {
                i += 1;
            }
            let name = &chunk[start..i];
            // `::` is a type annotation, not a constructor; a real infix
            // constructor is `:` plus at least one other symbol (`:+`, `:|`,
            // `:->`). `:` alone is the list cons, which names no constructor.
            if name.len() > 1 && name.chars().any(|ch| ch != ':') {
                push_unique(out, name.to_owned());
            }
            expect = false;
            continue;
        }

        if !expect {
            i += 1;
            continue;
        }

        if c.is_ascii_uppercase() {
            let start = i;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'\'')
            {
                i += 1;
            }
            push_unique(out, chunk[start..i].to_owned());
            expect = false;
            continue;
        }

        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }

        // Something else (a lower-case type variable, a `!` strictness mark):
        // this alternative has no constructor we can name.
        expect = false;
        i += 1;
    }
}

fn push_unique(out: &mut Vec<String>, name: String) {
    if !out.contains(&name) {
        out.push(name);
    }
}

fn ctor_name(token: &str) -> Option<String> {
    let tok = token.trim();
    let first = tok.chars().next()?;
    if !first.is_uppercase() {
        return None;
    }
    // A constructor is a single identifier; stop at the first non-name char.
    let end = tok
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '\''))
        .unwrap_or(tok.len());
    if end == 0 {
        return None;
    }
    let name = &tok[..end];
    // Bare keywords never name a constructor.
    if matches!(name, "Data" | "Type" | "Forall" | "Rec" | "Pattern") && end < tok.len() {
        return None;
    }
    Some(name.to_owned())
}

/// Names in a type signature, e.g. `foo, bar :: Int -> Int`.
fn signature_names(line: &str) -> Option<Vec<String>> {
    let (i, _) = find_at_depth0(line, &["::"])?;
    let lhs = line[..i].trim();
    if lhs.is_empty() {
        return None;
    }
    let mut names = Vec::new();
    for part in lhs.split(',') {
        names.push(clean_name(part)?);
    }
    Some(names)
}

fn clean_name(part: &str) -> Option<String> {
    let p = part.trim();
    if p.is_empty() {
        return None;
    }
    if let Some(inner) = p.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
        let inner = inner.trim();
        return if is_symbol(inner) {
            Some(format!("({inner})"))
        } else {
            None
        };
    }
    let mut chars = p.chars();
    let first = chars.next()?;
    if !(first.is_alphabetic() || first == '_') {
        return None;
    }
    if p.chars()
        .all(|c| c.is_alphanumeric() || c == '_' || c == '\'' || c == '.')
    {
        Some(p.to_owned())
    } else {
        None
    }
}

/// Name of a value binding: `foo x y = ...`, `foo = ...`, `( <+> ) a b = ...`.
fn binding_name(line: &str) -> Option<String> {
    let t = line.trim_start();
    if t.starts_with(['=', '|', ',', ')', ']', '}']) {
        return None;
    }
    let (i, _) = find_at_depth0(t, &["=", "|"])?;
    let lhs = t[..i].trim();
    if lhs.is_empty() {
        return None;
    }
    // A binding's left side is a name followed by argument patterns; a bare
    // expression like `(a, b)` is not a declaration.
    if lhs.starts_with('(') {
        let inner = lhs.strip_prefix('(')?.split(')').next()?;
        return if is_symbol(inner.trim()) {
            Some(format!("({})", inner.trim()))
        } else {
            None
        };
    }
    let first = lhs.split_whitespace().next()?;
    clean_name(first)
}

/// True when the block's last line is a `where`-less continuation that should
/// not have started a block. Currently unused but kept as documentation of the
/// invariant: see `continues_block`.
#[allow(dead_code)]
fn is_continuation_token(token: &str) -> bool {
    token.starts_with('|')
        || token.starts_with(',')
        || token.starts_with('=')
        || token.starts_with("->")
        || token.starts_with("=>")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(src: &str) -> Vec<(String, String, usize, usize)> {
        let source = Source::from_text(src);
        let opts = SummaryOptions::default();
        collect(&source, &opts)
            .into_iter()
            .map(|i| {
                (
                    i.kind.as_str().to_owned(),
                    i.label,
                    i.first_line,
                    i.last_line,
                )
            })
            .collect()
    }

    fn labels(src: &str) -> Vec<String> {
        items(src).into_iter().map(|(_, l, _, _)| l).collect()
    }

    /// Infix `data` heads declare an *operator*, not the first identifier.
    ///
    /// Found by an independent declaration-counting oracle: the spans were
    /// always right, but `data a :<|> b` was labelled `a` and
    /// `data (path :: k) :> (a :: Type)` was labelled the empty string. The
    /// label is what `-x`, `-o labels` and every selector key on, so a wrong
    /// label makes the item unreachable even though its coordinates are exact.
    #[test]
    fn infix_data_declarations_are_named_by_their_operator() {
        assert_eq!(
            labels("data a :<|> b = a :<|> b\n"),
            vec![":<|>"],
            "infix head should be named by its operator"
        );
        assert_eq!(
            labels("data (path :: k) :> (a :: Type)\n"),
            vec![":>"],
            "parenthesised kind signature must not become the name"
        );
    }

    /// The prefix form must keep working, including when the head carries a
    /// kind signature or a deriving clause.
    #[test]
    fn prefix_data_declarations_keep_their_name() {
        assert_eq!(labels("data Foo = Foo\n"), vec!["Foo"]);
        assert_eq!(
            labels(
                "data Verb (method :: k1) (statusCode :: Nat) (a :: Type)\n  deriving (Generic)\n"
            ),
            vec!["Verb"]
        );
        assert_eq!(labels("newtype Bar = Bar Int\n"), vec!["Bar"]);
    }

    #[test]
    fn module_and_imports() {
        let src = "module Foo.Bar (x) where\nimport Data.List\nimport qualified Data.Map as M\n";
        // The import list is one item, not one per import.
        assert_eq!(labels(src), vec!["Foo.Bar", "Data.List, Data.Map"]);
    }

    /// The whole import section is one item, with a span covering every line
    /// of it, so `-x kind:import` still returns the bytes a reader would have
    /// got item by item before.
    #[test]
    fn import_section_is_a_single_spanning_item() {
        let src = "\
module M where

import Data.List
-- a comment inside the import list
import qualified Data.Map as M
import Control.Monad

main :: IO ()
main = pure ()
";
        let source = Source::from_text(src);
        let items = collect(&source, &SummaryOptions::default());
        let imports: Vec<_> = items
            .iter()
            .filter(|i| i.kind == ItemKind::Import)
            .collect();
        assert_eq!(
            imports.len(),
            1,
            "{:?}",
            items.iter().map(|i| &i.label).collect::<Vec<_>>()
        );
        let item = imports[0];
        assert_eq!((item.first_line, item.last_line), (3, 6));
        assert_eq!(
            source.slice(item.span).trim_end(),
            "import Data.List\n\
             -- a comment inside the import list\n\
             import qualified Data.Map as M\n\
             import Control.Monad"
        );
        // The label lists the modules; the count survives truncation and is
        // queryable (`-x import_count:3`).
        assert_eq!(
            item.extras.get("import_count").map(String::as_str),
            Some("3")
        );
    }

    /// Only adjacent imports merge: a declaration between two of them must not
    /// be swallowed by a merged span.
    #[test]
    fn imports_separated_by_a_declaration_stay_separate() {
        let src = "\
import Data.List

main :: IO ()
main = pure ()

import Data.Map
";
        assert_eq!(labels(src), vec!["Data.List", "main", "Data.Map"]);
    }

    /// `--no-noise` drops the import section (`SummaryOptions::include_noise`),
    /// as it is documented to. Before the section became a single item this
    /// flag did nothing at all for Haskell.
    #[test]
    fn no_noise_drops_the_import_section() {
        let src = "module M where\nimport Data.List\nimport Data.Map\n\nmain = pure ()\n";
        let source = Source::from_text(src);
        let opts = SummaryOptions {
            include_noise: false,
            ..Default::default()
        };
        let got: Vec<String> = collect(&source, &opts)
            .into_iter()
            .map(|i| i.label)
            .collect();
        assert_eq!(got, vec!["M", "main"]);
    }

    /// Every import line is in the section's span, so extraction is lossless.
    #[test]
    fn import_section_extracts_every_import() {
        let src = "\
module M where
import Data.List
import qualified Data.Map as M
import Control.Monad
main = pure ()
";
        let source = Source::from_text(src);
        let items = collect(&source, &SummaryOptions::default());
        let item = items
            .iter()
            .find(|i| i.kind == ItemKind::Import)
            .expect("import item");
        let text = source.slice(item.span);
        for module in ["Data.List", "Data.Map", "Control.Monad"] {
            assert!(text.contains(module), "{text:?} missing {module}");
        }
        assert!(!text.contains("main"), "{text:?} must not include code");
    }

    #[test]
    fn data_with_constructors() {
        let src = "\
data Shape
  = Circle Double
  | Rect Double Double
  deriving (Show)
";
        let got = items(src);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, "data");
        assert_eq!(got[0].1, "Shape");
        // The span covers the deriving line too.
        assert_eq!(got[0].3, 4);
    }

    #[test]
    fn gadt_constructors() {
        let src = "\
data Expr a where
  Lit :: Int -> Expr Int
  Add :: Expr Int -> Expr Int -> Expr Int
";
        let source = Source::from_text(src);
        let items = collect(&source, &SummaryOptions::default());
        assert_eq!(items.len(), 1);
        let ctors = items[0].extras.get("constructors").unwrap();
        assert!(ctors.contains("Lit"));
        assert!(ctors.contains("Add"));
        assert!(!ctors.contains("Expr"));
    }

    #[test]
    fn constructors_exclude_field_types_and_deriving_classes() {
        // Field types and deriving classes are also capitalised; the naive
        // "every uppercase token is a constructor" rule reports them all.
        let src = "\
data AgentConfig = AgentConfig
  { _ac_model       :: Maybe Text
  , _ac_workspace   :: Maybe FilePath
  } deriving stock (Eq, Show)
";
        let source = Source::from_text(src);
        let items = collect(&source, &SummaryOptions::default());
        let ctors = items[0].extras.get("constructors").unwrap();
        assert_eq!(ctors, "AgentConfig");
    }

    #[test]
    fn constructors_multi_alternative() {
        let src = "\
data Shape
  = Circle Double
  | Rect Double Double
  deriving (Show, Eq)
";
        let source = Source::from_text(src);
        let items = collect(&source, &SummaryOptions::default());
        let ctors = items[0].extras.get("constructors").unwrap();
        assert_eq!(ctors, "Circle, Rect");
    }

    #[test]
    fn constructors_infix_operator() {
        let src = "data List a = Nil | a :+ List a\n";
        let source = Source::from_text(src);
        let items = collect(&source, &SummaryOptions::default());
        let ctors = items[0].extras.get("constructors").unwrap();
        assert!(ctors.contains("Nil"), "{ctors}");
        assert!(ctors.contains(":+"), "{ctors}");
    }

    #[test]
    fn constructors_do_not_leak_into_next_declaration() {
        let src = "\
data A = MkA

data B = MkB
";
        let source = Source::from_text(src);
        let items = collect(&source, &SummaryOptions::default());
        assert_eq!(items[0].extras.get("constructors").unwrap(), "MkA");
        assert_eq!(items[1].extras.get("constructors").unwrap(), "MkB");
    }

    #[test]
    fn signature_folds_into_definition() {
        let src = "\
foo :: Int -> Int
foo x = x + 1
";
        let got = items(src);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, "function");
        assert_eq!(got[0].1, "foo");
        assert_eq!(got[0].2, 1);
        assert_eq!(got[0].3, 2);
    }

    #[test]
    fn signature_without_definition_still_reported() {
        let src = "foo :: Int -> Int\n";
        let got = items(src);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, "signature");
    }

    #[test]
    fn class_with_context() {
        let src = "class (Eq a) => Ord a where\n  cmp :: a -> a -> Ordering\n";
        assert_eq!(labels(src), vec!["Ord"]);
    }

    #[test]
    fn instance_captures_head_not_body() {
        let src = "instance Show Foo where\n  show _ = \"Foo\"\n";
        assert_eq!(labels(src), vec!["Show Foo"]);
    }

    #[test]
    fn multi_line_instance_head() {
        let src = "\
instance (Show a, Eq a)
  => Show (Wrap a) where
  show _ = \"w\"
";
        let l = labels(src);
        assert_eq!(l.len(), 1);
        assert!(l[0].contains("Wrap a"), "{:?}", l);
    }

    #[test]
    fn type_alias_and_family() {
        let src = "\
type Name = String
type family Rep a
type instance Rep Int = Int
";
        let got = items(src);
        assert_eq!(got[0].0, "type");
        assert_eq!(got[0].1, "Name");
        assert_eq!(got[1].0, "type-family");
        assert_eq!(got[1].1, "family Rep");
        assert_eq!(got[2].0, "type-instance");
    }

    #[test]
    fn pragmas_are_items() {
        let src =
            "{-# LANGUAGE OverloadedStrings, LambdaCase #-}\n\nmain :: IO ()\nmain = pure ()\n";
        let got = items(src);
        assert_eq!(got[0].0, "pragma");
        assert!(got[0].1.contains("OverloadedStrings"));
        assert_eq!(got[1].0, "function");
        assert_eq!(got[1].1, "main");
    }

    #[test]
    fn comments_do_not_produce_declarations() {
        let src = "\
-- data Fake = Fake
{- class Nope where -}
real :: Int
real = 1
";
        assert_eq!(labels(src), vec!["real"]);
    }

    #[test]
    fn where_clause_does_not_break_block() {
        let src = "\
f x = go x
  where
    go y = y + 1
";
        let got = items(src);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].1, "f");
    }

    #[test]
    fn operator_definition() {
        let src = "(<+>) :: Int -> Int -> Int\n(<+>) a b = a + b\n";
        let got = items(src);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].1, "(<+>)");
    }

    #[test]
    fn foreign_import() {
        let src = "foreign import ccall unsafe \"foo_bar\" c_foo :: Int -> IO Int\n";
        assert_eq!(labels(src), vec!["foreign c_foo"]);
    }

    #[test]
    fn fixity_declaration() {
        let src = "infixl 6 <+>\n";
        assert_eq!(labels(src), vec!["infixl 6 <+>"]);
    }

    #[test]
    fn byte_spans_match_declaration_text() {
        let src = "module M where\n\nfoo :: Int\nfoo = 42\n";
        let source = Source::from_text(src);
        let items = collect(&source, &SummaryOptions::default());
        let foo = &items[1];
        let text = source.slice(foo.span);
        // The span runs to end-of-file; `anchor` absorbs the final newline, so
        // compare on the trimmed text.
        let trimmed = text.trim_end();
        assert!(trimmed.starts_with("foo :: Int"), "{text:?}");
        assert!(trimmed.ends_with("foo = 42"), "{text:?}");
    }
}
