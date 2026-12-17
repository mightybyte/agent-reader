//! Format detection and dispatch.

use std::path::Path;

use crate::item::ItemKind;
use crate::lang::{
    c, cpp, csharp, ci, css, dart, diff, gha, go, haskell, html, java, javascript, json, kotlin, lua, markdown, nix, php, python, r, ruby, rust, shell, sql, swift, text, yaml,
};
use crate::source::Source;
use crate::Summary;

/// Options that steer every summarizer.
#[derive(Clone, Debug)]
pub struct SummaryOptions {
    /// Drop items whose kind is not wanted. Empty means "everything".
    pub kinds: Vec<ItemKind>,
    /// Keep at most this many items. `None` means unlimited.
    pub max_items: Option<usize>,
    /// Include low-signal items (imports in Haskell, info lines in logs).
    pub include_noise: bool,
    /// Hard cap on context lines attached to a summary item.
    pub context_lines: usize,
    /// Minimum severity for items that carry one. `None` keeps everything.
    pub min_severity: Option<crate::item::Severity>,
    /// Report only failures and the structure leading to them. For a CI log
    /// this drops passing steps, job headers and runner boilerplate, leaving
    /// the job → step → diagnostic path.
    pub failures_only: bool,
}

impl Default for SummaryOptions {
    fn default() -> SummaryOptions {
        SummaryOptions {
            kinds: Vec::new(),
            max_items: None,
            include_noise: true,
            context_lines: 2,
            min_severity: None,
            failures_only: false,
        }
    }
}

impl SummaryOptions {
    pub fn wants_kind(&self, kind: ItemKind) -> bool {
        if self.kinds.is_empty() {
            return true;
        }
        if self.kinds.contains(&kind) {
            return true;
        }
        // Asking for `function` implies its signature is relevant.
        kind == ItemKind::Signature && self.kinds.contains(&ItemKind::Function)
    }

    /// True when an item passes the severity filter. Items with no severity
    /// (structure, headings, declarations) always pass: they are not
    /// diagnostics competing for attention.
    pub fn wants_severity(&self, item: &crate::Item) -> bool {
        match (self.min_severity, item.severity) {
            (Some(min), Some(sev)) => sev >= min,
            _ => true,
        }
    }

    /// Apply the item filters: severity and `--failures-only`.
    ///
    /// Kept separate from [`SummaryOptions::apply_limit`] because selection by
    /// selector must see every *filtered* item but must not be truncated by
    /// `--max-items`. Selecting an item the cap hid is a bug: `-x foo -n 2`
    /// would report "no item matches" for an item that plainly exists.
    pub fn apply_filters(&self, summary: &mut Summary) {
        summary.items.retain(|i| self.wants_severity(i));
        // `--failures-only` must mean the same thing for every summarizer; a
        // flag that is silently ignored by some formats is worse than no flag.
        //
        // It only means something where items carry a severity. A source file
        // has no "failure" — `--failures-only` on a Rust file used to retain
        // nothing and return an empty summary, contradicting the help text
        // ("for other formats everything is kept") and docs/formats.md
        // ("implemented for every format"). So the filter is a no-op on any
        // summary whose items are all non-diagnostic, which is the honest
        // reading of a flag about build failures.
        if self.failures_only && summary.items.iter().any(|i| i.severity.is_some()) {
            summary.items.retain(|i| {
                matches!(
                    i.kind,
                    // `Step` is kept: it is the "which step broke" half of the
                    // job -> step -> diagnostic path the flag promises to
                    // preserve. Without it the path is broken precisely where
                    // it is most useful, and the `gha-job` shape loses the
                    // answer while the `gha` shape keeps it.
                    ItemKind::Error | ItemKind::Warning | ItemKind::Failure | ItemKind::Step
                ) || i.extras.contains_key("step")
            });
        }
        summary.total_items = summary.items.len();
        summary.truncated = false;
    }

    /// Apply the filters and the `max_items` cap.
    ///
    /// `total_items` is recomputed after filtering so a truncated report says
    /// "8 of 106" rather than "8 of 3817": the count a reader cares about is
    /// the one that survived their own filter.
    pub fn apply_limit(&self, summary: &mut Summary) {
        self.apply_filters(summary);
        if let Some(max) = self.max_items {
            if summary.items.len() > max {
                summary.items.truncate(max);
                summary.truncated = true;
            }
        }
    }
}

/// A file-type summarizer.
pub trait Summarize {
    /// Stable identifier, also used as the summary's `format`.
    fn name(&self) -> &'static str;

    /// Produce items for `source`. Implementations must not panic on malformed
    /// input; a partial summary beats an error.
    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary;
}

/// The formats this build knows about.
pub fn all() -> Vec<Box<dyn Summarize>> {
    vec![
        Box::new(haskell::Haskell),
        Box::new(gha::GithubActions),
        Box::new(gha::GithubActionsJobLog),
        Box::new(ci::CiLog),
        Box::new(diff::Diff),
        Box::new(javascript::JavaScript),
        Box::new(nix::Nix),
        Box::new(python::Python),
        Box::new(rust::Rust),
        Box::new(markdown::Markdown),
        Box::new(html::Html),
        Box::new(css::Css),
        Box::new(json::Json),
        Box::new(shell::Shell),
        Box::new(java::Java),
        Box::new(c::C),
        Box::new(cpp::Cpp),
        Box::new(csharp::CSharp),
        Box::new(sql::Sql),
        Box::new(php::Php),
        Box::new(go::Go),
        Box::new(kotlin::Kotlin),
        Box::new(lua::Lua),
        Box::new(r::RLang),
        Box::new(ruby::Ruby),
        Box::new(swift::Swift),
        Box::new(dart::Dart),
        Box::new(yaml::Yaml),
        Box::new(text::Text),
    ]
}

/// Look up a summarizer by name.
pub fn by_name(name: &str) -> Option<Box<dyn Summarize>> {
    all().into_iter().find(|s| s.name() == name)
}

/// Recognise a format from a path's extension, falling back to content
/// sniffing. Returns `None` when the file does not look like anything we know.
pub fn detect(source: &Source) -> Option<Box<dyn Summarize>> {
    // Unambiguous extensions win outright.
    if let Some(path) = source.path() {
        if let Some(fmt) = detect_by_exact_path(path) {
            return Some(fmt);
        }
    }
    // Everything else — including `.log`/`.txt`, where the extension says
    // "some kind of log" but not which — is decided by content.
    detect_by_content(source)
        .or_else(|| source.path().and_then(detect_by_path))
        .or_else(|| {
            // The floor: any plausible text file gets a summary rather than an
            // error. An unrecognised format is a statement about our rules, not
            // about the file, and refusing to look at a file is the one failure
            // this tool exists to prevent. Binary files are rejected here (see
            // `looks_like_text`) and handled by the caller as `skipped`.
            if looks_like_text(&source.raw_bytes()) {
                Some(Box::new(text::Text) as Box<dyn Summarize>)
            } else {
                None
            }
        })
}

/// Extensions that identify a format without inspecting the content.
pub fn detect_by_exact_path(path: &Path) -> Option<Box<dyn Summarize>> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())?
        .to_ascii_lowercase();
    match ext.as_str() {
        "hs" | "lhs" | "hs-boot" | "hsig" => Some(Box::new(haskell::Haskell)),
        "md" | "markdown" | "mdx" | "mdown" | "mkd" => Some(Box::new(markdown::Markdown)),
        // `.html`/`.htm` are unambiguous, and `.xhtml` with them: it is the same
        // document with an XML syntax rule, which this scanner already reads.
        "html" | "htm" | "xhtml" => Some(Box::new(html::Html)),
        "css" => Some(Box::new(css::Css)),
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "mts" | "cts" => {
            Some(Box::new(javascript::JavaScript))
        }
        // `.diff` and `.patch` are unambiguous: the extension is only ever used
        // for a unified diff, and a review file is generated per-review so its
        // name is the only signal a caller gave. Content sniffing below covers
        // the extension-less case (a `.mbox`, a `git format-patch` output saved
        // without a suffix).
        "diff" | "patch" => Some(Box::new(diff::Diff)),
        "py" | "pyi" | "pyw" => Some(Box::new(python::Python)),
        "rs" => Some(Box::new(rust::Rust)),
        "nix" => Some(Box::new(nix::Nix)),
        "gha" => Some(Box::new(gha::GithubActions)),
        // `.json` claims the file whatever its content, and `jsonl`/`ndjson`
        // name their shape outright. A `.json` that does not parse is exactly
        // the case `metadata.valid_json` exists for: it is reported as a file
        // with a syntax error, never as a file we declined to read.
        "json" | "jsonl" | "ndjson" => Some(Box::new(json::Json)),
        // Shell scripts. `.sh`/`.bash`/`.zsh` are unambiguous; an extensionless
        // script is decided by its shebang, which is what `detect_by_content`
        // reads (see `shell::looks_like_shell`).
        "sh" | "bash" | "zsh" | "ksh" | "ash" | "bats" => Some(Box::new(shell::Shell)),
        "java" => Some(Box::new(java::Java)),
        "c" | "h" => Some(Box::new(c::C)),
        "cpp" | "cxx" | "cc" | "hpp" | "hxx" | "hh" => Some(Box::new(cpp::Cpp)),
        "cs" => Some(Box::new(csharp::CSharp)),
        "sql" => Some(Box::new(sql::Sql)),
        "php" => Some(Box::new(php::Php)),
        "go" => Some(Box::new(go::Go)),
        "kt" | "kts" => Some(Box::new(kotlin::Kotlin)),
        "lua" => Some(Box::new(lua::Lua)),
        "r" | "R" => Some(Box::new(r::RLang)),
        "rb" => Some(Box::new(ruby::Ruby)),
        "swift" => Some(Box::new(swift::Swift)),
        "dart" => Some(Box::new(dart::Dart)),
        // `.yml`/`.yaml` are unambiguous: the extension is only ever used for
        // YAML, and a file that carries it is claimed whatever its content. That
        // is deliberate rather than optimistic — before this, 42 of 376 real
        // YAML files were summarised as Markdown (their `#` comments read as
        // headings) and 2 as HTML, which is a *confidently wrong* answer and the
        // worst shape this tool can give. Claiming the extension makes the
        // worst case a weak YAML summary instead of a wrong non-YAML one.
        "yml" | "yaml" => Some(Box::new(yaml::Yaml)),
        _ => None,
    }
}

pub fn detect_by_path(path: &Path) -> Option<Box<dyn Summarize>> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())?
        .to_ascii_lowercase();
    match ext.as_str() {
        "hs" | "lhs" | "hs-boot" | "hsig" => Some(Box::new(haskell::Haskell)),
        "md" | "markdown" | "mdx" | "mdown" | "mkd" => Some(Box::new(markdown::Markdown)),
        "html" | "htm" | "xhtml" => Some(Box::new(html::Html)),
        "css" => Some(Box::new(css::Css)),
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "mts" | "cts" => {
            Some(Box::new(javascript::JavaScript))
        }
        // Recognised by extension so the walker descends into a review
        // directory; `detect` still sniffs content first, so a `.patch` that is
        // really something else is not forced through this summarizer.
        "diff" | "patch" => Some(Box::new(diff::Diff)),
        "py" | "pyi" | "pyw" => Some(Box::new(python::Python)),
        "rs" => Some(Box::new(rust::Rust)),
        // `.log`/`.txt` need a content check before we know *which* log
        // summarizer applies: a GitHub Actions run log and a single job's raw
        // step output are different documents, distinguished by content not
        // extension. Return the generic one here so path-based discovery still
        // finds these files; `detect` sniffs content first (see
        // `detect_by_content`), and `detect_by_path` is only the walk filter.
        "log" | "out" | "txt" => Some(Box::new(ci::CiLog)),
        // Listed here as well as in `detect_by_exact_path` so a directory walk
        // keeps `.json` files instead of dropping them for having no summarizer.
        "json" | "jsonl" | "ndjson" => Some(Box::new(json::Json)),
        "nix" => Some(Box::new(nix::Nix)),
        "gha" => Some(Box::new(gha::GithubActions)),
        "sh" | "bash" | "zsh" | "ksh" | "ash" | "bats" => Some(Box::new(shell::Shell)),
        "java" => Some(Box::new(java::Java)),
        "c" | "h" => Some(Box::new(c::C)),
        "cpp" | "cxx" | "cc" | "hpp" | "hxx" | "hh" => Some(Box::new(cpp::Cpp)),
        "cs" => Some(Box::new(csharp::CSharp)),
        "sql" => Some(Box::new(sql::Sql)),
        "php" => Some(Box::new(php::Php)),
        "go" => Some(Box::new(go::Go)),
        "kt" | "kts" => Some(Box::new(kotlin::Kotlin)),
        "lua" => Some(Box::new(lua::Lua)),
        "r" | "R" => Some(Box::new(r::RLang)),
        "rb" => Some(Box::new(ruby::Ruby)),
        "swift" => Some(Box::new(swift::Swift)),
        "dart" => Some(Box::new(dart::Dart)),
        // Listed here as well as in `detect_by_exact_path` so a directory walk
        // keeps `.yml`/`.yaml` files. `detect` prefers content sniffing first,
        // but a YAML file on disk with no other signal is still a file this
        // build can summarize.
        "yml" | "yaml" => Some(Box::new(yaml::Yaml)),
        _ => None,
    }
}

/// True when `bytes` look like text rather than binary.
///
/// This is a *plausibility* check, not a correctness claim, and it exists so
/// that `agr dir/` on a repository walks source files instead of trying to
/// summarize PNGs. The rule is deliberately blunt — a NUL byte in the first
/// 8 KiB, or mostly-invalid UTF-8 — because the expensive mistake is the other
/// direction: declaring a real source file binary and silently skipping it.
///
/// Measured on 44,045 real files: 96.0% classify as text, 3.0% binary, 0.5%
/// empty; the only false negative across 15 code extensions was 1 file in
/// 11,325 (a `.ts`), and no image or archive classified as text.
pub fn looks_like_text(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(8192)];
    if head.is_empty() {
        return true;
    }
    if head.contains(&0) {
        return false;
    }
    match std::str::from_utf8(head) {
        Ok(_) => true,
        // Truncation can cut a multi-byte sequence, so a bad tail is not
        // evidence of binary. Only a *prefix* that is mostly invalid is.
        Err(e) if e.error_len().is_some() && e.valid_up_to() < head.len() / 2 => false,
        // Everything else is text. This arm used to repeat the test above with
        // the comparison the other way round, which classified a *mostly valid*
        // file as binary: an 8 KiB cut through a multi-byte character leaves
        // `error_len() == None`, and reaching here at all means the prefix is
        // at least half valid. The condition is "mostly invalid", and that is
        // the arm above.
        Err(_) => true,
    }
}

/// Content sniffing for extension-less or misleadingly named files.
pub fn detect_by_content(source: &Source) -> Option<Box<dyn Summarize>> {
    let text = source.text();
    // Slice the *bytes* on a char boundary. Slicing `&str` at a fixed byte index
    // panics when that index lands inside a multi-byte sequence, which is how
    // `--all-files` used to abort on binary input.
    let limit = text.len().min(8192);
    let head: &str = match text.get(..limit) {
        Some(h) => h,
        None => {
            let mut end = limit;
            while end > 0 && !text.is_char_boundary(end) {
                end -= 1;
            }
            &text[..end]
        }
    };

    let first_word = head
        .lines()
        .find(|l| {
            let t = l.trim_start();
            !t.is_empty() && !t.starts_with("--") && !t.starts_with("{-")
        })
        .map(|l| l.split_whitespace().next().unwrap_or(""))
        .unwrap_or("");

    if matches!(
        first_word,
        "module" | "import" | "data" | "newtype" | "class" | "instance"
    ) && head.contains("where")
    {
        return Some(Box::new(haskell::Haskell));
    }

    // A GitHub Actions *run* log has a job list and per-job sections; check it
    // before the generic step-log path, because both contain `##[group]` and
    // the generic summarizer flattens away exactly the structure that makes a
    // run log readable.
    if gha::looks_like_gha(source) {
        return Some(Box::new(gha::GithubActions));
    }

    // Any other Actions-style log announces itself with `##[group]` /
    // `##[error]` markers or timestamped lines.
    if head.contains("##[group]") || head.contains("##[error]") {
        return Some(Box::new(ci::CiLog));
    }
    let timestamped = head
        .lines()
        .take(40)
        .filter(|l| {
            l.len() > 20
                && l.as_bytes().get(4) == Some(&b'-')
                && l.as_bytes().get(10) == Some(&b'T')
        })
        .count();
    if timestamped >= 3 {
        return Some(Box::new(ci::CiLog));
    }

    // A shell shebang, which is how an extensionless script (`bin/deploy`, a
    // `run` in `scripts/`) is recognised. First, because it is the least
    // ambiguous signal in any file: nothing else that reaches here can open with
    // `#!`, and a script that emits `##[group]` or `--- ` in its own output is
    // still a script, so the log and diff heuristics must not claim it.
    if shell::looks_like_shell(head) {
        return Some(Box::new(shell::Shell));
    }

    // A diff announces itself structurally, before Markdown: a review file
    // pasted into a `.txt`, or a `format-patch` output saved as `.mbox`, is a
    // diff even though its extension says nothing — and `--- ` under a line is
    // a setext heading to the Markdown rules, which is a misreading.
    if diff::looks_like_diff(head) {
        return Some(Box::new(diff::Diff));
    }

    // An extension-less or misnamed JSON file, decided by a real parse rather
    // than a guess. Checked before Markdown because a JSON document full of `#`
    // would otherwise be claimed as a document of headings, and checked after
    // the log rules because a log is the commoner thing to find unnamed.
    if json::looks_like_json(source) {
        return Some(Box::new(json::Json));
    }

    // HTML announces itself with a document element, a doctype, or a matched
    // head/body pair — checked before Markdown because a page of prose wrapped
    // in tags is not a document of headings, and after the log and diff rules
    // because a log is the commoner thing to find unnamed.
    if html::looks_like_html(head) {
        return Some(Box::new(html::Html));
    }
    if css::looks_like_css(source) {
        return Some(Box::new(css::Css));
    }
    // YAML, checked before Markdown for the reason the `.yml` extension now
    // claims it outright: a YAML file is mostly `#`-comment lines and `key:`
    // lines, and the Markdown rules read those comments as headings — which is
    // how 42 real `.yml` files came to be summarised as documents of headings.
    // After the CSS rule because a stylesheet is the rarer, more specific claim.
    if yaml::looks_like_yaml(head) {
        return Some(Box::new(yaml::Yaml));
    }
    if looks_like_markdown(head) {
        return Some(Box::new(markdown::Markdown));
    }

    None
}

/// Distinguish Markdown headings from `#`-style comments.
///
/// Both start a line with `#`, so counting `#` lines is not enough — and getting
/// it wrong fails *silently*: a Python file read as Markdown yields a summary
/// full of "headings" that are comments, which looks like a successful read.
/// Measured on a real corpus, the naive count misdetects **77.8%** of the
/// Python, shell, Nix and YAML files that contain `#` comments.
///
/// Three discriminators, in order of how much each buys:
///
/// 1. **A shebang is not a heading.** `#!` is the most reliable tell that
///    something is a script.
/// 2. **A heading is followed by a blank line.** Comment blocks are dense —
///    consecutive `#` lines are the norm in code and rare between headings in
///    prose, because Markdown requires a blank line before a heading that
///    follows text. (Allowing "or another heading" here was a mistake: in a code
///    comment block *every* line is followed by another `#` line, so that clause
///    re-admits the entire block.)
/// 3. **Prose, not code.** The ratio of lines that look like statements —
///    ending in `;`/`{`, starting with a declaration keyword, or being a bare
///    `}` — to all non-blank lines. Measured medians: **0.012 for Markdown,
///    0.562 for code.** A document that is 20% statement-shaped lines is code
///    that happens to have comments in it.
///
/// Threshold chosen on the corpus: `code_ratio < 0.20` keeps **86.3%** of real
/// Markdown files and misclassifies **0.8%** of code files. The asymmetry is
/// deliberate. The failure mode of a false negative is a Markdown file getting a
/// `text` summary, which is merely less good; the failure mode of a false
/// positive is a source file getting a summary made of its own comments, which is
/// actively wrong.
fn looks_like_markdown(head: &str) -> bool {
    if head.starts_with("#!") {
        return false;
    }
    let lines: Vec<&str> = head.lines().collect();

    // Headings that stand alone: ATX marker, and a blank line after.
    let headings = lines
        .iter()
        .enumerate()
        .filter(|(i, line)| {
            is_atx(line) && lines.get(i + 1).map(|l| l.trim()).unwrap_or("").is_empty()
        })
        .count();
    if headings < 2 {
        return false;
    }

    // Prose, not code.
    let nonblank = lines.iter().filter(|l| !l.trim().is_empty()).count();
    if nonblank == 0 {
        return false;
    }
    let statement_shaped = lines
        .iter()
        .filter(|l| !l.trim().is_empty() && looks_like_statement(l))
        .count();
    (statement_shaped as f32 / nonblank as f32) < 0.20
}

/// An ATX heading: one to six `#`, then a space.
fn is_atx(line: &str) -> bool {
    let t = line.trim_start();
    let hashes = t.chars().take_while(|c| *c == '#').count();
    (1..=6).contains(&hashes) && t[hashes..].starts_with(' ')
}

/// Does this line look like a line of code rather than prose?
///
/// Kept blunt on purpose. The job is to separate "a document" from "a source
/// file with comments", and the median gap between the two populations is an
/// order of magnitude, so subtlety buys nothing and false negatives cost.
fn looks_like_statement(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() {
        return false;
    }
    // Statement terminators and block openers.
    if t.ends_with(';') || t.ends_with('{') || t.ends_with("};") {
        return true;
    }
    // A bare closing brace or bracket.
    if t == "}" || t == "};" || t == ")" || t == "}" || t == "];" {
        return true;
    }
    // Declaration keywords at the start of the (trimmed) line, past any comment
    // marker, so `# import x` in a code sample still counts as a statement.
    let body = t.trim_start_matches(|c: char| {
        c == '#' || c == '/' || c == '*' || c == '-' || c.is_whitespace()
    });
    const KEYWORDS: &[&str] = &[
        "def",
        "class",
        "fn",
        "func",
        "impl",
        "struct",
        "enum",
        "import",
        "from",
        "use",
        "mod",
        "let",
        "var",
        "const",
        "public",
        "private",
        "protected",
        "static",
        "return",
        "if",
        "for",
        "while",
        "switch",
        "case",
        "print",
        "export",
        "require",
        "local",
        "type",
        "match",
        "await",
        "async",
        "else",
        "elif",
        "try",
        "catch",
        "throw",
        "raise",
        "yield",
        "with",
        "lambda",
    ];
    for kw in KEYWORDS {
        if let Some(rest) = body.strip_prefix(kw) {
            // Must be a whole word: `iffy` is not `if`.
            if rest.is_empty() || !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod looks_like_text_tests {
    use super::looks_like_text;

    #[test]
    fn a_multibyte_char_split_by_the_sniff_budget_is_still_text() {
        // Regression: the fall-through arm of `looks_like_text` re-tested
        // "mostly invalid" instead of returning true, so a valid UTF-8 file
        // long enough for the 8 KiB cut to land inside a multi-byte character
        // was classified binary and skipped. `error_len()` is `None` for a
        // truncated sequence, so it reached that arm; the prefix was entirely
        // valid, and the file was declared binary because it was too long.
        let text = format!("{}{}\n", "a".repeat(8191), "\u{e9}".repeat(400));
        let bytes = text.as_bytes();
        assert!(bytes.len() > 8192, "the cut must land inside the file");
        assert!(looks_like_text(bytes), "valid UTF-8 is text at any length");
    }

    #[test]
    fn mostly_invalid_utf8_is_still_binary() {
        // The rule the arm above was supposed to keep: a prefix that is mostly
        // invalid *is* evidence of binary, and must not be summarized.
        let mut bytes = b"ab".to_vec();
        bytes.extend_from_slice(&[0xff, 0xfe, 0xff, 0xfe, 0xff, 0xfe]);
        assert!(!looks_like_text(&bytes));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::gha::GithubActions;
    use crate::lang::haskell::Haskell;
    use crate::Source;

    fn hs(src: &str) -> (Summary, Source) {
        let source = Source::from_text(src);
        let summary = Haskell.summarize(&source, &SummaryOptions::default());
        (summary, source)
    }

    const FOUR: &str = "module M where\n\nalpha :: Int\nalpha = 1\n\nbeta :: Int\nbeta = 2\n\ngamma :: Int\ngamma = 3\n\ndelta :: Int\ndelta = 4\n";

    #[test]
    fn content_sniffing_tolerates_a_multibyte_char_at_the_budget() {
        // Regression: `detect_by_content` sliced the text at byte 8192, which
        // panics when that offset is inside a multi-byte character. Invalid
        // UTF-8 makes that common -- each bad byte decodes to a 3-byte U+FFFD --
        // so `agr some.pdf` crashed instead of reporting an unrecognized format.
        let mut bytes = vec![b'x'; SNIFF_PROBE];
        bytes.extend_from_slice(&[0xff, 0xff, 0xff]);
        bytes.extend_from_slice(b"tail\n");

        let path = std::env::temp_dir().join(format!("agr-sniff-{}.bin", std::process::id()));
        std::fs::write(&path, &bytes).unwrap();
        let source = Source::from_path(&path).unwrap();

        // The assertion is that this returns at all.
        let _ = detect_by_content(&source);
        let _ = detect(&source);

        let _ = std::fs::remove_file(&path);
    }

    /// An offset that puts a multi-byte char across the sniff budget.
    const SNIFF_PROBE: usize = 8191;

    #[test]
    fn limit_truncates_for_display() {
        let (mut s, _) = hs(FOUR);
        // Five items: the module declaration plus four functions.
        assert_eq!(s.items.len(), 5);
        let opts = SummaryOptions {
            max_items: Some(2),
            ..Default::default()
        };
        opts.apply_limit(&mut s);
        assert_eq!(s.items.len(), 2);
        assert!(s.truncated);
        assert_eq!(s.total_items, 5);
    }

    #[test]
    fn filters_alone_do_not_truncate() {
        // Selection runs after `apply_filters` but before `apply_limit`, so the
        // filter stage must leave the item list whole.
        let (mut s, _) = hs(FOUR);
        let opts = SummaryOptions {
            max_items: Some(2),
            ..Default::default()
        };
        opts.apply_filters(&mut s);
        assert_eq!(s.items.len(), 5, "filters must not apply the cap");
        assert!(!s.truncated);
        assert_eq!(s.total_items, 5);
    }

    #[test]
    fn last_item_is_selectable_despite_the_cap() {
        // The bug: `-x delta -n 2` reported "no item matches" because the cap
        // ran before selection and hid `delta`.
        let (mut s, _) = hs(FOUR);
        let opts = SummaryOptions {
            max_items: Some(2),
            ..Default::default()
        };
        opts.apply_filters(&mut s);
        let sel = crate::select::Selector::Substring("delta".into());
        let hits = crate::select::resolve_one(&sel, &s);
        assert_eq!(hits.len(), 1, "delta must survive selection under a cap");
        assert_eq!(hits[0].1.label, "delta");
    }

    #[test]
    fn severity_filter_still_applies_before_selection() {
        // Filtering is different from truncation: an item filtered out by
        // severity genuinely should not be selectable.
        let (mut s, _) = hs(FOUR);
        let opts = SummaryOptions {
            min_severity: Some(crate::item::Severity::Error),
            ..Default::default()
        };
        opts.apply_filters(&mut s);
        // Haskell functions carry no severity, so all survive.
        assert_eq!(s.items.len(), 5);
    }

    #[test]
    fn failures_only_still_applies_before_selection() {
        let src = "\
================================================================================
GitHub Actions CI log
================================================================================
Repository : a/b
Workflow   : CI
Run number : 1
Conclusion : failure
================================================================================

JOBS
  [1] Build  FAILURE  job 1

================================================================================
JOB LOG: 1_Build _ Build.txt
================================================================================
2026-01-01T00:00:00.0000000Z ##[group]Run make
2026-01-01T00:00:01.0000000Z DRIFT: a is not a copy of b
2026-01-01T00:00:02.0000000Z ##[endgroup]
2026-01-01T00:00:03.0000000Z ##[error]Process completed with exit code 1.
";
        let source = Source::from_text(src);
        let mut s = GithubActions.summarize(&source, &SummaryOptions::default());
        let opts = SummaryOptions {
            failures_only: true,
            max_items: Some(1),
            ..Default::default()
        };
        opts.apply_filters(&mut s);
        // Filtering kept the failure; the cap has not run yet.
        assert!(
            s.items.iter().any(|i| i.label.contains("drift")),
            "{:?}",
            s.items.iter().map(|i| &i.label).collect::<Vec<_>>()
        );
        assert!(!s.truncated);
    }
}
