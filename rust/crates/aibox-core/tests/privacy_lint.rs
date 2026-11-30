//! Guards the repository against leaking personal host details.
//!
//! Test fixtures and documentation must use neutral placeholders such as
//! `/home/user`, `/home/workspace`, or `$HOME` instead of a real account or
//! device name. Real names are easy to paste from a local shell transcript, so
//! this cheap scan fails before they reach a commit.

use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;

/// Real home directories currently used by examples, fixtures, and docs.
/// Anything else is treated as a possible personal identifier.
const ALLOWED_HOME_SEGMENTS: &[&str] = &[
    "workspace",
    "user",
    "u",
    "dev",
    "docs",
    "root",
    "runner",
    "shared",
    "example",
    "test",
    "testuser",
];

const SCANNED_DIRS: &[&str] = &["src", "bin", "pkgbuild", "rust/crates"];
const SCANNED_ROOT_FILES: &[&str] = &["README.md", "CATALOG.md", "AGENTS.md"];
const SKIPPED_DIRS: &[&str] = &[".git", "target", "temp", "node_modules", ".aibox"];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn collect_files(path: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.is_dir() {
            if !SKIPPED_DIRS.contains(&name) {
                collect_files(&path, files);
            }
        } else if metadata.is_file() {
            files.push(path);
        }
    }
}

#[test]
fn no_personal_home_paths_are_committed() {
    let root = repo_root();
    let mut files = Vec::new();
    for dir in SCANNED_DIRS {
        collect_files(&root.join(dir), &mut files);
    }
    for file in SCANNED_ROOT_FILES {
        let path = root.join(file);
        if path.is_file() {
            files.push(path);
        }
    }
    assert!(!files.is_empty(), "privacy scan found no files to check");

    let home_path =
        Regex::new(r"/home/([A-Za-z0-9_-]+(?:\.[A-Za-z0-9_-]+)*)").expect("valid regex");
    let mac_home_path =
        Regex::new(r"/Users/([A-Za-z0-9_-]+(?:\.[A-Za-z0-9_-]+)*)").expect("valid regex");
    let mut violations = Vec::new();

    for path in files {
        let Ok(text) = fs::read_to_string(&path) else {
            continue; // binaries and unreadable files cannot hold a home path.
        };
        for (index, line) in text.lines().enumerate() {
            for captures in [
                home_path.captures_iter(line),
                mac_home_path.captures_iter(line),
            ] {
                for captured in captures {
                    let segment = &captured[1];
                    if segment.starts_with('.') || ALLOWED_HOME_SEGMENTS.contains(&segment) {
                        continue;
                    }
                    violations.push(format!(
                        "{}:{}: {} (use /home/user or $HOME instead)",
                        path.strip_prefix(&root).unwrap_or(&path).display(),
                        index + 1,
                        captured[0].trim_end_matches(['.', ',', ')', '`']),
                    ));
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "personal home paths found in tracked files:\n{}",
        violations.join("\n")
    );
}
