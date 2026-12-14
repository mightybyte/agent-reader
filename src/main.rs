use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{bail, Context, Result};
use clap::parser::ValueSource;
use clap::{CommandFactory, FromArgMatches, Parser, ValueEnum};

use agent_reader::item::{ItemKind, Severity};
use agent_reader::output::{self, Format};
use agent_reader::passthrough;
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

    /// Print files smaller than this many bytes verbatim, with no summary.
    ///
    /// Summarizing only pays off on a file big enough that the summary is
    /// smaller than the file. Below some size the header, the kind counts and
    /// one line per item cost more than the content they describe, and the
    /// reader would have been better off with the file itself.
    ///
    /// That size is not a matter of taste, so it has a default: 512 bytes, where
    /// measurement puts the crossover (see `passthrough::DEFAULT_LIMIT`). A
    /// harness that pipes every read through `agr` gets the cheap answer for
    /// short files without passing a flag per read. `-b 0` turns the default off
    /// and summarizes everything.
    ///
    /// Under the limit the file's own bytes go to stdout and nothing else: no
    /// header, no marker, no counts, no added newline, no re-encoding. It is
    /// exactly `cat`. The comparison is exclusive, so a file of exactly this
    /// many bytes is summarized. Binary files never pass through; they keep their
    /// `skipped: binary` diagnostic.
    ///
    /// `-x` and the item filters (`-k`, `-n`, `-s`, `-l`, `--no-noise`,
    /// `--failures-only`, `-t`) win when given explicitly: they name something in
    /// the summary, and a passed-through file has no items for them to act on.
    /// Pass `-b` explicitly to have it win instead — the default is a
    /// convenience, an explicit flag is an instruction.
    #[arg(short = 'b', long, value_name = "BYTES", default_value_t = passthrough::DEFAULT_LIMIT)]
    cat_below: usize,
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

/// Write one JSON document, framed as a bare object or as an element of an array.
///
/// A single file is one document; several files are one array, because a caller
/// parses the run as a whole. The comma goes *before* each element after the
/// first, so the array needs no trailing comma and no lookahead.
fn emit_json(doc: &str, array: bool, started: &mut bool) {
    if array {
        println!("{}", if *started { "," } else { "[" });
        *started = true;
    }
    print!("{doc}");
}

fn run() -> Result<ExitCode> {
    // `Cli::parse()` cannot report *where* a value came from, and the answer
    // matters for one flag: `-b` has a default now, and a default must lose to an
    // explicit item-level request while an explicit `-b` must win. See the
    // `cat_below` computation below.
    let matches = Cli::command().get_matches();
    let cat_below_explicit = matches.value_source("cat_below") == Some(ValueSource::CommandLine);
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());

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

    // A passed-through file has no items for these to act on, so they apply to
    // nothing. Silently ignoring a flag is worse than no flag, but erroring
    // would make the flag unusable from a wrapper that always passes `-k` — so
    // say so on stderr. Stdout stays byte-exact, which is the contract; stderr
    // costs the caller no context.
    let dropped: Vec<&str> = [
        (!cli.kinds.is_empty()).then_some("-k"),
        cli.max_items.is_some().then_some("-n"),
        cli.search.is_some().then_some("-s"),
        cli.log_level.is_some().then_some("-l"),
        cli.no_noise.then_some("--no-noise"),
        cli.failures_only.then_some("--failures-only"),
        cli.format_type.is_some().then_some("-t"),
    ]
    .into_iter()
    .flatten()
    .collect();

    // `labels` and `offsets` are record streams: one line per *item*. A
    // passed-through file has no items, so there is no record to invent, and raw
    // bytes in the stream would make it unparseable. Two different rules follow
    // from that, and they are different because the flag's origin is.
    //
    // An explicit `-b` with these formats is a contradiction the caller typed, so
    // it is refused (exit 2) rather than silently ignored -- the rule the flag has
    // always had. The *default* limit must not turn `agr -o labels tiny.txt` into
    // an error, though: the caller never asked for passthrough, so the default
    // simply does not apply to formats it cannot serve.
    // `-b 0` is exempt: it asks for *no* passthrough, which contradicts nothing.
    if cat_below_explicit
        && cli.cat_below > 0
        && matches!(cli.out, OutFormat::Labels | OutFormat::Offsets)
    {
        bail!(
            "--cat-below writes raw file bytes; it cannot be combined with -o labels or offsets"
        );
    }
    let formats_take_files = matches!(cli.out, OutFormat::Text | OutFormat::Json);

    // How the default limit and the explicit item-level flags interact.
    //
    // The filters above (`-k`, `-n`, `-s`, `-l`, `--no-noise`, `--failures-only`,
    // `-t`) name a subset of items, so they only mean anything if a summary is
    // produced. The default limit is not a request (it is a cheaper answer the
    // tool chose on the caller's behalf), and it must not silently override
    // something the caller actually typed: `agr -k function tiny.rs` asking for
    // functions and getting the whole file back would be the tool ignoring an
    // instruction.
    //
    // An explicit `-b` is an instruction too, so it wins over them, which is the
    // order the flag always had. The rule is therefore not "cat-below loses to
    // filters" but "a default loses to an instruction".
    //
    // `-x` is deliberately *not* in that list. It always wins, explicit `-b` or
    // not: it names one item, and answering with the whole file would be a worse
    // answer than the summary it replaced, not a cheaper one. That is why the
    // passthrough call below also tests `cli.extract.is_none()`.
    let wants_items = !dropped.is_empty();
    let cat_below = if formats_take_files && (cat_below_explicit || !wants_items) {
        Some(cli.cat_below)
    } else {
        None
    };
    let mut noticed = false;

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

        // Pass a small file through instead of summarizing it. Before format
        // detection, because a passed-through file needs no summarizer at all:
        // that is the whole point of the flag.
        //
        // `cat_below` is `None` when the format cannot carry a file or when an
        // explicit item-level filter outranks the default limit (see above), so
        // this sees the answer the caller actually asked for.
        //
        // `-x` is checked here rather than folded into `cat_below`: it always wins
        // over passthrough, explicit `-b` or not. Extraction asks for a *named*
        // item's bytes, and answering with the whole file would be a worse answer
        // than the summary it replaced, not a cheaper one.
        //
        // `applies_to_json` for JSON: a JSON string is Unicode, so a file that is
        // not valid UTF-8 cannot go into one without lying about its bytes. Such a
        // file gets a summary instead, which is correct output for it.
        let take_file = match cli.out {
            OutFormat::Json => passthrough::applies_to_json(&source, cat_below),
            _ => passthrough::applies(&source, cat_below),
        };
        if cli.extract.is_none() && take_file {
            // `print!` and a raw handle share stdout's buffer, but ordering
            // between them is only guaranteed if the text written so far is
            // flushed before the bytes go out.
            if !noticed && !dropped.is_empty() {
                eprintln!(
                    "agr: --cat-below: {} ignored for passed-through files (no items to act on)",
                    dropped.join(", ")
                );
                noticed = true;
            }
            match cli.out {
                // JSON cannot carry raw bytes without lying about them, so the
                // passed-through answer is a document: a tiny wrapper whose
                // `contents` is the file. See `output::to_json_file`.
                OutFormat::Json => {
                    let doc = output::to_json_file(&source);
                    emit_json(&doc, json_array, &mut json_started);
                }
                // Text is the byte-exact `cat`, which is the whole promise.
                OutFormat::Text => {
                    let _ = std::io::stdout().flush();
                    let mut out = std::io::stdout().lock();
                    passthrough::emit(&source, &mut out).context("writing passthrough output")?;
                    let _ = out.flush();
                }
                // Unreachable: `cat_below` is `None` for these formats above,
                // because a record stream has no way to represent a file and the
                // default must not make that an error. Kept explicit so adding a
                // variant is a compile error rather than a silent passthrough.
                OutFormat::Labels | OutFormat::Offsets => unreachable!(),
            }
            continue;
        }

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
        // Concatenating objects produces a stream that `json.load` and `jq .`
        // both reject with "Extra data", so the primary programmatic output path
        // would be unusable on a directory walk.
        if cli.out == OutFormat::Json {
            emit_json(&text, json_array, &mut json_started);
            continue;
        }
        print!("{text}");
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
