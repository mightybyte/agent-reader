use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{bail, Context, Result};
use clap::{Parser, ValueEnum};

use agent_reader::item::{ItemKind, Severity};
use agent_reader::find::{self, Needle};
use agent_reader::output::{self, Format};
use agent_reader::select::{self, Selector};
use agent_reader::summarize::{self, SummaryOptions};
use agent_reader::walk::{self, WalkOptions};
use agent_reader::Source;

#[derive(Parser, Debug)]
#[command(
    name = "agr",
    version,
    about = "Summarize structured files into navigable items with line and byte offsets",
    long_about = None,
)]
struct Cli {
    /// Files or directories to summarize. Use `-` for stdin.
    #[arg(required_unless_present_any = ["list_formats"], value_name = "FILE")]
    paths: Vec<PathBuf>,

    /// Force a file-type summarizer instead of detecting it.
    #[arg(short = 't', long = "type", value_name = "TYPE")]
    format_type: Option<String>,

    /// Output format.
    #[arg(short = 'o', long = "output", value_enum, default_value_t = OutFormat::Text)]
    out: OutFormat,

    /// Keep only these item kinds (comma separated). Repeatable.
    #[arg(short = 'k', long, value_delimiter = ',', value_name = "KIND")]
    kinds: Vec<String>,

    /// Keep at most N items per file.
    #[arg(short = 'n', long, value_name = "N")]
    max_items: Option<usize>,

    /// Minimum severity for diagnostics: info, warning, or error.
    #[arg(long = "min-severity", value_name = "LEVEL")]
    min_severity: Option<String>,

    /// Search file content for a regex and keep only items whose bytes match.
    /// The pattern is matched against the item's `[start, end)` byte range.
    #[arg(short = 's', long, value_name = "REGEX")]
    search: Option<String>,

    /// Omit structural / low-signal items (log sections, summary notes,
    /// Haskell imports).
    #[arg(long)]
    no_noise: bool,

    /// Report only failures and the structure leading to them. For a CI log
    /// this is the job → step → diagnostic path, with no passing steps.
    #[arg(long, alias = "failures")]
    failures_only: bool,

    /// Print the exact file bytes for the matching item(s) instead of a
    /// summary. Comma-separated selectors: `#3`, `main`, `kind:error`,
    /// `line:42`, `@byte`, `re:^foo`.
    #[arg(short = 'x', long, value_name = "SELECTOR")]
    extract: Option<String>,

    /// Do not recurse into subdirectories.
    #[arg(long)]
    no_recursive: bool,

    /// When walking a directory, also try files with unknown extensions.
    #[arg(long)]
    all_files: bool,

    /// List the known formats and item kinds, then exit.
    #[arg(long)]
    list_formats: bool,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
enum OutFormat {
    Text,
    Json,
    Labels,
    Offsets,
}

impl From<OutFormat> for Format {
    fn from(f: OutFormat) -> Format {
        match f {
            OutFormat::Text => Format::Text,
            OutFormat::Json => Format::Json,
            OutFormat::Labels => Format::Paths,
            OutFormat::Offsets => Format::Offsets,
        }
    }
}

fn parse_kinds(names: &[String]) -> Result<Vec<ItemKind>> {
    let mut out = Vec::new();
    for name in names {
        let kind = kind_from_str(name)
            .with_context(|| format!("unknown item kind {name:?} (try --list-formats)"))?;
        out.push(kind);
    }
    Ok(out)
}

fn kind_from_str(s: &str) -> Option<ItemKind> {
    ItemKind::ALL.iter().copied().find(|k| k.as_str() == s)
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("agr: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<ExitCode> {
    let cli = Cli::parse();

    if cli.list_formats {
        println!("formats:");
        for s in summarize::all() {
            println!("  {}", s.name());
        }
        println!("\nkinds:");
        for k in agent_reader::item::ItemKind::ALL {
            println!("  {}", k.as_str());
        }
        return Ok(ExitCode::SUCCESS);
    }

    let min_severity = match cli.min_severity.as_deref() {
        None => None,
        Some(s) => Some(match s {
            "info" => Severity::Info,
            "warning" | "warn" => Severity::Warning,
            "error" => Severity::Error,
            other => bail!("unknown severity {other:?} (expected info, warning or error)"),
        }),
    };

    let opts = SummaryOptions {
        kinds: parse_kinds(&cli.kinds)?,
        max_items: cli.max_items,
        include_noise: !cli.no_noise,
        min_severity,
        failures_only: cli.failures_only,
        ..Default::default()
    };

    // `--failures-only` implies "only what blocked the build"; keeping a
    // 4,000-line passing-step log alongside it defeats the purpose.
    let _ = &opts;

    // Expand directories up front so the file count is known and the walk
    // order is deterministic.
    let walk_opts = WalkOptions {
        recursive: !cli.no_recursive,
        include_unknown: cli.all_files,
        ..Default::default()
    };
    let files = walk::expand(&cli.paths, &walk_opts);
    if files.is_empty() {
        bail!("no files found in the given paths");
    }

    // Render each file as it is processed; a multi-file run should not buffer
    // a whole CI log in memory twice.
    let mut any_items = false;
    let mut any_error = false;
    let multiple = files.len() > 1;

    for path in &files {
        let source = if path.as_os_str() == "-" {
            Source::from_stdin()?
        } else {
            Source::from_path(path)?
        };

        let summarizer = match &cli.format_type {
            Some(name) => match summarize::by_name(name) {
                Some(s) => Some(s),
                None => bail!("unknown format {name:?} (try --list-formats)"),
            },
            None => summarize::detect(&source),
        };

        let Some(summarizer) = summarizer else {
            // Detection only returns `None` now when the file is not plausible
            // text, or when an explicitly forced format could not be honoured.
            // Both are reported as a skip, never as a crash and never as an
            // empty success: "we did not read it" and "it has no structure" are
            // different answers and the caller must be able to tell them apart.
            let reason = if summarize::looks_like_text(source.raw_bytes()) {
                "unrecognized format (pass --format-type to force one)"
            } else {
                "skipped: binary"
            };
            eprintln!("agr: {}: {reason}", source.display_name());
            any_error = true;
            continue;
        };

        let mut summary = summarizer.summarize(&source, &opts);

        // Content search: `-s` keeps only items whose bytes match the needle.
        // The match count is printed to stderr so a caller can verify it
        // against an independent tool like ripgrep.
        if let Some(spec) = &cli.search {
            let needle = match Needle::parse(spec, false) {
                Ok(n) => n,
                Err(e) => {
                    eprintln!("agr: invalid search needle: {e}");
                    return Ok(ExitCode::from(2));
                }
            };
            let matches = find::find(&source, &needle);
            let total_matches = matches.len();
            // Keep items whose span contains at least one match.
            summary.items.retain(|item| {
                matches.iter().any(|m| {
                    m.span.start >= item.span.start && m.span.end <= item.span.end
                })
            });
            summary.total_items = summary.items.len();
            eprintln!(
                "agr: {}: {} match{} in {} item{}",
                summary.path,
                total_matches,
                if total_matches == 1 { "" } else { "es" },
                summary.items.len(),
                if summary.items.len() == 1 { "" } else { "s" },
            );
        }

        if let Some(sel_text) = &cli.extract {
            // Selection must see every filtered item, including ones the
            // `--max-items` cap would hide. Truncation is for display, not for
            // deciding what exists.
            opts.apply_filters(&mut summary);
            let sels: Vec<Selector> =
                select::parse_list(sel_text, kind_from_str).unwrap_or_else(|e| {
                    eprintln!("agr: {e}");
                    std::process::exit(2);
                });
            let hits = select::resolve(&sels, &summary);
            if hits.is_empty() {
                eprintln!("agr: {}: no item matches {sel_text:?}", summary.path);
                any_error = true;
                continue;
            }
            print!("{}", select::extract_text(&summary, &source, &hits));
            continue;
        }
        opts.apply_limit(&mut summary);
        any_items |= !summary.items.is_empty();

        let text = output::render(&summary, &source, cli.out.into());
        if multiple && cli.out != OutFormat::Json {
            println!("==> {} <==", summary.path);
        }
        print!("{text}");
        if cli.out == OutFormat::Text && multiple {
            println!();
        }
    }

    if any_error && !any_items {
        return Ok(ExitCode::from(1));
    }
    Ok(ExitCode::SUCCESS)
}
