//! `-b` / `--cat-below <BYTES>`: under the limit, print the file like `cat`.
//!
//! Summarizing costs a header, a kind count and one line per item. On a file
//! small enough that this exceeds the file, the summary is a net loss in
//! tokens — and this tool's callers pipe *every* read through it, so they need
//! the crossover point stated, not guessed per file.
//!
//! These drive the real binary, because the promise being tested is about
//! stdout bytes: byte-identical to the file, with nothing of the summary
//! around it.

mod common;

use std::process::{Command, Stdio};

use common::*;

struct Output {
    status: i32,
    stdout: Vec<u8>,
    stderr: String,
}

/// `agr` under test: the binary Cargo built for this test run.
fn run(args: &[&str]) -> Output {
    run_with_stdin(args, None)
}

fn run_with_stdin(args: &[&str], stdin: Option<&[u8]>) -> Output {
    use std::io::Write as _;

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_agr"));
    cmd.args(args);
    cmd.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = cmd.spawn().expect("spawning agr");
    if let Some(bytes) = stdin {
        child
            .stdin
            .as_mut()
            .expect("stdin is piped")
            .write_all(bytes)
            .expect("writing stdin");
    }
    let out = child.wait_with_output().expect("waiting for agr");
    Output {
        status: out.status.code().unwrap_or(-1),
        // Raw bytes: the whole point is that this is not a rendered string.
        stdout: out.stdout,
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

fn path(rel: &str) -> String {
    fixture(rel).to_string_lossy().into_owned()
}

/// A fixture's size, so tests state their limits in terms of the real file
/// rather than a magic number that drifts when a fixture is edited.
fn size(rel: &str) -> usize {
    fixture_bytes(rel).len()
}

// ------------------------------------------------------- the core promise

/// Under the limit, stdout is the file's bytes and nothing else.
///
/// This is the acceptance criterion: not "a similar output", but the same
/// bytes `cat` would have produced.
#[test]
fn under_the_limit_output_is_byte_identical_to_the_file() {
    let rel = "haskell/Basic.hs";
    let out = run(&["-b", &(size(rel) + 1).to_string(), &path(rel)]);
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);
    assert_eq!(
        out.stdout,
        fixture_bytes(rel),
        "passthrough must reproduce the file exactly"
    );
}

/// The short and long forms are the same flag, so `-b` and `--cat-below`
/// cannot drift apart.
#[test]
fn the_short_and_long_forms_agree() {
    let rel = "haskell/Basic.hs";
    let limit = "65536";
    let short = run(&["-b", limit, &path(rel)]);
    let long = run(&["--cat-below", limit, &path(rel)]);
    assert_eq!(short.status, 0, "stderr: {}", short.stderr);
    assert_eq!(long.status, 0, "stderr: {}", long.stderr);
    assert_eq!(
        short.stdout, long.stdout,
        "-b and --cat-below must produce identical output"
    );
    assert_eq!(short.stdout, fixture_bytes(rel));
}

/// The whole point: no header, no kind counts, no `-- kind` grouping.
///
/// Asserted separately from byte equality so a failure says *which* promise
/// broke — a summary that happened to be identical to the file would still be
/// a summary, and a header leaking in is the likely regression.
#[test]
fn passthrough_adds_no_summary_decoration() {
    let rel = "haskell/Basic.hs";
    let out = run(&["-b", "65536", &path(rel)]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        !text.contains("(haskell)"),
        "the format header leaked into passthrough output:\n{text}"
    );
    assert!(
        !text.contains("items"),
        "the item count leaked into passthrough output:\n{text}"
    );
    assert!(
        !text.contains("-- function"),
        "the kind grouping leaked into passthrough output:\n{text}"
    );
    assert!(
        text.starts_with("{-# LANGUAGE"),
        "output must start at the file's first byte:\n{text}"
    );
}

/// At or above the limit the file is summarized as usual.
///
/// The comparison is exclusive, so exactly `limit` bytes is *not* under it.
/// Stated as a test because "smaller than N" is the natural way to describe the
/// flag, and an off-by-one here silently changes which files get summarized.
#[test]
fn at_the_limit_the_file_is_still_summarized() {
    let rel = "haskell/Basic.hs";
    let exact = run(&["-b", &size(rel).to_string(), &path(rel)]);
    assert_eq!(exact.status, 0, "stderr: {}", exact.stderr);
    assert!(
        String::from_utf8_lossy(&exact.stdout).contains("(haskell)"),
        "a file of exactly the limit must be summarized"
    );

    let under = run(&["-b", &(size(rel) + 1).to_string(), &path(rel)]);
    assert_eq!(
        under.stdout,
        fixture_bytes(rel),
        "one byte over the limit must pass through"
    );
}

/// Without the flag nothing changes. The default must be the tool as it was,
/// because this is an opt-in for callers that do their own token accounting.
#[test]
fn without_the_flag_small_files_are_summarized() {
    let out = run(&[&path("haskell/Basic.hs")]);
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("(haskell)"),
        "the default path must still summarize"
    );
}

/// A file at or over the limit is summarized even with the flag, so the flag
/// never degrades the case it was not meant for.
#[test]
fn over_the_limit_the_file_is_summarized() {
    let rel = "rust/basic.rs";
    let out = run(&["-b", "64", &path(rel)]);
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("(rust)"),
        "a file over the limit must be summarized: {}",
        String::from_utf8_lossy(&out.stdout)
    );
}

// --------------------------------------------------------- byte-exactness

/// The bytes are the *raw* file bytes, not the decoded text.
///
/// A file with invalid UTF-8 catches the shortcut that prints `Source::text()`:
/// lossy decoding replaces each bad byte with a three-byte U+FFFD, so the
/// output would be longer than the file and not equal to it.
#[test]
fn invalid_utf8_passes_through_unaltered() {
    let dir = std::env::temp_dir().join(format!("agr-passthrough-{}-utf8", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("hostile.txt");
    // Mostly valid, with the bad bytes late: this is the shape that reaches
    // passthrough at all. A file that is *mostly* invalid is correctly
    // classified binary and never gets here (`looks_like_text`).
    let bytes: &[u8] =
        b"key = \"a fairly long and perfectly valid value\"\nnote = \"\xff\xfe\"\ntrailing\n";
    std::fs::write(&file, bytes).unwrap();

    let out = run(&["-b", "4096", &file.to_string_lossy()]);
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);
    assert_eq!(out.stdout, bytes, "raw bytes must survive unaltered");

    let _ = std::fs::remove_dir_all(&dir);
}

/// No newline is appended for a file that has none.
///
/// `println!`-shaped output would add one, which is the difference between
/// "cat this file" and "cat this file and a newline".
#[test]
fn a_file_without_a_trailing_newline_gains_none() {
    let dir = std::env::temp_dir().join(format!("agr-passthrough-{}-nonl", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("nonl.nix");
    let bytes: &[u8] = b"(a=1)";
    std::fs::write(&file, bytes).unwrap();

    let out = run(&["-b", "4096", &file.to_string_lossy()]);
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);
    assert_eq!(out.stdout, bytes);

    let _ = std::fs::remove_dir_all(&dir);
}

/// An empty file passes through as nothing, not as a summary of nothing.
#[test]
fn an_empty_file_produces_no_output() {
    let dir = std::env::temp_dir().join(format!("agr-passthrough-{}-empty", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("empty.src");
    std::fs::write(&file, b"").unwrap();

    let out = run(&["-b", "4096", &file.to_string_lossy()]);
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.is_empty(), "stdout was {:?}", out.stdout);

    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------- exclusions

/// Binary files never pass through, however small.
///
/// `cat` would copy a 200-byte PNG, but `agr`'s contract is that stdout is text
/// — that is what lets a caller treat its output as a document. A tiny binary
/// keeps the `skipped: binary` diagnostic and exit 1.
#[test]
fn a_small_binary_file_is_skipped_not_catted() {
    let dir = std::env::temp_dir().join(format!("agr-passthrough-{}-bin", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("tiny.png");
    std::fs::write(&file, [0x89, b'P', b'N', b'G', 0x00, 0x01, 0x02]).unwrap();

    let out = run(&["-b", "4096", &file.to_string_lossy()]);
    assert_eq!(out.status, 1, "a binary file is still an error");
    assert!(out.stdout.is_empty(), "no bytes may be emitted");
    assert!(
        out.stderr.contains("binary"),
        "stderr should say why: {}",
        out.stderr
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// `-o json` and the flag are refused together, rather than one silently
/// winning.
///
/// A JSON stream a caller parses cannot contain a raw file, and a flag that
/// quietly does nothing is worse than no flag. Exit 2 with a message naming the
/// conflict is the honest answer.
#[test]
fn structured_output_formats_refuse_the_flag() {
    for format in ["json", "labels", "offsets"] {
        let out = run(&["-b", "65536", "-o", format, &path("haskell/Basic.hs")]);
        assert_eq!(out.status, 2, "-o {format} must be refused");
        assert!(
            out.stderr.contains("--cat-below"),
            "the error must name the flag: {}",
            out.stderr
        );
    }
}

/// `-x` still extracts, even when the file is under the limit.
///
/// Extraction names one item; answering with the whole file would be a worse
/// answer than the summary it replaced, not a cheaper one.
#[test]
fn extraction_wins_over_passthrough() {
    let out = run(&["-b", "65536", "-x", "Name", &path("haskell/Basic.hs")]);
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim_end(),
        "type Name = String",
        "extraction must still return exactly the item"
    );
}

/// Item filters have nothing to act on in a passed-through file, and saying so
/// keeps them from being silently ignored.
///
/// The notice goes to stderr, so stdout stays byte-exact — which is the whole
/// contract.
#[test]
fn item_filters_are_reported_as_inapplicable() {
    let rel = "haskell/Basic.hs";
    let out = run(&["-b", "65536", "-k", "function", "-n", "2", &path(rel)]);
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);
    assert_eq!(
        out.stdout,
        fixture_bytes(rel),
        "the notice must not disturb stdout"
    );
    assert!(
        out.stderr.contains("-k") && out.stderr.contains("-n"),
        "stderr must name the ignored flags: {}",
        out.stderr
    );
}

// ----------------------------------------------------------------- stdin

/// `-` still reads stdin, and stdin passes through like a file.
#[test]
fn stdin_passes_through() {
    let input: &[u8] = b"# Heading\n\nbody\n";
    let out = run_with_stdin(&["-b", "4096", "-"], Some(input));
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);
    assert_eq!(out.stdout, input);
}

// --------------------------------------------------------- multi-file runs

/// In a multi-file run each file is decided on its own size.
///
/// The small one is catted, the large one is summarized. This is the shape a
/// harness produces when it walks a tree, and deciding per-run or per-glob
/// would get one of the two wrong.
#[test]
fn each_file_is_decided_separately() {
    let small = "shell/no_shebang.sh";
    let large = "rust/basic.rs";
    assert!(
        size(small) < size(large),
        "fixtures must have distinct sizes"
    );
    assert!(size(small) < 256 && size(large) > 512);

    let out = run(&["-b", "256", &path(small), &path(large)]);
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);

    // Paths are sorted before processing (`walk::expand`), so `rust/basic.rs`
    // comes first regardless of argv order. Assertions follow that order rather
    // than the order the arguments were written in.
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("(rust)"),
        "the large file must be summarized:\n{text}"
    );
    assert!(
        out.stdout.ends_with(&fixture_bytes(small)),
        "the small file's bytes must come last and unaltered"
    );
}

/// A passed-through file gets no `==> path <==` header, even in a multi-file
/// run where the summarized files do.
///
/// This is the one visible cost of "exactly `cat`", and it is deliberate: a
/// header is precisely the decoration the flag exists to suppress. Pinned so
/// the asymmetry is a decision rather than a surprise.
#[test]
fn a_passed_through_file_gets_no_path_header() {
    let small = "shell/no_shebang.sh";
    let large = "rust/basic.rs";
    let out = run(&["-b", "256", &path(small), &path(large)]);
    assert_eq!(out.status, 0, "stderr: {}", out.stderr);

    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains(&format!("==> {} <==", path(large))),
        "the summarized file is still labelled:\n{text}"
    );
    assert!(
        !text.contains(&format!("==> {} <==", path(small))),
        "the passed-through file must carry no header of any kind:\n{text}"
    );
}
