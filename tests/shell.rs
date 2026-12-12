//! Shell summarizer.
//!
//! Four groups, in the order the issue states its acceptance criteria:
//!
//! 1. **The heredoc rule** — on a script whose heredoc bodies contain braces and
//!    `#`, `-k function` returns exactly the real functions and nothing invented
//!    from those bodies.
//! 2. **The items** — functions in both spellings, `case` arms, includes grouped
//!    like imports, top-level command runs, and comment banners.
//! 3. **Grouping beats the fallback** — the summarizer's reason to exist.
//! 4. **Detection** — `.sh`/`.bash`/`.zsh` by extension, a bare shebang for an
//!    extensionless script.
//!
//! The masking rules themselves are unit-tested in `src/scan/shell.rs`, next to
//! the code they describe; these tests are about what the summarizer reports.

mod common;

use agent_reader::item::ItemKind;
use agent_reader::summarize::{by_name, SummaryOptions};
use common::*;

/// The `(kind, label)` pairs of a fixture, in file order.
fn shape(rel: &str) -> Vec<(String, String)> {
    let (summary, _) = summarize_default(rel);
    summary
        .items
        .iter()
        .map(|i| (i.kind.as_str().to_owned(), i.label.clone()))
        .collect()
}

/// **Acceptance — `-k function` returns exactly the real functions.**
///
/// The fixture is a real-shaped script: three heredocs whose bodies hold a
/// `#!/usr/bin/env python3` line, a `# not a shell comment` line, `def main() {`,
/// `payload() { return 1 }` and `[section] { key = "value" }`. Every one of
/// those is a line a naive scanner reads as structure, and each of the braces and
/// `#` are the issue's specific worry.
///
/// The assertion is exact equality, not "contains": an invented function is as
/// bad as a missing one, and only equality catches both.
#[test]
fn heredoc_bodies_contribute_no_functions() {
    let opts = SummaryOptions {
        kinds: vec![ItemKind::Function],
        ..Default::default()
    };
    let (summary, _) = summarize("shell/heredoc.sh", &opts);
    assert_eq!(
        summary
            .items
            .iter()
            .map(|i| i.label.as_str())
            .collect::<Vec<_>>(),
        vec!["log", "write_program", "write_config", "emit_report"],
        "`-k function` must yield the four real functions and nothing from the \
         heredoc bodies"
    );
    assert!(
        summary.items.iter().all(|i| i.kind == ItemKind::Function),
        "no other kind may survive the filter"
    );
}

/// The same file with no filter: the heredoc bodies contribute nothing at all.
///
/// This is the stronger form of the test above. A body could plausibly leak into
/// a *different* kind — a `#` line becoming a banner, a `{}` line becoming a
/// command — and the kind filter would hide it.
#[test]
fn heredoc_bodies_contribute_no_items_of_any_kind() {
    let (summary, _) = summarize_default("shell/heredoc.sh");
    let labels: Vec<&str> = summary.items.iter().map(|i| i.label.as_str()).collect();
    for invented in [
        "main", "payload", "section", "/usr/bin/env", "not a shell comment",
    ] {
        assert!(
            !labels.iter().any(|l| l.contains(invented)),
            "{invented:?} came from a heredoc body: {labels:?}"
        );
    }
    // No item *begins* inside a heredoc body. A function's span legitimately
    // contains one — the body is data inside the function that runs `cat` — but
    // nothing may be discovered there.
    for item in &summary.items {
        let start_line = item.first_line;
        assert!(
            ![12, 15, 22].contains(&start_line),
            "{} starts inside a heredoc body on line {start_line}",
            item.label
        );
    }
    assert_eq!(
        summary.metadata.get("heredocs").map(String::as_str),
        Some("3"),
        "the fixture has three heredocs and the masker must have found all three"
    );
}

/// **Functions in both spellings.**
///
/// `NAME() {` and `function NAME {` are the two the issue names, and
/// `function NAME() {` is the third that exists in real scripts. None of the
/// look-alikes may be reported: a call, a subshell, or a `(` that is not a `()`.
#[test]
fn both_function_spellings_are_reported() {
    let functions: Vec<String> = labels_of(&summarize_default("shell/functions.sh").0, "function");
    assert_eq!(
        functions,
        vec!["detect_platform", "log_message", "noop"],
        "`NAME()`, `function NAME` and `function NAME()` are all definitions; \
         `( detect_platform )` is a subshell"
    );
}

/// A function's span covers its whole body, including the blank lines inside it.
///
/// This is what stops a function from being split at an internal blank line,
/// which is the fallback's core failure.
#[test]
fn a_function_span_covers_its_whole_body() {
    let (summary, src) = summarize_default("shell/functions.sh");
    let detect = summary
        .items
        .iter()
        .find(|i| i.label == "detect_platform")
        .expect("reported");
    assert_eq!(detect.kind, ItemKind::Function);
    let body = src.slice(detect.span);
    assert!(body.starts_with("detect_platform() {"), "{body:?}");
    assert!(body.trim_end().ends_with('}'), "{body:?}");
    // The body's seven lines are one item, not seven.
    assert!(detect.line_count() >= 13, "{}", detect.line_count());
}

/// **`case` arms.**
///
/// `Darwin)`, `Linux|GNU)` and `*)` are arms; the `case` line itself is a
/// command. An arm's depth is the depth of its `case`, so a reader can tell an
/// arm of a nested `case` from an arm of the outer one.
#[test]
fn case_arms_are_reported_with_their_patterns() {
    let arms: Vec<String> = labels_of(&summarize_default("shell/functions.sh").0, "case");
    assert_eq!(arms, vec!["Darwin", "Linux|GNU", "*"]);
}

/// **The brace hazard.** `case` arms use `)` as a terminator, which naive paren
/// balancing reads as an unbalanced close — so a `case` inside a function body
/// must not end the function early.
#[test]
fn a_case_inside_a_function_does_not_end_it() {
    let (summary, src) = summarize_default("shell/functions.sh");
    let detect = summary
        .items
        .iter()
        .find(|i| i.label == "detect_platform")
        .unwrap();
    let body = src.slice(detect.span);
    assert!(
        body.contains("esac"),
        "the case's own esac must be inside the function: {body:?}"
    );
    // And the following function is outside it, not swallowed.
    let log_start = summary
        .items
        .iter()
        .find(|i| i.label == "log_message")
        .unwrap()
        .span
        .start;
    assert!(
        detect.span.end <= log_start,
        "the next function must not be inside the previous one: \
         detect ends at {} but log_message starts at {log_start}",
        detect.span.end
    );
}

/// **Includes are grouped like imports**, and `--no-noise` drops them.
#[test]
fn includes_are_one_grouped_item() {
    let (summary, _) = summarize_default("shell/includes.sh");
    let imports: Vec<_> = summary
        .items
        .iter()
        .filter(|i| i.kind == ItemKind::Import)
        .collect();
    assert_eq!(imports.len(), 1, "three `source` lines are one item");
    let label = &imports[0].label;
    for expected in ["./lib/log.sh", "/etc/os-release", "lib/common.sh"] {
        assert!(label.contains(expected), "{label:?} is missing {expected}");
    }
}

/// `--no-noise` drops the include block and nothing else — the same contract the
/// Haskell and JavaScript summarizers keep.
#[test]
fn no_noise_drops_includes_only() {
    let quiet = SummaryOptions {
        include_noise: false,
        ..Default::default()
    };
    let (full, _) = summarize_default("shell/includes.sh");
    let (filtered, _) = summarize_as("shell", "shell/includes.sh", &quiet);

    assert!(
        full.items.iter().any(|i| i.kind == ItemKind::Import),
        "the fixture must have an include for this test to mean anything"
    );
    assert!(
        !filtered.items.iter().any(|i| i.kind == ItemKind::Import),
        "--no-noise must drop the include block"
    );
    assert_eq!(
        filtered.items.len(),
        full.items.len() - 1,
        "--no-noise must drop exactly the include block"
    );
}

/// **Comment banners.**
///
/// `# --- Platform detection ---` is the issue's example. Its label is the title
/// with the delimiters stripped, because the delimiters are decoration and the
/// label is the key `-x` and `-o labels` resolve through.
#[test]
fn a_delimited_comment_banner_is_a_section() {
    let (summary, _) = summarize_default("shell/functions.sh");
    let banners: Vec<_> = summary
        .items
        .iter()
        .filter(|i| i.kind == ItemKind::Section)
        .collect();
    assert_eq!(banners.len(), 1, "one banner in the fixture");
    assert_eq!(banners[0].label, "Platform detection");
    assert_eq!(banners[0].first_line, 3);
    assert_eq!(banners[0].extras.get("banner").map(String::as_str), Some("true"));
}

/// A banner's span is the banner, not the region under it.
///
/// The first version ran a banner to the next banner, so one header swallowed 74
/// lines of a real script — the over-segmentation this summarizer exists to
/// remove, moved into a single oversized item. A label points at a place a reader
/// starts reading from; the items inside keep their own spans.
#[test]
fn a_banner_does_not_swallow_the_region_under_it() {
    let (summary, src) = summarize_default("shell/heredoc.sh");
    for item in summary.items.iter().filter(|i| i.kind == ItemKind::Section) {
        let text = src.slice(item.span);
        assert!(
            text.lines().count() <= 2,
            "a banner should be its own comment block, got {text:?}"
        );
    }
}

/// **Explanatory comments are not banners.**
///
/// The failure mode the issue's own framing predicts: a summarizer that promotes
/// every comment fills the summary with fragments of prose. The fixture's first
/// comment is a sentence, and the multi-line header under it is prose too.
#[test]
fn explanatory_comments_are_not_banners() {
    let (summary, _) = summarize_default("shell/heredoc.sh");
    assert!(
        !summary.items.iter().any(|i| i.kind == ItemKind::Section),
        "the fixture holds no banner: {:?}",
        summary.items.iter().map(|i| &i.label).collect::<Vec<_>>()
    );
}

/// **Top-level command runs.** The contiguous commands between blank lines at top
/// level are one item, and the label is the run's first line.
#[test]
fn top_level_commands_group_into_runs() {
    let shape = shape("shell/includes.sh");
    assert_eq!(
        shape,
        vec![
            ("command".into(), "set -euo pipefail".into()),
            ("import".into(), "$(dirname \"$0\")/lib/common.sh, ./lib/log.sh, /etc/os-release".into()),
            ("command".into(), "WORKDIR=\"${WORKDIR:-/tmp/work}\"".into()),
            ("function".into(), "main".into()),
        ]
    );
}

/// **The grouping that beats the fallback.**
///
/// The issue's measurement is that the fallback over-segments a script ~6×
/// because every blank line inside `if`/`case`/`while` nesting looks like a
/// boundary. So the assertion is that a *nested* blank line does not split a
/// top-level run, while a top-level blank line does.
#[test]
fn nested_blank_lines_do_not_split_a_run() {
    let src = "#!/bin/sh\n\
               set -eu\n\
               \n\
               if [ -f x ]; then\n\
               \n\
               \x20 echo found\n\
               \n\
               \x20 echo done\n\
               \n\
               fi\n\
               \n\
               echo after\n";
    let source = agent_reader::Source::from_text(src);
    let summary = by_name("shell").unwrap().summarize(&source, &Default::default());
    let kinds: Vec<(&str, usize, usize)> = summary
        .items
        .iter()
        .map(|i| (i.kind.as_str(), i.first_line, i.last_line))
        .collect();
    // Three runs, and the point is the middle one: the `if` spans lines 4-10,
    // blank lines inside it included. A rule that took every blank line as a
    // boundary — which is what the fallback does — would split it into three
    // (blank after `then`, after `found`, after `done`) and also split `set -eu`
    // away from nothing in particular. Only top-level blank lines separate here,
    // and there is exactly one, after `set -eu`.
    assert_eq!(
        kinds,
        vec![
            ("command", 2, 2),
            ("command", 4, 10),
            ("command", 12, 12),
        ],
        "the blank lines inside the `if` are not boundaries"
    );
}

/// **Detection.** `.sh`, `.bash` and `.zsh` are unambiguous by extension, and an
/// extensionless script is recognised by its shebang.
#[test]
fn detection_uses_the_extension_then_the_shebang() {
    for fixture in [
        "shell/functions.sh",
        "shell/heredoc.sh",
        "shell/includes.sh",
        "shell/no_shebang.sh",
        "shell/zsh.sh",
    ] {
        let (summary, _) = summarize_default(fixture);
        assert_eq!(summary.format, "shell", "{fixture}");
    }
}

/// A shebang without a known extension is enough, and a Python shebang is not.
#[test]
fn a_shebang_identifies_an_extensionless_script() {
    for (first, expected) in [
        ("#!/bin/sh\n", true),
        ("#!/usr/bin/env bash\n", true),
        ("#!/usr/bin/env -S bash -e\n", true),
        ("#!/bin/zsh\n", true),
        ("#!/bin/dash\n", true),
        ("#!/usr/bin/env python3\n", false),
        ("#!/usr/bin/env fish\n", false),
        ("# not a shebang\n", false),
    ] {
        let body = format!("{first}run() {{ echo hi; }}\n");
        assert_eq!(
            agent_reader::lang::shell::looks_like_shell(&body),
            expected,
            "{first:?}"
        );
    }
}

/// The dialect comes from the shebang, and is recorded rather than acted on.
#[test]
fn metadata_records_the_dialect() {
    for (fixture, expected) in [
        ("shell/functions.sh", "bash"),
        ("shell/zsh.sh", "zsh"),
        // No shebang at all: a `.sh` file with nothing to say about its shell.
        ("shell/no_shebang.sh", "shell"),
    ] {
        let (summary, _) = summarize_default(fixture);
        assert_eq!(
            summary.metadata.get("language").map(String::as_str),
            Some(expected),
            "{fixture}"
        );
    }
}

/// **Labels are names, not statement lines.**
///
/// The same criterion the JavaScript summarizer is held to. A function's label is
/// its name, an arm's is its pattern list, a banner's is its title. A *command*
/// run is the exception and has to be: a command has no name, so its label is its
/// first line, the same shape the fallback uses. What differs is the region — the
/// whole statement rather than a paragraph of it.
#[test]
fn structural_labels_are_names_not_statement_lines() {
    for fixture in ["shell/functions.sh", "shell/heredoc.sh", "shell/includes.sh"] {
        let (summary, _) = summarize_default(fixture);
        for item in &summary.items {
            if item.kind == ItemKind::Command {
                continue;
            }
            assert!(
                !item.label.contains('{') && !item.label.contains(';'),
                "{fixture}: {} label {:?} is a statement line",
                item.kind.as_str(),
                item.label
            );
            assert!(
                !item.label.contains('\n') && !item.label.contains('\t'),
                "{fixture}: label {:?} would corrupt the TSV outputs",
                item.label
            );
        }
    }
}

/// **The summarizer beats the fallback where the issue says it matters.**
///
/// The issue's measurement is grouping: the fallback splits a script at every
/// blank line, so a function body becomes several items. The assertion is on
/// *direction*, not on an exact count — an assertion on `17` would fire on every
/// improvement, which §4 of the roadmap warns about.
#[test]
fn groups_better_than_the_fallback() {
    for fixture in [
        "shell/heredoc.sh",
        "shell/functions.sh",
        "shell/includes.sh",
    ] {
        let (custom, source) = summarize_default(fixture);
        let fallback = by_name("text")
            .expect("the fallback is registered")
            .summarize(&source, &SummaryOptions::default());

        // Every structural item the custom summarizer reports is a kind the
        // fallback has no vocabulary for, so it cannot answer `-k function` at
        // all. That is a capability difference, and it is why this exists.
        let kinds: std::collections::BTreeSet<_> =
            custom.items.iter().map(|i| i.kind.as_str()).collect();
        assert!(
            kinds.len() > 1,
            "{fixture}: expected several kinds, got {kinds:?}"
        );
        assert_eq!(
            fallback.items.iter().map(|i| i.kind.as_str()).collect::<std::collections::BTreeSet<_>>(),
            ["section"].into_iter().collect::<std::collections::BTreeSet<_>>(),
            "{fixture}: the fallback should have exactly one kind"
        );

        // The fallback cannot name a function; the custom summarizer can.
        let names: Vec<&str> = custom
            .items
            .iter()
            .filter(|i| i.kind == ItemKind::Function)
            .map(|i| i.label.as_str())
            .collect();
        for name in names {
            assert!(
                !fallback.items.iter().any(|i| i.label == name),
                "{fixture}: the fallback labelled an item {name:?}, which it should \
                 not be able to do"
            );
        }
    }
}

/// The `text` fallback on a shell script produces statement labels and splits a
/// function at its internal blank line — pinned here so the comparison above has
/// a concrete, readable referent.
#[test]
fn the_fallback_splits_a_function_at_its_internal_blank_line() {
    // Long enough that the fallback treats each blank-line-separated piece as a
    // section, which is the over-segmentation the issue measured.
    let src = "#!/bin/sh\n\
               # Run the build.\n\
               \n\
               f() {\n\
               \x20 a=1\n\
               \n\
               \x20 b=2\n\
               \n\
               \x20 c=3\n\
               \n\
               \x20 d=4\n\
               \n\
               \x20 e=5\n\
               \n\
               \x20 f=6\n\
               }\n";
    let source = agent_reader::Source::from_text(src);
    let fallback = by_name("text").unwrap().summarize(&source, &Default::default());
    let custom = by_name("shell").unwrap().summarize(&source, &Default::default());
    assert!(
        fallback.items.len() > custom.items.len(),
        "the fallback splits `f` in two; the summarizer keeps it whole: \
         fallback {:?} vs custom {:?}",
        fallback.items.iter().map(|i| &i.label).collect::<Vec<_>>(),
        custom.items.iter().map(|i| &i.label).collect::<Vec<_>>()
    );
    assert_eq!(
        custom.items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(),
        vec!["f"]
    );
}

// --------------------------------------------------------------- hostile input

/// A truncated or mutated script must produce a summary, never a panic, and every
/// span must stay inside the file.
///
/// Shell is full of constructs that are only unambiguous when terminated — an
/// unterminated quote, heredoc, substitution or parameter expansion — and an
/// editor mid-keystroke is exactly when a summary gets requested.
#[test]
fn hostile_input_produces_a_valid_summary() {
    let cases = [
        "#!/bin/sh\nf() {",
        "#!/bin/sh\ncat <<EOF\nunterminated\n",
        "#!/bin/sh\nx='\n",
        "#!/bin/sh\nx=$(\n",
        "#!/bin/sh\nx=${\n",
        "#!/bin/sh\ncase $x in\n",
        "#!/bin/sh\nfunction\n",
        "#!/bin/sh\nf()\n",
        "#!/bin/sh\n}\n}\n}\n",
        "#!/bin/sh\n\u{1f600}() { echo \u{1f600}; }\n",
        "",
        "\n\n\n",
        "#!/bin/sh\nf() { echo hi; }\r\n",
    ];
    for src in cases {
        let source = agent_reader::Source::from_text(src);
        let summary = by_name("shell").unwrap().summarize(&source, &Default::default());
        for item in &summary.items {
            assert!(
                item.span.end <= src.len() && item.span.start <= item.span.end,
                "{src:?}: {:?} span {:?} out of range",
                item.label,
                item.span
            );
            assert!(
                !item.label.trim().is_empty(),
                "{src:?}: empty label at {:?}",
                item.span
            );
            assert!(!item.label.contains('\n'), "{src:?}: multi-line label");
        }
    }
}
