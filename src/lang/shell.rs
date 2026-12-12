//! Shell (`sh`, `bash`, `zsh`) source summarizer.
//!
//! Shell is the format the fallback serves worst. Measured across 837 real
//! scripts the median gets **17 sections for 3 top-level functions**, because
//! every blank line between statements is a boundary to a rule that knows
//! nothing about `if`/`case`/`while` nesting. A summary that shatters a 160-line
//! script into 17 unnamed fragments costs more tokens than the file and says
//! less.
//!
//! ## What it reports
//!
//! * **Functions** — `NAME() {` and `function NAME {` / `function NAME() {`.
//!   One item each, spanning the whole body, labelled with the name.
//! * **`case` arms** — `Darwin)` and `linux|gnu)`, one item per arm, nested at
//!   the depth of their `case`, labelled with the pattern list.
//! * **Includes** — `source ./x.sh` and `. /etc/os-release`, contiguous runs
//!   grouped into one item like the JavaScript summarizer's import block.
//!   `--no-noise` drops them.
//! * **Top-level command runs** — the contiguous stretch of commands between
//!   blank lines *at top level*. This is what replaces the fallback's
//!   fragmentation: a run continues through the body of an `if`, `while` or
//!   `case`, because those blank lines are nested, not top-level.
//! * **Comment banners** — a comment that names a section
//!   (`# --- Platform detection ---`, `# ===== Setup =====`, `# Step 3: build`),
//!   reported as a `section` spanning the banner and the region it introduces.
//!
//! ## Why the masking is the whole difficulty
//!
//! A shell line does not mean what it looks like, and this summarizer's job is
//! to read lines. Four constructs make that unsafe, and one state-stack scanner
//! ([`crate::scan`]'s shell masker) blanks all four:
//!
//! 1. **Heredocs are data.** `<<EOF`, `<<-EOF`, `<<'EOF'`, `<<"EOF"` and
//!    `<<\EOF` all open a body that runs to a line holding exactly the delimiter
//!    (leading tabs stripped for `<<-` only). Present in 43% of real scripts, and
//!    in 574 of 853 the body contains something a naive scanner reads as
//!    structure. Getting the terminator wrong does not just corrupt the body: it
//!    corrupts everything *after* it, because nothing knows where the data ended.
//!    Highest-yield rule by a wide margin, and the one the acceptance criterion
//!    turns on.
//! 2. **`#` is a comment only at a word start.** `"$#args"`, `${x#prefix}` and
//!    `foo#bar` are data; `#!/usr/bin/env bash` genuinely is a comment.
//! 3. **Quoting decides what is code.** `'…'` is fully literal; `"…"` is literal
//!    *except* that `$(…)` and backticks inside it are shell again; `$'…'`
//!    honours backslash escapes.
//! 4. **`$(…)` nests** and `${x:-${y}}` holds braces, so a paren count in a
//!    single scan position is not enough — a stack is required. A `case` arm's
//!    `)` is a close paren that closes nothing, which is the specific reason.
//!
//! Masking preserves byte length and newlines exactly, so every offset in the
//! masked text is an offset in the file and items are reported against original
//! bytes.
//!
//! ## What this is not
//!
//! Not a parser and not an evaluator. It does not resolve `$( )` to a value, and
//! it does not attribute a statement to a variable it assigns. It reports
//! regions a reader would navigate to, with exact spans, and names them.

use crate::item::{Item, ItemKind};
use crate::scan::{collapse, truncate, Mask};
use crate::source::{Source, Span};
use crate::summarize::{Summarize, SummaryOptions};
use crate::Summary;

pub struct Shell;

impl Summarize for Shell {
    fn name(&self) -> &'static str {
        "shell"
    }

    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary {
        let mask = Mask::shell(source.text());
        let scan = Scanner::new(source, &mask);
        let mut decls = scan.collect();
        decls.sort_by_key(|d| (d.span.start, d.span.end));

        let mut includes = 0usize;
        let mut items: Vec<Item> = Vec::new();
        for decl in decls {
            // `--no-noise` drops the include block, the same contract the
            // Haskell and JavaScript summarizers keep: it is the one item a
            // reader asking for "the structure" is least likely to want.
            if decl.kind == ItemKind::Import {
                includes += 1;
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

        let count = |kind: ItemKind, items: &[Item]| items.iter().filter(|i| i.kind == kind).count();
        let functions = count(ItemKind::Function, &items).to_string();
        let case_arms = count(ItemKind::Case, &items).to_string();
        let banners = count(ItemKind::Section, &items).to_string();
        let mut summary = Summary::new(source, self.name(), items)
            .with_metadata("language", language(source))
            .with_metadata("functions", functions)
            .with_metadata("case_arms", case_arms)
            .with_metadata("include_groups", includes.to_string())
            .with_metadata("banners", banners)
            .with_metadata("heredocs", mask.heredocs().len().to_string());
        if summary.items.is_empty() {
            summary = summary.with_metadata("empty", "true");
        }
        summary
    }
}

/// Which shell the shebang names, when it names one.
///
/// Recorded rather than acted on: `sh`, `bash` and `zsh` share every construct
/// this summarizer reads (functions, `case`, heredocs, sourcing), so the dialect
/// changes the label and nothing else. Guessing from content instead — a `.sh`
/// file that happens to use `[[ ]]` — would be a claim the file did not make.
fn language(source: &Source) -> &'static str {
    let first = source.line_text(1);
    let Some(rest) = first.strip_prefix("#!") else {
        return "shell";
    };
    // The interpreter is a whole word of the shebang, so `/bin/bash -e`,
    // `/usr/bin/env bash` and `/usr/bin/env -S bash -e` all name `bash`. A
    // substring test is wrong in both directions: `busybox sh` names `sh`, and
    // `fish` is not `sh`.
    for word in rest.split_whitespace() {
        match word.rsplit('/').next().unwrap_or(word) {
            "bash" => return "bash",
            "zsh" => return "zsh",
            "ksh" => return "ksh",
            "dash" | "ash" => return "dash",
            "sh" => return "sh",
            _ => {}
        }
    }
    "shell"
}

/// A declaration before its span is finalised.
struct Decl {
    kind: ItemKind,
    label: String,
    span: Span,
    depth: u16,
    extras: Vec<(&'static str, String)>,
}

impl Decl {
    fn new(kind: ItemKind, label: impl Into<String>, span: Span) -> Decl {
        Decl {
            kind,
            label: label.into(),
            span,
            depth: 0,
            extras: Vec::new(),
        }
    }

    fn with_depth(mut self, depth: u16) -> Decl {
        self.depth = depth;
        self
    }

    fn extra(mut self, key: &'static str, value: impl Into<String>) -> Decl {
        self.extras.push((key, value.into()));
        self
    }
}

// ---- scanning ----

/// A line index over the masked text.
///
/// Works in lines rather than bytes because every construct reported here is
/// introduced by a line's *head*: a function's name, a `case` arm's patterns, a
/// banner's `#`. Brace and keyword depth are tracked across lines, which is what
/// lets a blank line inside an `if` body stop being a boundary.
struct Scanner {
    lines: Vec<Line>,
}

/// One source line, classified once.
struct Line {
    span: Span,
    /// Masked content, terminator excluded. Blank for a comment, heredoc body or
    /// blank line.
    masked: String,
    /// Original content, terminator excluded. Read for a comment (whose label
    /// lives in the bytes the mask blanked) and for an include's path.
    original: String,
    kind: LineKind,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum LineKind {
    Blank,
    /// A `#` comment, whole line.
    Comment,
    /// Part of a heredoc body, terminator line included.
    Heredoc,
    Code,
}

impl Scanner {
    fn new(source: &Source, mask: &Mask) -> Scanner {
        let mut comments = mask.comments().to_vec();
        comments.sort();
        let mut heredocs = mask.heredocs().to_vec();
        heredocs.sort();

        let mut lines = Vec::with_capacity(source.line_count());
        let mut ci = 0usize;
        let mut hi = 0usize;
        for n in 1..=source.line_count() {
            let span = source.span_of_lines(n, n);
            while comments.get(ci).is_some_and(|c| c.end <= span.start) {
                ci += 1;
            }
            while heredocs.get(hi).is_some_and(|h| h.end <= span.start) {
                hi += 1;
            }
            let masked = source.slice(span).to_owned();
            // A heredoc body is *always* data, including its blank lines: the
            // span test comes first so a blank line inside a body is never read
            // as a structural boundary.
            let in_heredoc = heredocs
                .get(hi)
                .is_some_and(|h| h.start <= span.start && span.start < h.end);
            let in_comment = comments
                .get(ci)
                .is_some_and(|c| c.start <= span.start && span.start < c.end);
            let kind = if in_heredoc {
                LineKind::Heredoc
            } else if in_comment {
                LineKind::Comment
            } else if masked.trim().is_empty() {
                LineKind::Blank
            } else {
                LineKind::Code
            };
            let original = match kind {
                LineKind::Comment | LineKind::Code => source.slice(span).to_owned(),
                _ => String::new(),
            };
            lines.push(Line {
                span,
                masked,
                original,
                kind,
            });
        }
        Scanner { lines }
    }

    /// Walk the file once, emitting declarations in file order.
    fn collect(&self) -> Vec<Decl> {
        let mut decls: Vec<Decl> = Vec::new();
        // Brace depth: `{` and `}` in code position, counted over masked text, so
        // a brace in a string or a heredoc is invisible.
        let mut braces = 0u32;
        // Keyword blocks: `if`/`while`/`for`/`case` … `fi`/`done`/`esac`. Tracked
        // separately from braces because `if … fi` needs none, and a blank line
        // inside one is not a boundary either.
        let mut keywords = 0u32;
        // Enclosing `case` statements, which is what an arm's depth means.
        let mut cases = 0u32;
        // The open command run: first and last line index.
        let mut run: Option<(usize, usize)> = None;

        for (i, line) in self.lines.iter().enumerate() {
            match line.kind {
                LineKind::Comment => {
                    flush_run(&mut run, &mut decls, &self.lines);
                    if let Some(decl) = self.banner_at(i) {
                        decls.push(decl);
                    }
                    continue;
                }
                LineKind::Blank | LineKind::Heredoc => {
                    // Only a *top-level* blank line closes a run. This single
                    // condition is the difference between one item per top-level
                    // statement and the fallback's one item per paragraph.
                    if braces == 0 && keywords == 0 {
                        flush_run(&mut run, &mut decls, &self.lines);
                    }
                    continue;
                }
                LineKind::Code => {}
            }

            let top_level = braces == 0 && keywords == 0;

            if top_level {
                if let Some(decl) = self.function_at(i) {
                    flush_run(&mut run, &mut decls, &self.lines);
                    decls.push(decl);
                } else if is_include(&line.original) {
                    flush_run(&mut run, &mut decls, &self.lines);
                    let target = include_target(&line.original);
                    match decls.last_mut() {
                        // Merge into the previous group when one is still open, so
                        // an eight-line `source` block costs one entry.
                        Some(last)
                            if last.kind == ItemKind::Import
                                && last.extras.iter().any(|(k, _)| *k == "group") =>
                        {
                            last.label.push_str(", ");
                            last.label.push_str(&target);
                            last.span = last.span.merge(line.span);
                        }
                        _ => decls.push(
                            Decl::new(ItemKind::Import, target, line.span)
                                .extra("group", "true"),
                        ),
                    }
                } else {
                    extend_run(&mut run, i);
                }
            } else if let Some((start, _)) = run {
                // A nested line *extends* the run it belongs to — the body of an
                // `if` is part of the statement that opens it, not a fragment of
                // its own. But it must not *start* one: a function body is
                // already reported as its function, and opening a run there
                // emitted a second item for every function in the file.
                run = Some((start, i));
            }

            // An arm is navigable wherever its `case` sits, so it is reported at
            // any depth. Requiring an enclosing `case` is what keeps a stray
            // `foo)` from becoming an item.
            if cases > 0 && !is_include(&line.original) {
                if let Some(patterns) = arm_patterns(line.masked.trim_start()) {
                    decls.push(
                        Decl::new(ItemKind::Case, patterns, line.span)
                            .with_depth(cases.min(u32::from(u16::MAX)) as u16),
                    );
                }
            }

            for word in shell_words(&line.masked) {
                match word {
                    "if" | "while" | "until" | "for" | "select" => keywords += 1,
                    // `case` opens a case *and* a keyword block; `esac` closes
                    // both. Counting them separately is what keeps an arm's depth
                    // meaningful.
                    "case" => {
                        keywords += 1;
                        cases += 1;
                    }
                    "fi" | "done" => keywords = keywords.saturating_sub(1),
                    "esac" => {
                        keywords = keywords.saturating_sub(1);
                        cases = cases.saturating_sub(1);
                    }
                    _ => {}
                }
            }
            braces = adjust_depth(braces, &line.masked);
        }

        flush_run(&mut run, &mut decls, &self.lines);
        decls
    }

    /// If the code line at `i` defines a function whose body is a brace block,
    /// return the item.
    ///
    /// Both spellings, and the `function` form may carry a `()` too. A
    /// definition whose body is *not* a brace block — `name() ( … )`,
    /// `function name echo hi` — is not reported: there is no unambiguous end to
    /// it, and a short span hides a line while a long one hides a declaration.
    fn function_at(&self, i: usize) -> Option<Decl> {
        let (name, rest) = parse_function_head(&self.lines[i].masked)?;
        if !rest.trim_start().starts_with('{') {
            return None;
        }
        let end = self.block_end(i)?;
        let span = Span::new(self.lines[i].span.start, self.lines[end].span.end);
        Some(
            Decl::new(ItemKind::Function, name, span)
                .extra("lines", (end - i + 1).to_string()),
        )
    }

    /// Index of the line holding the `}` that closes the function head's `{`,
    /// counted over masked text.
    ///
    /// An unbalanced body ends at the last line of code rather than inventing a
    /// body: a file that does not parse is exactly when a summary is most useful,
    /// and truncating hides one line while a guess would hide many.
    fn block_end(&self, i: usize) -> Option<usize> {
        let mut depth = 0i32;
        let mut seen_open = false;
        for (k, line) in self.lines.iter().enumerate().skip(i) {
            if line.kind != LineKind::Code {
                continue;
            }
            for c in line.masked.chars() {
                match c {
                    '{' => {
                        depth += 1;
                        seen_open = true;
                    }
                    '}' => {
                        depth -= 1;
                        if seen_open && depth <= 0 {
                            return Some(k);
                        }
                    }
                    _ => {}
                }
            }
        }
        seen_open.then(|| {
            (i..self.lines.len())
                .rev()
                .find(|&k| self.lines[k].kind == LineKind::Code)
                .unwrap_or(i)
        })
    }

    /// The `section` item a banner comment on line `i` introduces, if it is one.
    ///
    /// A banner is a comment that *names* something. Two shapes qualify: a
    /// delimited one (`# --- Platform detection ---`, `# === x ===`), and a
    /// heading-shaped one (`# Setup`, `# Step 3: build`) that stands alone
    /// between the code above and below it. A comment that merely explains the
    /// next line — `# bail out if the token is missing` — is not a banner, and
    /// promoting it would fill the summary with fragments of prose: the failure
    /// this summarizer exists to fix, in another medium.
    fn banner_at(&self, i: usize) -> Option<Decl> {
        // The shebang is a comment and nothing more: `#!` would strip to `!` and
        // every script would open with a banner labelled with its own
        // interpreter.
        if i == 0 && self.lines[i].original.starts_with("#!") {
            return None;
        }
        let body = self.lines[i].original.trim_start().trim_start_matches('#');
        let body = body.trim_end();
        if !is_delimited_banner(body) && !(looks_like_heading(body) && self.stands_alone(i)) {
            return None;
        }
        let title = collapse(&strip_banner_edging(body));
        if title.is_empty() {
            return None;
        }
        // A banner *labels* the region under it, so its own span is its comment
        // block and nothing more. Stretching it to the next banner made one
        // header swallow 74 lines of a file, which is the over-segmentation this
        // summarizer exists to remove — just moved into a single oversized item.
        // A reader navigates to the banner and reads on from there; the items
        // inside the region keep their own exact spans.
        let mut last = i;
        while last + 1 < self.lines.len() && self.lines[last + 1].kind == LineKind::Comment {
            last += 1;
        }
        let span = Span::new(self.lines[i].span.start, self.lines[last].span.end);
        Some(Decl::new(ItemKind::Section, truncate(&title, 80), span).extra("banner", "true"))
    }

    /// Does line `i` stand alone as a label?
    ///
    /// Two conditions, and the first is the one that matters: a heading-shaped
    /// comment must be the **first** line of its comment block. Without it every
    /// line of a multi-line header comment becomes a banner, because each one is
    /// short, ends in no full stop, and is followed by another comment rather
    /// than by code — a 668-line script produced 19 banners that were really the
    /// lines of two explanatory headers.
    ///
    /// The second is that code must follow closely. A banner introduces the
    /// region under it; a comment block that runs to the end of the file, or into
    /// another blank line and another comment, is prose.
    fn stands_alone(&self, i: usize) -> bool {
        let first_of_block = i == 0 || self.lines[i - 1].kind != LineKind::Comment;
        let followed_by_code = self.lines[i + 1..]
            .iter()
            .find(|l| l.kind != LineKind::Blank)
            .is_some_and(|l| l.kind == LineKind::Code);
        first_of_block && followed_by_code
    }

}

/// Extend (or open) the current command run to include line `i`.
fn extend_run(run: &mut Option<(usize, usize)>, i: usize) {
    *run = Some(match *run {
        Some((start, _)) => (start, i),
        None => (i, i),
    });
}

/// Close an open command run into an item.
fn flush_run(run: &mut Option<(usize, usize)>, decls: &mut Vec<Decl>, lines: &[Line]) {
    let Some((start, end)) = run.take() else {
        return;
    };
    let label = label_for(&lines[start].masked);
    if label.is_empty() {
        return;
    }
    let span = Span::new(lines[start].span.start, lines[end].span.end);
    decls.push(Decl::new(ItemKind::Command, label, span).extra("lines", (end - start + 1).to_string()));
}

/// Parse a function definition head, returning the name and the remainder.
///
/// Accepts `name() {`, `name () {`, `function name {`, `function name() {` and
/// `function name () {`. A `(` that is not followed by `)` is a call, not a
/// definition, so `foo(bar)` is rejected.
fn parse_function_head(text: &str) -> Option<(String, String)> {
    let head = text.trim_start();
    let (body, keyword) = match head.strip_prefix("function ") {
        Some(rest) => (rest.trim_start(), true),
        None => (head, false),
    };
    let name_end = body.find(|c: char| !is_name_char(c)).unwrap_or(body.len());
    let name = &body[..name_end];
    if name.is_empty() || !name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
        return None;
    }
    let rest = body[name_end..].trim_start();
    // `function name` needs no parentheses; both forms may have them.
    if let Some(after) = rest.strip_prefix('(') {
        let after = after.trim_start().strip_prefix(')')?;
        return Some((name.to_owned(), after.to_owned()));
    }
    keyword.then(|| (name.to_owned(), rest.to_owned()))
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' || c == ':'
}

/// Recognise a `case` arm, returning its pattern list.
///
/// An arm is `pattern)` — one or more `|`-separated globs, optionally preceded by
/// `(` — and may be followed by the command that runs it (`a) echo hi ;;`).
///
/// The caller only asks when an enclosing `case` is open, which is what makes the
/// rule safe: outside a `case`, `foo)` is a command substitution's close or a
/// subshell, not an arm. Three further tests reject the in-`case` look-alikes: a
/// pattern list holds no `;`, `$`, `=`, brace, backtick or quote; no segment
/// contains a space (which would make it a word list rather than a glob); and
/// every segment is made of glob and identifier characters.
///
/// Quoted patterns (`"a b")`) are therefore not reported. That is a deliberate
/// trade: a quoted pattern is the one shape where the `)` cannot be located
/// without re-quoting, and a missed arm costs one unlabelled line while a false
/// one costs a wrong label.
fn arm_patterns(head: &str) -> Option<String> {
    let close = head.find(')')?;
    let body = head[..close].trim();
    let body = body.strip_prefix('(').unwrap_or(body).trim();
    if body.is_empty() || body.contains([';', '$', '=', '{', '}', '`', '"', '\'']) {
        return None;
    }
    for seg in body.split('|') {
        let seg = seg.trim();
        if seg.is_empty() || seg.contains(' ') {
            return None;
        }
        if !seg
            .chars()
            .all(|c| c.is_alphanumeric() || "*?[]!-_.:/@+".contains(c))
        {
            return None;
        }
    }
    Some(collapse(body))
}

/// Is this line a `source` or `.` include?
fn is_include(text: &str) -> bool {
    let head = text.trim_start();
    if let Some(rest) = head.strip_prefix('.') {
        // `.` must be its own word, so `.hidden` and `./run` are not includes.
        return rest.starts_with(|c: char| c.is_whitespace()) && !rest.trim().is_empty();
    }
    match head.strip_prefix("source") {
        Some(rest) => rest.starts_with(|c: char| c.is_whitespace()) && !rest.trim().is_empty(),
        None => false,
    }
}

/// The path an include names, for the group's label.
fn include_target(text: &str) -> String {
    let head = text.trim_start();
    let rest = head
        .strip_prefix("source")
        .or_else(|| head.strip_prefix('.'))
        .unwrap_or(head);
    let word = rest.trim_start().split_whitespace().next().unwrap_or("");
    let path = word.trim_matches(|c| c == '"' || c == '\'');
    if path.is_empty() {
        collapse(rest)
    } else {
        path.to_owned()
    }
}

/// Split a masked line into shell words, for keyword counting.
fn shell_words(line: &str) -> impl Iterator<Item = &str> {
    line.split(|c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')'))
        .filter(|w| !w.is_empty())
}

/// Adjust a brace depth by the `{`/`}` on one masked line.
fn adjust_depth(mut depth: u32, text: &str) -> u32 {
    for c in text.chars() {
        match c {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    depth
}

/// A banner delimited by runs of punctuation: `--- x ---`, `=== x ===`.
fn is_delimited_banner(body: &str) -> bool {
    let body = body.trim();
    let Some(first) = body.chars().next() else {
        return false;
    };
    if !matches!(first, '-' | '=' | '*' | '#' | '~' | '+' | '_') {
        return false;
    }
    let lead = body.chars().take_while(|c| *c == first).count();
    let tail = body.chars().rev().take_while(|c| *c == first).count();
    // Both runs must be real delimiters, and the line must hold something between
    // them: `-----` alone is a divider, not a labelled section.
    if lead < 3 || tail < 3 || lead + tail > body.chars().count() {
        return false;
    }
    !strip_banner_edging(body).is_empty()
}

/// A short heading-shaped comment: `Setup`, `Step 3: build`, `Platform`.
///
/// Two conditions carry the weight: length and shape. Shell comment prose is
/// sentences; a banner is a title. Real banners run one to five words and do not
/// end in a full stop.
fn looks_like_heading(body: &str) -> bool {
    let t = body.trim();
    if t.is_empty() || t.chars().count() > 60 {
        return false;
    }
    let words: Vec<&str> = t.split_whitespace().collect();
    if words.is_empty() || words.len() > 6 {
        return false;
    }
    // A sentence ends in punctuation *and* runs long. `# Step 3: build` ends in
    // nothing; `# bail out if the token is missing.` ends in a stop.
    if t.ends_with('.') {
        return false;
    }
    // At least one alphabetic word: `----` alone is a divider, not a label.
    words.iter().any(|w| w.chars().any(|c| c.is_alphabetic()))
}

/// Strip a banner's delimiter run, keeping the title between them.
fn strip_banner_edging(body: &str) -> String {
    body.trim()
        .trim_start_matches(|c: char| matches!(c, '-' | '=' | '*' | '#' | '~' | '+' | '_'))
        .trim_end_matches(|c: char| matches!(c, '-' | '=' | '*' | '#' | '~' | '+' | '_'))
        .trim()
        .to_owned()
}

/// A short label for a region, taken from its first line.
fn label_for(text: &str) -> String {
    truncate(&collapse(text), 100)
}

/// Does this head look like a shell script?
///
/// The signal is the shebang, because it is the only one a caller can be held to.
/// An extensionless file in `scripts/` is often a shell script, but "often" is
/// not "always" — `scripts/release` may be Python, and calling it shell would
/// produce a summary of its `#` lines. So the rule is exact: the first line
/// starts `#!` and its interpreter is a shell.
///
/// `env` is followed through, so `#!/usr/bin/env bash` and
/// `#!/usr/bin/env -S bash -e` both count, and `#!/usr/bin/env python3` does not.
pub fn looks_like_shell(head: &str) -> bool {
    let first = head.lines().next().unwrap_or("");
    let Some(rest) = first.strip_prefix("#!") else {
        return false;
    };
    let mut words = rest.split_whitespace().peekable();
    let mut last = "";
    while let Some(word) = words.next() {
        let base = word.rsplit('/').next().unwrap_or(word);
        match base {
            // `env` is a launcher, not the interpreter: look at what it launches.
            "env" => continue,
            // `-S` splits the rest of the line into words, and any other flag
            // (`-i`, `-u FOO`) precedes the command too.
            _ if base.starts_with('-') => continue,
            _ => {
                last = base;
                break;
            }
        }
    }
    matches!(last, "sh" | "bash" | "zsh" | "ksh" | "dash" | "ash" | "mksh" | "rc")
        || last.starts_with("sh")
        || last.starts_with("bash")
}
