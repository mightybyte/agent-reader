//! Python source summarizer.
//!
//! ## What it reports
//!
//! Module-scope definitions, one item each: `def`, `async def`, `class`, the
//! `import` / `from … import …` runs, module-level `CONSTANT = …`, and the
//! `if __name__ == "__main__":` block. Every label is a bare identifier —
//! `_discover_venv`, not `def _discover_venv(root: Path) -> Path:` — because the
//! label is the key that `-x`, `-o labels` and every selector resolve through.
//!
//! A class's `def`s are reported as `method` items one level in, so the shape of
//! a class is visible without reading its body, and a method's own body stays
//! opaque — a 900-line god-class is one class item plus its method names, not
//! ninety items.
//!
//! **Decorators belong to the item they decorate.** `@dataclass` is part of the
//! class's span, `@property` part of the method's, and a run of decorators is
//! part of the single item that follows. This is the thing a naive scanner gets
//! wrong: a column-0 line scanner reports the class starting at `class`, and
//! `-x SessionConfig` then returns a region that cannot be pasted back into a
//! file and run.
//!
//! ## Why a scanner and not a parser
//!
//! The same reason as every other summarizer here: `ast.parse` refuses a file
//! mid-edit — exactly when a summary is most useful — and needs the whole
//! import environment to answer questions this tool does not ask. But "no
//! parser" is not "no structure": Python's top level *is* a flat sequence of
//! logical lines, and a logical line ends where bracket depth returns to zero on
//! a newline that is neither inside a string nor escaped by a trailing
//! backslash.
//!
//! ## The three places it can be wrong, and what stops each
//!
//! * **A string that spans lines.** Docstrings and SQL blobs are data, and
//!   `masked` keeps their newlines (so every offset still addresses the original
//!   file). Left alone, a SQL string whose text sits at column 0 looks like a
//!   dedent. So the masker records each literal's span, and both the statement
//!   scanner and the block scanner *jump over* multi-line ones: bytes inside a
//!   string are not a line boundary, however they are indented.
//! * **A statement that runs off the end of the file.** An unterminated bracket
//!   or a stray `\` would swallow every following declaration into one item. The
//!   statement scan is bounded by the region it was given, so the worst case is
//!   one long item, never a lost item.
//! * **A block that never ends.** [`block`] ends a body at the first line whose
//!   indentation is at or below the header's, and ignores blank lines — which
//!   includes lines the masker blanked (comments), because a column-0 comment
//!   inside a class body is legal and must not close it.

use crate::item::{Item, ItemKind};
use crate::scan::{collapse, truncate, Mask};
use crate::source::{Source, Span};
use crate::summarize::{Summarize, SummaryOptions};
use crate::Summary;

pub struct Python;

/// A tab advances to the next multiple of 8, per Python's indentation rules.
const TAB_WIDTH: usize = 8;

/// Longest parameter or base list folded into `extras`.
const MAX_SIGNATURE: usize = 100;

impl Summarize for Python {
    fn name(&self) -> &'static str {
        "python"
    }

    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary {
        let mask = Mask::python(source.text());
        let mb = mask.masked().as_bytes();
        // Multi-line literals are jumped over whole by the scanners below: a
        // line inside a string is not a dedent, and a single-line literal can
        // never contain the newline they are looking for.
        let multiline: Vec<Span> = mask
            .literals()
            .iter()
            .copied()
            .filter(|s| {
                mb.get(s.start..s.end)
                    .is_some_and(|bytes| bytes.contains(&b'\n'))
            })
            .collect();
        // The docstrings, which the mask blanked like every other literal. They
        // are read back from the original text, because a `doc` item's whole
        // content is the prose the mask removed.
        let docs = Docstrings::new(source, mask.literals());

        let scan = Scan {
            source,
            mb,
            multiline: &multiline,
            docs: &docs,
        };
        let mut decls = collect(&scan, 0, mb.len(), 0, None);
        decls.sort_by_key(|d| (d.span.start, d.span.end));
        let imports = decls.iter().filter(|d| d.kind == ItemKind::Import).count();
        let decls = merge_imports(decls);

        let mut import_groups = 0usize;
        let mut main_guard = false;
        let mut items: Vec<Item> = Vec::new();
        for decl in decls {
            if decl.kind == ItemKind::Main {
                main_guard = true;
            }
            if decl.kind == ItemKind::Import {
                import_groups += 1;
                // `--no-noise` drops the import block: same contract as the
                // Haskell and JavaScript summarizers.
                if !opts.include_noise {
                    continue;
                }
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
            .with_metadata("language", "python")
            .with_metadata("import_groups", import_groups.to_string())
            .with_metadata("imports", imports.to_string())
            .with_metadata("main_guard", if main_guard { "true" } else { "false" });
        if summary.items.is_empty() {
            summary = summary.with_metadata("empty", "true");
        }
        summary
    }
}

// ---- data ----

/// A definition before its span is finalised.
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

/// The docstrings among a file's multi-line literals.
///
/// Python's rule for a docstring is exact and narrow: it is a string literal
/// that **is** a statement — the first one in a module or a class body — rather
/// than part of an expression. So the test is not "does this look like prose"
/// but "does a statement begin here", which is a question the summarizer can
/// already answer because it scans logical lines.
///
/// The masker cannot answer it. Blanking runs over the file without knowing
/// whether it is inside a bracket, so a literal argument on its own line and a
/// dict value are indistinguishable from a docstring there. Here,
/// [`Stmt::content`] is the first non-space byte of a *logical line*, so a
/// literal beginning there is at statement position by construction.
struct Docstrings {
    spans: Vec<Span>,
    /// The prose of each span, in the same order: the docstring with its quotes
    /// stripped, collapsed to one line and truncated. Computed once because a
    /// `doc` item's label is exactly this, and a class body's docstring is
    /// reached through the same lookup as the module's.
    labels: Vec<String>,
}

impl Docstrings {
    fn new(source: &Source, multiline: &[Span]) -> Docstrings {
        Docstrings {
            spans: multiline.to_vec(),
            labels: multiline
                .iter()
                .map(|s| doc_label(source.slice(*s)))
                .collect(),
        }
    }

    /// The first literal starting at or after `at`, with its label.
    fn first_at_or_after(&self, at: usize) -> Option<(Span, &str)> {
        let i = self.spans.partition_point(|s| s.end <= at);
        let span = *self.spans.get(i)?;
        let label = self.labels.get(i)?.as_str();
        Some((span, label))
    }
}

/// The label for a docstring: its opening prose, quotes stripped, collapsed to
/// one line.
///
/// `"""Masking: nothing inside a comment becomes an item."""` becomes
/// `Masking: nothing inside a comment becomes an item.` A multi-paragraph
/// docstring takes its first non-empty line, which is the summary line by
/// universal convention — and the only alternative, the whole docstring, would
/// be hundreds of characters in every report and every `-o labels` record.
fn doc_label(raw: &str) -> String {
    // A prefixed literal — `r"""…"""`, `u'''…'''`, `rb"""…"""` — puts its prefix
    // before the quotes, and the prefix is part of the delimiter rather than the
    // prose. Stripping only the quotes left `r"""Raw docstring.` as the label.
    let body = raw.trim_start_matches(|c: char| c.is_ascii_alphabetic());
    let body = body.trim_matches(['\'', '"']);
    // The opening line first, since `"""Summary line.` is the common shape.
    let first = body.lines().map(str::trim).find(|l| !l.is_empty());
    match first {
        Some(line) => truncate(&collapse(line), 120),
        None => "<docstring>".to_owned(),
    }
}

/// One logical line: the unit Python's grammar is built from.
///
/// `start` is the first byte of the line's first physical line, indentation
/// included, because that is where an item's span must begin — see
/// [`crate::Item::anchor`], which stops its forward extension at a line start and
/// would otherwise leave the next item's indentation owned by nobody.
struct Stmt {
    start: usize,
    /// First non-space byte.
    content: usize,
    /// One past the last content byte of the last physical line.
    end: usize,
    /// Indentation *width* of the first line, tabs expanded.
    indent: usize,
}

/// An indented body: where it begins, where it ends, and where scanning resumes.
struct Block {
    start: usize,
    end: usize,
    /// First byte after the body; a statement at the header's indent can begin
    /// here.
    resume: usize,
}

// ---- scan context ----

/// The per-file state every scanning pass needs.
///
/// Grouped rather than passed as four arguments each: `collect`, `next_stmt` and
/// `block` all take the masked text, the multi-line literal spans and the
/// docstrings, and a function whose signature grows with each new scanning rule
/// is a function nobody can read the call site of.
struct Scan<'a> {
    source: &'a Source,
    /// The masked text. Comments and literals are spaces; newlines are kept, so
    /// every offset here is an offset in the original file.
    mb: &'a [u8],
    /// Spans of the literals that contain a newline, in file order. A line
    /// inside one of these is data, not a line boundary.
    multiline: &'a [Span],
    /// The docstrings, which are the only literals that are also structure.
    docs: &'a Docstrings,
}

impl<'a> Scan<'a> {
    /// The next logical line at or after `i`, plus the offset to resume from.
    fn next_stmt(&self, i: usize, end: usize) -> Option<(Stmt, usize)> {
        next_stmt(self.mb, self.multiline, i, end)
    }

    /// The indented body following a header line.
    fn block(&self, after: usize, end: usize, header_indent: usize) -> Option<Block> {
        block(self.mb, self.multiline, after, end, header_indent)
    }
}

// ---- statement scanning ----

/// Look for a docstring at the start of the body `[start, end)`, and report it
/// plus the offset to resume scanning from.
///
/// The probe reads the *original* text, because the mask erased exactly the bytes
/// being looked for. A literal is accepted only when it is the body's first
/// statement:
///
/// * nothing but whitespace, `#` comments and blank lines may precede it (a
///   shebang is a comment, so a script's first line is skipped for free);
/// * its first line must be at the body's own indentation, which it is by
///   construction here — the caller passes the body's start.
///
/// The check is deliberately asymmetric. Missing a docstring is the bug this
/// exists to fix; reporting a non-docstring costs one `doc` item a reader can see
/// and ignore. So the rule leans towards accepting, and follows Python's
/// practical shape rather than PEP 257's letter: a bare string statement at the
/// top is a docstring, and so is one that follows a `__future__` import.
fn probe_docstring(scan: &Scan<'_>, start: usize, end: usize, depth: u16) -> Option<(Decl, usize)> {
    // The literals are the only record of where a masked string began, so the
    // probe walks them rather than the masked bytes: from the body's start, the
    // first literal that has nothing but whitespace, comments and blank lines
    // before it is the docstring candidate.
    let first = scan.docs.first_at_or_after(start)?;
    let (span, label) = first;
    if span.end > end {
        return None;
    }
    // Everything between the body's start and the literal must be trivia: the
    // mask blanked comments, so checking the *masked* bytes there is exactly the
    // test "nothing but comments and blank lines preceded it". A `__future__`
    // import is the one exception and is skipped below.
    let before = &scan.mb[start.min(span.start)..span.start];
    if !before.iter().all(|b| b.is_ascii_whitespace()) {
        // A `__future__` import is the one statement Python allows ahead of a
        // module docstring.
        if !future_import_before(scan.mb, start, span.start) {
            return None;
        }
    }
    // The statement ends on the literal's closing line, and nothing but a
    // comment may follow it — a literal followed by code is an expression, not a
    // docstring.
    let stmt_end = line_content_end(scan.mb, span.end, end);
    if scan
        .mb
        .get(span.end..stmt_end)
        .is_some_and(|rest| rest.iter().any(|b| !b.is_ascii_whitespace()))
    {
        return None;
    }
    let line_start = line_start_of(scan.mb, span.start);
    let decl = Decl::new(ItemKind::Doc, label, Span::new(line_start, stmt_end), depth);
    Some((decl, line_after(scan.mb, stmt_end, end)))
}

/// Offset of the first byte of the line containing `p`.
fn line_start_of(mb: &[u8], p: usize) -> usize {
    let mut j = p;
    while j > 0 && mb[j - 1] != b'\n' {
        j -= 1;
    }
    j
}

/// Is every statement between `start` and `before` a `from __future__ import`?
fn future_import_before(mb: &[u8], start: usize, before: usize) -> bool {
    let mut p = start;
    let mut saw_any = false;
    while p < before {
        let mut c = p;
        while c < before && matches!(mb[c], b' ' | b'\t' | b'\r' | b'\n') {
            c += 1;
        }
        if c >= before {
            break;
        }
        if !mb[c..before].starts_with(b"from __future__ import") {
            return false;
        }
        saw_any = true;
        p = line_after(mb, c, before);
    }
    saw_any
}

/// Walk `[start, end)` as a sequence of logical lines and report the definitions
/// among them.
///
/// `depth` is the nesting level (0 at module scope, 1 for a class's members) and
/// `base` is the indentation that counts as "top level" for this region. `None`
/// means "take it from the first statement", which makes a pasted, uniformly
/// indented fragment summarizable instead of empty.
fn collect(
    scan: &Scan<'_>,
    start: usize,
    end: usize,
    depth: u16,
    base: Option<usize>,
) -> Vec<Decl> {
    // A local binding, so the classification arms below read exactly as they
    // did before the scan state was grouped.
    let mb = scan.mb;
    let mut decls: Vec<Decl> = Vec::new();

    // A docstring is the *first statement* of a module or a class body, by
    // Python's own rule — and the masker blanked it into whitespace, so
    // [`next_stmt`] would never see it as a statement. It is probed for here,
    // before the statement loop, and the loop then resumes past its last line:
    // that is also what makes "first" true, since no other position is ever
    // probed.
    let mut start = start;
    if let Some((decl, after)) = probe_docstring(scan, start, end, depth) {
        decls.push(decl);
        start = after;
    }

    let base = match base {
        Some(b) => b,
        None => match scan.next_stmt(start, end) {
            Some((stmt, _)) => stmt.indent,
            None => return decls,
        },
    };

    let mut i = start;
    // First line of the decorator run in progress, if any.
    let mut decorator: Option<usize> = None;

    while let Some((stmt, next)) = scan.next_stmt(i, end) {
        i = next;

        // Anything deeper belongs to the body of a compound statement — one we
        // descend into (a class) or one we deliberately do not (a function, an
        // `if`, a `for`). Class bodies are entered by jumping past them below,
        // so reaching here at a greater indent means "not our level".
        if stmt.indent > base {
            continue;
        }

        // A decorator run is part of the definition that follows it. Remember
        // the *first* one; the run's lines then belong to that definition's
        // span.
        if mb.get(stmt.content) == Some(&b'@') {
            decorator.get_or_insert(stmt.start);
            continue;
        }
        let span_start = decorator.take().unwrap_or(stmt.start);

        match word_at(mb, stmt.content) {
            b"def" => {
                let body = scan.block(next, end, stmt.indent);
                decls.push(def_decl(
                    mb,
                    &stmt,
                    span_start,
                    body.as_ref().map_or(stmt.end, |b| b.end),
                    depth,
                    false,
                ));
            }
            b"async" => {
                let q = skip_spaces(mb, stmt.content + 5, stmt.end);
                if word_at(mb, q) == b"def" {
                    let body = scan.block(next, end, stmt.indent);
                    decls.push(def_decl(
                        mb,
                        &stmt,
                        span_start,
                        body.as_ref().map_or(stmt.end, |b| b.end),
                        depth,
                        true,
                    ));
                }
            }
            b"class" => {
                let body = scan.block(next, end, stmt.indent);
                let span = Span::new(span_start, body.as_ref().map_or(stmt.end, |b| b.end));
                let (name, after) = take_ident(mb, stmt.content + 5, stmt.end);
                let mut decl = Decl::new(
                    ItemKind::Class,
                    if name.is_empty() {
                        "<class>".into()
                    } else {
                        name
                    },
                    span,
                    depth,
                );
                if let Some(bases) = bracketed(mb, after, stmt.end) {
                    decl = decl.extra("bases", bases);
                }
                decls.push(decl);
                if let Some(body) = body {
                    let inner = scan
                        .next_stmt(body.start, body.end)
                        .map(|(s, _)| s.indent)
                        .unwrap_or(stmt.indent + 1);
                    decls.extend(collect(
                        scan,
                        body.start,
                        body.resume,
                        depth + 1,
                        Some(inner),
                    ));
                    // Skip the body: its members are reported at a greater
                    // depth, and its local statements are not module structure.
                    i = body.resume;
                }
            }
            b"import" | b"from" => {
                let label = import_label(mb, &stmt);
                let mut decl = Decl::new(
                    ItemKind::Import,
                    label.clone(),
                    Span::new(span_start, stmt.end),
                    depth,
                );
                if !label.is_empty() {
                    decl = decl.extra("module", label);
                }
                decls.push(decl);
            }
            b"if" if is_main_guard(scan.source, mb, &stmt) => {
                let body = scan.block(next, end, stmt.indent);
                let span = Span::new(span_start, body.as_ref().map_or(stmt.end, |b| b.end));
                decls.push(Decl::new(ItemKind::Main, "__main__", span, depth));
                if let Some(body) = body {
                    i = body.resume;
                }
            }
            _ => {
                // Module-level `CONSTANT = …`, restricted to SHOUTING names on
                // purpose: `app = Flask(__name__)` is a value binding, and one
                // item per module-level assignment decomposes a script into its
                // statements — the mistake the fallback's `const` rule made on
                // TypeScript (roadmap §3, Phase 1).
                if let Some(name) = constant_name(mb, &stmt) {
                    decls.push(Decl::new(
                        ItemKind::Variable,
                        name,
                        Span::new(span_start, stmt.end),
                        depth,
                    ));
                }
            }
        }
    }
    decls
}

/// The next logical line at or after `i`, plus the offset to resume from.
///
/// Blank lines and lines the masker blanked (comments) are skipped: neither is a
/// statement. A statement ends at the first newline with every bracket closed —
/// except a newline inside a multi-line literal, which is data, and a newline
/// escaped by a trailing backslash, which is a continuation.
fn next_stmt(mb: &[u8], multiline: &[Span], mut i: usize, end: usize) -> Option<(Stmt, usize)> {
    loop {
        if i >= end {
            return None;
        }
        let start = i;

        // A line that begins inside a multi-line literal is literal text. Its
        // indentation says nothing about the block it appears to be in.
        if let Some(span) = literal_at(multiline, start) {
            i = line_after(mb, span.end.min(end), end);
            continue;
        }

        let mut c = start;
        while c < end && matches!(mb[c], b' ' | b'\t' | b'\r') {
            c += 1;
        }
        if c >= end {
            return None;
        }
        if mb[c] == b'\n' {
            i = c + 1;
            continue;
        }

        let indent = width(&mb[start..c]);
        let mut j = c;
        let mut depth: i32 = 0;
        while j < end {
            if let Some(span) = literal_at(multiline, j) {
                j = span.end.min(end);
                continue;
            }
            match mb[j] {
                b'(' | b'[' | b'{' => {
                    depth += 1;
                    j += 1;
                }
                b')' | b']' | b'}' => {
                    depth = (depth - 1).max(0);
                    j += 1;
                }
                // A backslash at the end of a line continues the statement. Any
                // trailing spaces after it are a syntax error, so this is exact.
                b'\\' if depth == 0 => {
                    let mut k = j + 1;
                    if k < end && mb[k] == b'\r' {
                        k += 1;
                    }
                    if k < end && mb[k] == b'\n' {
                        j = k + 1;
                    } else {
                        j += 1;
                    }
                }
                b'\n' if depth == 0 => {
                    let stop = if j > c && mb[j - 1] == b'\r' {
                        j - 1
                    } else {
                        j
                    };
                    return Some((
                        Stmt {
                            start,
                            content: c,
                            end: stop,
                            indent,
                        },
                        j + 1,
                    ));
                }
                _ => j += 1,
            }
        }
        return Some((
            Stmt {
                start,
                content: c,
                end,
                indent,
            },
            end,
        ));
    }
}

/// End offset of the line containing `p`, excluding its terminator and any `\r`.
fn line_content_end(mb: &[u8], p: usize, end: usize) -> usize {
    let mut e = p.min(end);
    while e < end && mb[e] != b'\n' {
        e += 1;
    }
    // Back off a CR so a CRLF file does not put the span end inside the
    // terminator.
    if e > 0 && mb.get(e - 1) == Some(&b'\r') {
        e -= 1;
    }
    e
}

/// The indented body that follows a header line, or `None` when the header's
/// body is on the same line (`def f(): return 1`).
///
/// `after` is the line start following the header. Blank lines are skipped (in
/// the masked text a comment *is* a blank line, which is right: a column-0
/// comment inside a class body must not end it), and a multi-line literal is
/// jumped over whole for the same reason a docstring's text must not be read as
/// a dedent.
fn block(
    mb: &[u8],
    multiline: &[Span],
    after: usize,
    end: usize,
    header_indent: usize,
) -> Option<Block> {
    let mut start: Option<usize> = None;
    let mut last_end = 0usize;
    let mut p = after;

    while p < end {
        if let Some(span) = literal_at(multiline, p) {
            // A literal is content, whether it is the first statement of the
            // body (a docstring) or a later one (`return """…"""`). Two things
            // follow, and both were defects before they were rules:
            //
            // * It *starts* the block when nothing has yet. Skipping it without
            //   this made a class whose body is just a docstring summarise to "no
            //   body", so the docstring was not reported and the class's span
            //   ended on its header line.
            // * It extends the block to its closing line. Otherwise the line
            //   holding the closing `"""` belonged to no item — a real gap, not a
            //   whitespace one, which is the direction that hides code.
            let line_start = line_start_of(mb, span.start);
            if width(&mb[line_start..span.start]) <= header_indent {
                break;
            }
            start.get_or_insert(line_start);
            last_end = last_end.max(line_content_end(mb, span.end, end));
            p = line_after(mb, span.end.min(end), end);
            continue;
        }
        let line_start = p;
        let mut c = p;
        while c < end && matches!(mb[c], b' ' | b'\t' | b'\r') {
            c += 1;
        }
        if c >= end {
            p = end;
            break;
        }
        if mb[c] == b'\n' {
            p = c + 1;
            continue;
        }
        if width(&mb[line_start..c]) <= header_indent {
            break;
        }
        start.get_or_insert(line_start);
        let mut e = c;
        while e < end && mb[e] != b'\n' {
            e += 1;
        }
        last_end = if e > c && mb[e - 1] == b'\r' {
            e - 1
        } else {
            e
        };
        p = if e < end { e + 1 } else { end };
    }

    start.map(|start| Block {
        start,
        end: last_end,
        resume: p,
    })
}

/// Offset of the first byte of the line after `p`.
fn line_after(mb: &[u8], mut p: usize, end: usize) -> usize {
    while p < end && mb[p] != b'\n' {
        p += 1;
    }
    if p < end {
        p + 1
    } else {
        end
    }
}

/// The multi-line literal containing `p`, if there is one.
fn literal_at(spans: &[Span], p: usize) -> Option<Span> {
    let i = spans.partition_point(|s| s.end <= p);
    spans.get(i).copied().filter(|s| s.start <= p)
}

/// Indentation width of a run of whitespace, tabs expanded.
fn width(ws: &[u8]) -> usize {
    let mut w = 0;
    for &b in ws {
        match b {
            b'\t' => w += TAB_WIDTH - (w % TAB_WIDTH),
            b' ' => w += 1,
            _ => {}
        }
    }
    w
}

// ---- classification ----

/// A `def`, at module scope or inside a class.
fn def_decl(
    mb: &[u8],
    stmt: &Stmt,
    span_start: usize,
    span_end: usize,
    depth: u16,
    is_async: bool,
) -> Decl {
    // `def_at` is the offset of the `def` keyword, which differs between
    // `def f` and `async def f`.
    let def_at = if is_async {
        skip_spaces(mb, stmt.content + 5, stmt.end)
    } else {
        stmt.content
    };
    let (name, after) = take_ident(mb, def_at + 3, stmt.end);
    let kind = if depth == 0 {
        ItemKind::Function
    } else {
        ItemKind::Method
    };
    let mut decl = Decl::new(
        kind,
        if name.is_empty() {
            "<def>".into()
        } else {
            name
        },
        Span::new(span_start, span_end),
        depth,
    );
    if is_async {
        decl = decl.extra("async", "true");
    }
    if let Some(params) = bracketed(mb, after, stmt.end) {
        decl = decl.extra("params", params);
    }
    decl
}

/// The collapsed contents of a bracket group that must start at `p`, if it does.
///
/// Used for a parameter list and a class's base list: both are the one thing a
/// reader wants from the line besides the name, and both are bounded by the
/// group's own brackets.
fn bracketed(mb: &[u8], p: usize, end: usize) -> Option<String> {
    let q = skip_spaces(mb, p, end);
    if mb.get(q) != Some(&b'(') {
        return None;
    }
    let mut depth = 0i32;
    let mut i = q;
    while i < end {
        match mb[i] {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    let inner = collapse(&String::from_utf8_lossy(&mb[q + 1..i]));
                    return if inner.is_empty() {
                        None
                    } else {
                        Some(truncate(&inner, MAX_SIGNATURE))
                    };
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Is this statement the `if __name__ == "__main__":` guard?
///
/// The condition is read from the *original* text, because the masker blanked
/// `"__main__"` along with every other literal — which is exactly what keeps a
/// docstring from being read as code.
fn is_main_guard(source: &Source, mb: &[u8], stmt: &Stmt) -> bool {
    let mut j = stmt.content + 2;
    let mut depth = 0i32;
    while j < stmt.end {
        match mb[j] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = (depth - 1).max(0),
            b':' if depth == 0 => break,
            _ => {}
        }
        j += 1;
    }
    if j >= stmt.end {
        return false;
    }
    let cond: String = original(source, stmt.content + 2, j)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    cond == r#"__name__=="__main__""# || cond == "__name__=='__main__'"
}

/// The masked text of a span, as owned text.
fn masked_text(mb: &[u8], start: usize, end: usize) -> String {
    let hi = end.min(mb.len());
    let lo = start.min(hi);
    String::from_utf8_lossy(&mb[lo..hi]).into_owned()
}

/// The original (unmasked) text of a byte range.
///
/// Byte offsets come from the mask, which is built over `Source::text`, so they
/// are text offsets. `str::get` rather than indexing because a file with invalid
/// UTF-8 can put one of them inside a character — and a summarizer must never
/// panic on a file it was only asked to look at.
fn original(source: &Source, start: usize, end: usize) -> &str {
    source.text().get(start..end).unwrap_or("")
}

/// The label for an `import` or `from … import …` statement: the module.
///
/// `from a.b import c as d` names one module (`a.b`); `import os, sys` names two
/// (`os, sys`). Both are what a reader would type after `-x`.
fn import_label(mb: &[u8], stmt: &Stmt) -> String {
    let text = collapse(&masked_text(mb, stmt.content, stmt.end));
    if let Some(rest) = text.strip_prefix("from ") {
        let module = rest.split(" import").next().unwrap_or(rest);
        return module.trim().to_owned();
    }
    let rest = text.strip_prefix("import ").unwrap_or(&text);
    let names: Vec<&str> = rest
        .split(',')
        .map(|part| part.split(" as ").next().unwrap_or("").trim())
        .filter(|p| !p.is_empty())
        .collect();
    truncate(&names.join(", "), 120)
}

/// The name of a module-level constant assignment, if this statement is one.
///
/// `CONSTANT = …`, `CONSTANT: Final = …` and `TYPE_CHECKING = False`. Restricted
/// to names that are entirely upper case (digits and underscores allowed) since
/// that is the only convention Python has for "this is a constant", and being
/// generous here decomposes a script into its assignments.
fn constant_name(mb: &[u8], stmt: &Stmt) -> Option<String> {
    let (name, after) = take_ident(mb, stmt.content, stmt.end);
    if name.is_empty() || !is_constant(&name) {
        return None;
    }
    let q = skip_spaces(mb, after, stmt.end);
    match mb.get(q) {
        Some(b'=') | Some(b':') => Some(name),
        _ => None,
    }
}

fn is_constant(name: &str) -> bool {
    let mut has_upper = false;
    for c in name.chars() {
        match c {
            'A'..='Z' => has_upper = true,
            '0'..='9' | '_' => {}
            _ => return false,
        }
    }
    has_upper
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

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b >= 0x80
}

fn skip_spaces(mb: &[u8], mut p: usize, end: usize) -> usize {
    while p < end && matches!(mb[p], b' ' | b'\t') {
        p += 1;
    }
    p
}

fn take_ident(mb: &[u8], p: usize, end: usize) -> (String, usize) {
    let p = skip_spaces(mb, p, end);
    let mut j = p;
    while j < end && is_ident_byte(mb[j]) {
        j += 1;
    }
    (String::from_utf8_lossy(&mb[p..j]).into_owned(), j)
}

// ---- import grouping ----

/// Collapse adjacent imports into one item each, as the Haskell and JavaScript
/// summarizers do.
///
/// Imports are setup, not structure: one item per `import` line spends a
/// reader's attention — and, under `--max-items`, the item budget — on the least
/// interesting part of the file. The merged span covers every line, so
/// `-x kind:import` still returns the whole block byte for byte. Only *adjacent*
/// imports at the same depth merge, so a definition between two import blocks
/// keeps them apart.
fn merge_imports(decls: Vec<Decl>) -> Vec<Decl> {
    let mut out: Vec<Decl> = Vec::with_capacity(decls.len());
    let mut section: Option<Decl> = None;
    let mut modules: Vec<String> = Vec::new();

    fn flush(section: &mut Option<Decl>, modules: &mut Vec<String>, out: &mut Vec<Decl>) {
        let Some(mut decl) = section.take() else {
            return;
        };
        let modules: Vec<String> = std::mem::take(modules);
        decl.label = if modules.is_empty() {
            "<import>".to_owned()
        } else {
            truncate(&modules.join(", "), 120)
        };
        decl.extras
            .push(("import_count", modules.len().to_string()));
        out.push(decl);
    }

    for decl in decls {
        let continues =
            decl.kind == ItemKind::Import && section.as_ref().map(|s| s.depth) == Some(decl.depth);
        if !continues {
            flush(&mut section, &mut modules, &mut out);
        }
        if decl.kind != ItemKind::Import {
            out.push(decl);
            continue;
        }
        modules.push(
            decl.extras
                .iter()
                .find(|(k, _)| *k == "module")
                .map(|(_, v)| v.clone())
                .unwrap_or_default(),
        );
        section = Some(match section.take() {
            Some(mut prev) => {
                prev.span = prev.span.merge(decl.span);
                prev
            }
            None => decl,
        });
    }
    flush(&mut section, &mut modules, &mut out);
    out
}
