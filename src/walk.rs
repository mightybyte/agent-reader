//! Directory walking.
//!
//! Summarizing one file is the primitive; the thing that gets used is
//! summarizing a tree. This module expands directory arguments into the files
//! worth reading, skipping build output and VCS internals — walking
//! `dist-newstyle` or `node_modules` would produce a summary dominated by
//! generated code, which is worse than no summary at all.

use std::fs;
use std::path::{Path, PathBuf};

/// Directories that never hold hand-written source worth summarizing.
const SKIP_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    ".stack-work",
    "dist-newstyle",
    "dist",
    "target",
    "node_modules",
    ".venv",
    "venv",
    "__pycache__",
    ".cache",
    ".seal",
    ".next",
    ".turbo",
    "vendor",
    "bower_components",
    ".cabal",
    ".idea",
    ".vscode",
    "test-results",
    "coverage",
];

/// Guard against a runaway walk (an unintended `/` argument, a huge monorepo).
const DEFAULT_MAX_FILES: usize = 10_000;

pub struct WalkOptions {
    /// Follow subdirectories.
    pub recursive: bool,
    /// Also match files that no summarizer recognises, so `--type` can be used
    /// on unusual extensions.
    pub include_unknown: bool,
    pub max_files: usize,
}

impl Default for WalkOptions {
    fn default() -> WalkOptions {
        WalkOptions {
            recursive: true,
            include_unknown: false,
            max_files: DEFAULT_MAX_FILES,
        }
    }
}

/// Expand `paths` into the files to summarize.
///
/// Regular files pass through untouched (including `-`); directories are
/// walked. Order is deterministic: paths sort lexicographically so output is
/// stable across runs, which matters for diffing two summaries.
pub fn expand(paths: &[PathBuf], opts: &WalkOptions) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for path in paths {
        if path.as_os_str() == "-" {
            out.push(path.clone());
            continue;
        }
        match fs::metadata(path) {
            Ok(md) if md.is_dir() => walk(path, opts, &mut out),
            _ => out.push(path.clone()),
        }
    }
    out.sort();
    out.dedup();
    out
}

fn walk(dir: &Path, opts: &WalkOptions, out: &mut Vec<PathBuf>) {
    if out.len() >= opts.max_files {
        return;
    }
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        // An unreadable subdirectory should not abort the whole run.
        Err(_) => return,
    };

    let mut children: Vec<PathBuf> = entries.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    children.sort();

    for child in children {
        if out.len() >= opts.max_files {
            return;
        }
        let name = match child.file_name().and_then(|n| n.to_str()) {
            Some(n) => n,
            None => continue,
        };
        // Hidden files are skipped: `.gitignore`, `.env` and friends are not
        // summaries, and `.env` is not ours to read.
        let hidden = name.starts_with('.') && name != ".";

        match fs::metadata(&child) {
            Ok(md) if md.is_dir() => {
                if opts.recursive && !hidden && !SKIP_DIRS.contains(&name) {
                    walk(&child, opts, out);
                }
            }
            Ok(md) if md.is_file() => {
                if hidden {
                    continue;
                }
                if opts.include_unknown || crate::summarize::detect_by_path(&child).is_some() {
                    out.push(child.clone());
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tmpdir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rdr-walk-{name}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn finds_known_extensions() {
        let dir = tmpdir("known");
        fs::write(dir.join("a.hs"), "module A where\n").unwrap();
        fs::write(dir.join("b.md"), "# B\n").unwrap();
        fs::write(dir.join("c.txt"), "log\n").unwrap();
        fs::write(dir.join("skip.exe"), "bin\n").unwrap();

        let got = expand(std::slice::from_ref(&dir), &WalkOptions::default());
        let names: Vec<&str> = got
            .iter()
            .map(|p| p.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(names, vec!["a.hs", "b.md", "c.txt"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn skips_build_dirs() {
        let dir = tmpdir("build");
        fs::create_dir_all(dir.join("dist-newstyle")).unwrap();
        fs::write(dir.join("dist-newstyle/deep.hs"), "module D where\n").unwrap();
        fs::write(dir.join("real.hs"), "module R where\n").unwrap();

        let got = expand(std::slice::from_ref(&dir), &WalkOptions::default());
        let names: Vec<&str> = got
            .iter()
            .map(|p| p.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(names, vec!["real.hs"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn skips_hidden_files() {
        let dir = tmpdir("hidden");
        fs::write(dir.join(".env"), "SECRET=1\n").unwrap();
        fs::write(dir.join("ok.hs"), "module O where\n").unwrap();
        let got = expand(std::slice::from_ref(&dir), &WalkOptions::default());
        let names: Vec<&str> = got
            .iter()
            .map(|p| p.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(names, vec!["ok.hs"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_recursive_stops_at_top_level() {
        let dir = tmpdir("flat");
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("top.hs"), "module T where\n").unwrap();
        fs::write(dir.join("sub/deep.hs"), "module D where\n").unwrap();
        let opts = WalkOptions {
            recursive: false,
            ..Default::default()
        };
        let got = expand(std::slice::from_ref(&dir), &opts);
        assert_eq!(got.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn plain_files_pass_through() {
        let dir = tmpdir("plain");
        let f = dir.join("x.weird");
        fs::write(&f, "data").unwrap();
        let got = expand(std::slice::from_ref(&f), &WalkOptions::default());
        assert_eq!(got, vec![f]);
        let _ = fs::remove_dir_all(&dir);
    }
}
