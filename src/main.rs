use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{bail, Result};
use clap::{Parser, ValueEnum};

use agent_reader::item::{ItemKind, Severity};
use agent_reader::output::{self, Format};
use agent_reader::search::Search;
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

    /// Keep only items whose own bytes match this regex.
    ///
    /// The pattern is matched against the item's `[start, end)` byte range in
    /// the file, so it tests content, not the label or the kind: `-k` covers
    /// kinds and `-x re:` covers labels. A deduplicated item is matched in
    /// every region it stands for, not just its first.
    ///
    /// Uses `regex` crate syntax. Lookaround and backreferences are not
    /// supported. Like `-k`, this filters rather than searches: zero matching
    /// items is still a successful run.
    #[arg(short = 's', long, value_name = "REGEX")]
    search: Option<String>,

    /// Minimum log level for diagnostics: info, warning, or error.
    ///
    /// Meaningful only for log formats (ci-log, gha), the only formats that
    /// assign severities to their items. For other formats nothing is removed.
    #[arg(short = 'l', long, value_name = "LEVEL")]
    #[arg(help_heading = "Log file options ('ci-log' and 'gha' file types)")]
    log_level: Option<String>,

    /// Omit structural / low-signal items (log sections, summary notes,
    /// Haskell imports).
    ///
    /// Applies to every format, but what it drops is per format: source
    /// formats drop imports, ci-log drops sections and notes, text drops
    /// dividers; json, diff, markdown and gha drop nothing.
    #[arg(long)]
    no_noise: bool,

    /// Report only failures and the structure leading to them. For a CI log
    /// this is the job → step → diagnostic path, with no passing steps.
    ///
    /// Log formats only (ci-log, gha): they are the only formats that
    /// produce failures. For other formats everything is kept.
    #[arg(long, alias = "failures")]
    #[arg(help_heading = "Log file options ('ci-log' and 'gha' file types)")]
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
        // A name can mean more than one kind (`type` is both the Haskell type
        // synonym and the Rust/Go/… type declaration), so collect all of them.
        // Picking just the first is what made `-k type` return nothing on Rust.
        let kinds = ItemKind::from_str_all(name);
        if kinds.is_empty() {
            bail!("unknown item kind {name:?} (try --list-formats)");
        }
        out.extend(kinds);
    }
    Ok(out)
}

fn kind_from_str(s: &str) -> Option<ItemKind> {
    ItemKind::from_str_all(s).into_iter().next()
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
        for name in agent_reader::item::ItemKind::distinct_names() {
            println!("  {name}");
        }
        return Ok(ExitCode::SUCCESS);
    }

    // Compile the search pattern before any file is opened, so a bad regex
    // fails the run once (`exit 2`, naming the pattern) instead of after a
    // directory walk has already produced partial output.
    let search = match cli.search.as_deref().map(Search::new).transpose() {
        Ok(s) => s,
        Err(e) => bail!("{e}"),
    };

    let min_severity = match cli.log_level.as_deref() {
        None => None,
        Some(s) => Some(match s {
            "info" => Severity::Info,
            "warning" | "warn" => Severity::Warning,
            "error" => Severity::Error,
            other => bail!("unknown log level {other:?} (expected info, warning or error)"),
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
    // Multi-file `-o json` is one array, not a concatenation of documents.
    let json_array = cli.out == OutFormat::Json && multiple;
    let mut json_started = false;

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

        // Search runs on the full item set, before `-n` truncation and before
        // `-x` selection. Doing it after the cap would let `-n 2` hide the only
        // matching item and still report "no item matches" — the failure mode
        // the `-x`/`-n` ordering below exists to prevent.
        //
        // `retain` counts each item over its accounting range and keeps the
        // items that matched, so counting and filtering can never disagree
        // about which bytes belong to which item.
        if let Some(search) = &search {
            search.retain(&mut summary, &source);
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
        // One file is one JSON document; several files are one JSON *array*.
        // Concatenating objects — which is what this did — produces a stream
        // that `json.load` and `jq .` both reject with "Extra data", so the
        // primary programmatic output path was unusable on a directory walk.
        if json_array {
            println!("{}", if json_started { "," } else { "[" });
            json_started = true;
        }
        print!("{text}");
        if json_array {
            // The separator is emitted before the *next* element, so the array
            // needs no trailing comma and closes after the loop.
            continue;
        }
        if cli.out == OutFormat::Text && multiple {
            println!();
        }
    }

    if json_array {
        println!("\n]");
    }

    if any_error && !any_items {
        return Ok(ExitCode::from(1));
    }
    Ok(ExitCode::SUCCESS)
}
