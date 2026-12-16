//! Comparison harness: a custom summarizer against the generic fallback.
//!
//! This is the engine of `--compare` from §4 of `docs/roadmap.md`. It is a dev
//! tool, not a user flag — the CLI stays a CLI — so it is built with
//! `cargo run --example compare`.
//!
//! ## Why it exists
//!
//! The strategic claim in the roadmap is that the fallback gets better as a
//! side effect of adding summarizers, and that this only compounds if the
//! comparison is mechanised. So for each file both summarizers run, their items
//! are aligned, and six numbers come out:
//!
//! | metric | definition | what a bad value means |
//! | --- | --- | --- |
//! | `R` | sections per item | `R`≫1 noise; `R`≪1 merged declarations |
//! | `boundary_recall` | fraction of item starts that a section also starts | the fallback invents boundaries the language does not have |
//! | `boundary_precision` | fraction of section starts that an item also starts | the fallback misses real declarations |
//! | `IoU` | per item, best-overlapping section's intersection/union, averaged | the sections are the wrong *regions* |
//! | `label_quality` | fraction of labels that are bare identifiers | items named `const ws = new URL(wsUrl);` |
//! | `junk_rate` | sections whose head line is punctuation-only | the classic indentation-scanner failure |
//!
//! ## The one thing it must not do
//!
//! Compare a real summarizer against a hand-written regex. §4 is explicit about
//! this and it is the reason the numbers in §3 are labelled "indicative": on
//! Rust the same measurement moves 0.81 → 1.30 depending on how strict the
//! declaration pattern is. Both sides here are real summarizers, so the numbers
//! mean what they say.
//!
//! ## Usage
//!
//! ```text
//! cargo run --example compare -- <dir-or-file>...
//! ```
//!
//! Output is a table per corpus plus totals, in the checked-in shape the
//! roadmap asks for. It is not a test assertion: an assertion on `R = 1.33`
//! would fire on every improvement. `tests/javascript.rs` asserts *direction*
//! instead.

use std::path::{Path, PathBuf};

use agent_reader::item::ItemKind;
use agent_reader::summarize::{self, Summarize, SummaryOptions};
use agent_reader::Source;

/// Per-file measurements, before averaging.
#[derive(Default, Clone, Copy)]
struct Metrics {
    files: usize,
    items: usize,
    sections: usize,
    /// Item starts that a section also starts.
    boundary_hits: usize,
    /// Section starts that an item also starts.
    section_hits: usize,
    /// Sum of per-item best IoU, divided later by `items`.
    iou_sum: f64,
    /// Items whose label is a bare identifier.
    bare_labels: usize,
    /// Sections whose head line is punctuation-only.
    junk_sections: usize,
}

impl Metrics {
    fn ratio(&self) -> Option<f64> {
        if self.items == 0 {
            None
        } else {
            Some(self.sections as f64 / self.items as f64)
        }
    }
    fn boundary_recall(&self) -> Option<f64> {
        if self.items == 0 {
            None
        } else {
            Some(self.boundary_hits as f64 / self.items as f64)
        }
    }
    fn boundary_precision(&self) -> Option<f64> {
        if self.sections == 0 {
            None
        } else {
            Some(self.section_hits as f64 / self.sections as f64)
        }
    }
    fn iou(&self) -> Option<f64> {
        if self.items == 0 {
            None
        } else {
            Some(self.iou_sum / self.items as f64)
        }
    }
    fn label_quality(&self) -> Option<f64> {
        if self.items == 0 {
            None
        } else {
            Some(self.bare_labels as f64 / self.items as f64)
        }
    }
    fn junk_rate(&self) -> Option<f64> {
        if self.sections == 0 {
            None
        } else {
            Some(self.junk_sections as f64 / self.sections as f64)
        }
    }

    fn add(&mut self, other: Metrics) {
        self.files += other.files;
        self.items += other.items;
        self.sections += other.sections;
        self.boundary_hits += other.boundary_hits;
        self.section_hits += other.section_hits;
        self.iou_sum += other.iou_sum;
        self.bare_labels += other.bare_labels;
        self.junk_sections += other.junk_sections;
    }
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // `-t <format>` restricts the comparison to one summarizer, which is what a
    // language phase wants: "did *this* summarizer beat the fallback" is a
    // different question from "how does everything do".
    let mut only: Option<String> = None;
    if let Some(pos) = args.iter().position(|a| a == "-t" || a == "--type") {
        args.remove(pos);
        if pos < args.len() {
            only = Some(args.remove(pos));
        }
    }
    if args.is_empty() {
        eprintln!("usage: compare [-t <format>] <dir-or-file>...");
        eprintln!();
        eprintln!("Compares every recognised source file's custom summarizer against the");
        eprintln!("generic `text` fallback, and prints the §4 metrics per corpus.");
        std::process::exit(2);
    }

    let mut by_dialect: std::collections::BTreeMap<String, Metrics> = Default::default();
    let mut totals = Metrics::default();
    let mut skipped = 0usize;

    for arg in &args {
        for path in expand(Path::new(arg)) {
            let Ok(source) = Source::from_path(&path) else {
                skipped += 1;
                continue;
            };
            // Only formats that have both a real summarizer and a plausible
            // fallback: comparing two copies of the same generic output is
            // noise, and comparing a log against blank-line segmentation
            // measures nothing a reader cares about.
            // A custom summarizer must exist for the extension: otherwise both
            // sides are the same generic output and the row is noise.
            let Some(custom) = summarize::detect_by_path(&path) else {
                skipped += 1;
                continue;
            };
            if custom.name() == "text" || only.as_deref().is_some_and(|o| o != custom.name()) {
                skipped += 1;
                continue;
            }
            let Some(dialect) = dialect_of(&path) else {
                skipped += 1;
                continue;
            };

            let opts = SummaryOptions::default();
            let a = custom.summarize(&source, &opts);
            let b = agent_reader::lang::text::Text.summarize(&source, &opts);
            let m = measure(&a, &b);

            by_dialect.entry(dialect).or_default().add(m);
            totals.add(m);
        }
    }

    print_table(&by_dialect, totals, skipped);
}

/// Which extension group a file belongs to, for the per-corpus table.
fn dialect_of(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(
        match ext.as_str() {
            "ts" | "mts" | "cts" => "ts",
            "tsx" => "tsx",
            "js" | "mjs" | "cjs" => "js",
            "jsx" => "jsx",
            "py" | "pyi" | "pyw" => "py",
            "nix" => "nix",
            "html" | "htm" | "xhtml" => "html",
            "css" => "css",
            other => other,
        }
        .to_owned(),
    )
}

/// Measure one file's custom summary against its fallback summary.
fn measure(custom: &agent_reader::Summary, fallback: &agent_reader::Summary) -> Metrics {
    // Only kinds the fallback could plausibly produce are compared. An `import`
    // or a `method` is structure the fallback has no vocabulary for, so counting
    // it as a miss would measure the fallback's *ambition*, not its accuracy.
    let items: Vec<_> = custom
        .items
        .iter()
        .filter(|i| comparable_kind(i.kind))
        .collect();
    let sections: Vec<_> = fallback
        .items
        .iter()
        .filter(|i| matches!(i.kind, ItemKind::Section))
        .collect();

    let mut m = Metrics {
        files: 1,
        items: items.len(),
        sections: sections.len(),
        ..Default::default()
    };

    // Boundary agreement, exact byte starts. Harsh on purpose: §4 records that
    // Haskell scores 0.40 recall with 0.85 IoU, so these two numbers are meant
    // to disagree and IoU is the fair one.
    for item in &items {
        if sections.iter().any(|s| s.span.start == item.span.start) {
            m.boundary_hits += 1;
        }
        m.iou_sum += sections
            .iter()
            .map(|s| iou(item.span, s.span))
            .fold(0.0f64, f64::max);
        if is_bare_identifier(&item.label) {
            m.bare_labels += 1;
        }
    }
    for section in &sections {
        if items.iter().any(|i| i.span.start == section.span.start) {
            m.section_hits += 1;
        }
        if looks_like_punctuation(&section.label) {
            m.junk_sections += 1;
        }
    }
    m
}

/// Kinds the fallback's `section` items are a fair comparison for.
///
/// The fallback's model is "a region of a file worth navigating to", which maps
/// onto declarations. It has no notion of a method nested in a class, of an
/// import block, of a re-export, or of a docstring, so including those would score
/// the fallback on a taxonomy it never claimed. A `doc` item is the clearest case:
/// the fallback *does* find the module docstring — its first line is the region's
/// first line — but it cannot label it as the file's description, and it reports
/// every paragraph of a long one as a separate region. Counting it would measure
/// the fallback's segmentation, not the summarizer's accuracy.
fn comparable_kind(kind: ItemKind) -> bool {
    matches!(
        kind,
        ItemKind::Interface
            | ItemKind::TypeAlias
            | ItemKind::Enum
            | ItemKind::Class
            | ItemKind::Function
            | ItemKind::Variable
            | ItemKind::Namespace
            // Nix. An attribute is the file's structure, and the fallback's
            // model has a fair shot at finding it as a region, so it is
            // comparable. (`let` bindings are already `Variable`, above.)
            | ItemKind::Attr
            // Rust. `impl` and `mod` are containers the fallback does produce a
            // section for, which is the whole point: the comparison is not
            // rigged by excluding everything nested.
            | ItemKind::Struct
            | ItemKind::Impl
            | ItemKind::Trait
            | ItemKind::Mod
            | ItemKind::MacroRules
            | ItemKind::Static
            // A JSON key and a sampled array element are the same unit: a named
            // region of the document, which is what a section is for the
            // fallback. Without them the JSON row measures zero items.
            | ItemKind::Key
            | ItemKind::Element
            // CSS: a rule is a named region and the fallback's section is the
            // same unit, so the comparison is fair. `import` is excluded above
            // for the same reason as every other format's.
            | ItemKind::Rule
    )
}

fn iou(a: agent_reader::Span, b: agent_reader::Span) -> f64 {
    let inter = a.end.min(b.end).saturating_sub(a.start.max(b.start));
    let union = a.end.max(b.end).saturating_sub(a.start.min(b.start));
    if union == 0 {
        return 0.0;
    }
    inter as f64 / union as f64
}

/// Is this label a bare identifier (or a dotted one), rather than a statement?
///
/// This is the axis the issue's acceptance criterion names: "every item label is
/// a bare identifier, not a statement line. The fallback's weakness is labels
/// like `const ws = new URL(wsUrl);`."
fn is_bare_identifier(label: &str) -> bool {
    let t = label.trim();
    if t.is_empty() {
        return false;
    }
    // Accessors and private members are identifiers too.
    let t = t
        .strip_prefix("get ")
        .or_else(|| t.strip_prefix("set "))
        .unwrap_or(t);
    let t = t.strip_prefix('#').unwrap_or(t);
    t.chars()
        .all(|c| c.is_alphanumeric() || c == '_' || c == '$' || c == '.' || c == '<' || c == '>')
        && t.chars()
            .next()
            .map(|c| c.is_alphabetic() || c == '_' || c == '$')
            .unwrap_or(false)
}

/// A label of nothing but punctuation, the classic indentation-scanner failure.
fn looks_like_punctuation(label: &str) -> bool {
    let t = label.trim();
    !t.is_empty() && t.chars().all(|c| !c.is_alphanumeric())
}

fn expand(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    collect(root, &mut out, 0);
    out.sort();
    out
}

fn collect(path: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 12 || out.len() > 20_000 {
        return;
    }
    let Ok(md) = std::fs::metadata(path) else {
        return;
    };
    if md.is_file() {
        out.push(path.to_path_buf());
        return;
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        let child = entry.path();
        let name = child.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.starts_with('.') || matches!(name, "node_modules" | "target" | "dist" | "build") {
            continue;
        }
        collect(&child, out, depth + 1);
    }
}

fn fmt(v: Option<f64>) -> String {
    match v {
        Some(x) => format!("{x:.2}"),
        None => "-".to_owned(),
    }
}

fn print_table(
    by_dialect: &std::collections::BTreeMap<String, Metrics>,
    totals: Metrics,
    skipped: usize,
) {
    println!(
        "\n| corpus | files | items | sections | R | boundary recall | boundary precision | IoU | label quality | junk rate |"
    );
    println!("| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |");
    for (name, m) in by_dialect {
        println!(
            "| {name} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
            m.files,
            m.items,
            m.sections,
            fmt(m.ratio()),
            fmt(m.boundary_recall()),
            fmt(m.boundary_precision()),
            fmt(m.iou()),
            fmt(m.label_quality()),
            fmt(m.junk_rate()),
        );
    }
    println!(
        "| **total** | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
        totals.files,
        totals.items,
        totals.sections,
        fmt(totals.ratio()),
        fmt(totals.boundary_recall()),
        fmt(totals.boundary_precision()),
        fmt(totals.iou()),
        fmt(totals.label_quality()),
        fmt(totals.junk_rate()),
    );
    if skipped > 0 {
        println!("\n{skipped} file(s) skipped: no custom summarizer, or no recognisable dialect.");
    }
    println!();
}
