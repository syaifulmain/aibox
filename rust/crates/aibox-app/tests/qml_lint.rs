//! `qmllint` baseline gate per warning category.
//!
//! The QML still reads `backend`, `theme`, and `translator` as context
//! properties, so every reference to them is an `unqualified` warning that
//! cannot be fixed without migrating the QML to a module URI. Requiring zero
//! warnings would therefore force either a large unrelated migration or a wall
//! of `// qmllint disable` comments.
//!
//! Instead this test records the warning count per category in
//! `tests/qml-lint-baseline.json` and fails only when a category grows or
//! `qmllint` reports an error. A shrinking baseline is accepted and reported.
//!
//! Refresh the baseline after an intentional QML change that adds warnings:
//!
//! ```text
//! UPDATE_QML_LINT_BASELINE=1 cargo test --manifest-path rust/Cargo.toml \
//!   -p aibox-app --release --locked --test qml_lint -- --nocapture
//! ```
//!
//! The binary is looked up from `QML_LINT_BIN`, then `/usr/lib/qt6/bin/qmllint`
//! (Arch's `qt6-declarative`), then `PATH`. When it is missing the test skips
//! unless `AIBOX_REQUIRE_QML_LINT=1`, which the scheduled visual workflow sets.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

const BASELINE_JSON: &str = "tests/qml-lint-baseline.json";
const QML_LINT_CANDIDATES: &[&str] = &["/usr/lib/qt6/bin/qmllint", "/usr/lib/qt6/bin/qmllint6"];

#[derive(Debug, Serialize, Deserialize)]
struct Baseline {
    qmllint_version: String,
    warnings: BTreeMap<String, u32>,
}

fn qml_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../src/qml")
}

fn baseline_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(BASELINE_JSON)
}

fn collect_qml_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
        .map(|entry| entry.expect("dir entry").path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect_qml_files(&path, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("qml") {
            out.push(path);
        }
    }
}

fn resolve_qmllint() -> Option<PathBuf> {
    if let Some(path) = env::var_os("QML_LINT_BIN") {
        return Some(PathBuf::from(path));
    }
    for candidate in QML_LINT_CANDIDATES {
        let path = Path::new(candidate);
        if path.is_file() {
            return Some(path.to_path_buf());
        }
    }
    // Debian-style installs put qmllint on PATH instead of /usr/lib/qt6/bin.
    Command::new("qmllint")
        .arg("--version")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|_| PathBuf::from("qmllint"))
}

fn qmllint_version(binary: &Path) -> String {
    let output = Command::new(binary)
        .arg("--version")
        .output()
        .unwrap_or_else(|e| panic!("run {} --version: {e}", binary.display()));
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines()
        .next()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .unwrap_or("unknown")
        .to_string()
}

/// Extracts `[category]` from a diagnostic line, if present.
fn diagnostic_category(line: &str) -> Option<&str> {
    let start = line.rfind('[')?;
    let rest = line.get(start + 1..)?;
    let category = rest.strip_suffix(']')?;
    if category.is_empty() {
        None
    } else {
        Some(category)
    }
}

struct LintReport {
    errors: Vec<String>,
    warnings: BTreeMap<String, u32>,
}

fn parse_report(stdout: &str, stderr: &str) -> LintReport {
    let mut report = LintReport {
        errors: Vec::new(),
        warnings: BTreeMap::new(),
    };

    for line in stdout.lines().chain(stderr.lines()) {
        if line.starts_with("Error:") {
            report.errors.push(line.to_string());
        } else if line.starts_with("Warning:") {
            let category = diagnostic_category(line).unwrap_or("uncategorized");
            *report.warnings.entry(category.to_string()).or_insert(0) += 1;
        }
    }
    report
}

fn load_baseline() -> Baseline {
    let path = baseline_path();
    let text = fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "read qmllint baseline {}: {e}\n\
             Create it with UPDATE_QML_LINT_BASELINE=1 ... --test qml_lint",
            path.display()
        )
    });
    serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("parse qmllint baseline {}: {e}", path.display()))
}

fn save_baseline(version: &str, warnings: &BTreeMap<String, u32>) -> Result<(), String> {
    let path = baseline_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let baseline = Baseline {
        qmllint_version: version.to_string(),
        warnings: warnings.clone(),
    };
    let mut json =
        serde_json::to_string_pretty(&baseline).map_err(|e| format!("serialize baseline: {e}"))?;
    json.push('\n');
    fs::write(&path, json).map_err(|e| format!("write {}: {e}", path.display()))
}

fn category_total(warnings: &BTreeMap<String, u32>) -> u32 {
    warnings.values().sum()
}

#[test]
fn qmllint_warning_categories_do_not_regress() {
    let Some(binary) = resolve_qmllint() else {
        let message = "qmllint not found (set QML_LINT_BIN or install qt6-declarative)";
        if env::var_os("AIBOX_REQUIRE_QML_LINT").is_some() {
            panic!("{message}; AIBOX_REQUIRE_QML_LINT=1 forbids skipping");
        }
        eprintln!("{message}; skipping the QML lint gate");
        return;
    };

    let root = qml_root();
    let mut files = Vec::new();
    collect_qml_files(&root, &mut files);
    assert!(
        !files.is_empty(),
        "expected QML files under {}",
        root.display()
    );

    let output = Command::new(&binary)
        .arg("-I")
        .arg(&root)
        .args(&files)
        .output()
        .unwrap_or_else(|e| panic!("run {}: {e}", binary.display()));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let report = parse_report(&stdout, &stderr);
    let version = qmllint_version(&binary);

    if !report.errors.is_empty() {
        panic!(
            "qmllint reported {} error(s):\n  {}",
            report.errors.len(),
            report.errors.join("\n  ")
        );
    }
    assert!(
        !report.warnings.is_empty(),
        "qmllint produced no warning categories; the output format changed "
    );

    if env::var("UPDATE_QML_LINT_BASELINE").as_deref() == Ok("1") {
        save_baseline(&version, &report.warnings)
            .unwrap_or_else(|e| panic!("save qmllint baseline: {e}"));
        println!(
            "updated qmllint baseline ({version}, {} warnings, {} categories)",
            category_total(&report.warnings),
            report.warnings.len()
        );
        return;
    }

    let baseline = load_baseline();
    let mut regressions = Vec::new();
    for (category, actual) in &report.warnings {
        let allowed = baseline.warnings.get(category).copied().unwrap_or(0);
        if *actual > allowed {
            regressions.push(format!(
                "{category}: {actual} > baseline {allowed} (+{})",
                *actual - allowed
            ));
        }
    }
    for (category, allowed) in &baseline.warnings {
        if !report.warnings.contains_key(category) {
            println!("qmllint category '{category}' dropped from {allowed} to 0");
        }
    }

    if !regressions.is_empty() {
        let version_note = if baseline.qmllint_version == version {
            String::new()
        } else {
            format!(
                "\nBaseline was recorded with {}; this run used {version}. \
                 If the tool version changed, review the counts before refreshing.",
                baseline.qmllint_version
            )
        };
        panic!(
            "qmllint warning regressions:\n  {}{}\n\
             Refresh with UPDATE_QML_LINT_BASELINE=1 ... --test qml_lint after reviewing the new warnings.",
            regressions.join("\n  "),
            version_note
        );
    }

    let total = category_total(&report.warnings);
    if total < category_total(&baseline.warnings) {
        println!(
            "qmllint warnings improved: {total} now vs {} in the baseline",
            category_total(&baseline.warnings)
        );
    } else {
        println!(
            "qmllint baseline ok: {total} warnings in {} categories ({version})",
            report.warnings.len()
        );
    }
}

#[test]
fn diagnostic_categories_parse_from_qmllint_output() {
    let report = parse_report(
        "Warning: /tmp/Main.qml:4:9: Unqualified access [unqualified]\n\
         Error: /tmp/Main.qml:9:1: Syntax error [syntax]\n",
        "Info: /tmp/Main.qml:1:1: Unused import [unused-imports]\n",
    );
    assert_eq!(report.errors.len(), 1);
    assert!(report.errors[0].contains("Syntax error"));
    assert_eq!(report.warnings.get("unqualified"), Some(&1));
    assert_eq!(report.warnings.len(), 1);
    assert_eq!(diagnostic_category("Warning: no category suffix"), None);
}
