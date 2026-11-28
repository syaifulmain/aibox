//! Parses every generated shell script with `bash -n`.
//!
//! Golden replay only compares script text, so a quoting regression that ships
//! with a refreshed fixture would still pass. Scripts are executed through
//! `/bin/bash -c` (`Engine::run_script_blocking`), so they are parsed with
//! `bash -n`, not `sh -n`.

mod common;

use std::fs;
use std::path::Path;
use std::process::Command;

use aibox_core::task::runner::{build_detached_launch_command, build_task_script_wrapper};
use serde_json::Value;

use common::TempDir;

/// Golden `fn` suffixes whose `out` value is shell source.
const SCRIPT_FN_MARKERS: &[&str] = &["Script", "Snippet", "ScriptText"];
/// Guards against silently checking nothing if fixture collection breaks.
const MIN_CHECKED_SCRIPTS: usize = 20;

struct ScriptCase {
    fn_name: String,
    case_name: String,
    location: String,
    source: String,
}

impl ScriptCase {
    fn is_full_script(&self) -> bool {
        is_full_script(&self.source)
    }

    fn label(&self) -> String {
        format!(
            "{} (case '{}', {})",
            self.fn_name, self.case_name, self.location
        )
    }
}

fn is_script_fn(fn_name: &str) -> bool {
    SCRIPT_FN_MARKERS
        .iter()
        .any(|marker| fn_name.ends_with(marker))
}

fn is_full_script(source: &str) -> bool {
    source.contains("set -euo pipefail") || source.trim_start().starts_with("#!")
}

/// Fragments are statement lists, not standalone programs. Wrapping them in a
/// function keeps `return`, `exit`, and stray `local` usage parseable.
fn wrap_for_bash_syntax(source: &str) -> String {
    if is_full_script(source) {
        source.to_string()
    } else {
        format!("aibox_fragment() {{\n{source}\n}}\n")
    }
}

fn check_bash_source(dir: &Path, file_name: &str, source: &str) -> Result<(), String> {
    let path = dir.join(file_name);
    fs::write(&path, source).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
    // `LC_ALL=C` keeps diagnostics in English so assertions stay locale-stable.
    let output = Command::new("bash")
        .arg("-n")
        .arg(&path)
        .env("LC_ALL", "C")
        .output()
        .expect("run bash -n");
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr)
            .trim_end()
            .to_string())
    }
}

fn check_bash_syntax(dir: &Path, file_name: &str, source: &str) -> Result<(), String> {
    check_bash_source(dir, file_name, &wrap_for_bash_syntax(source))
}

fn check_bash_command_line(command: &str) -> Result<(), String> {
    let output = Command::new("bash")
        .arg("-n")
        .arg("-c")
        .arg(command)
        .env("LC_ALL", "C")
        .output()
        .expect("run bash -n -c");
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr)
            .trim_end()
            .to_string())
    }
}

fn collect_golden_script_cases() -> Vec<ScriptCase> {
    let dir = common::golden_dir();
    let mut paths: Vec<_> = fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
        .map(|entry| entry.expect("golden dir entry").path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("jsonl"))
        .collect();
    paths.sort();

    let mut cases = Vec::new();
    for path in paths {
        let contents =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        for (line_index, line) in contents.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let row: Value = serde_json::from_str(line).unwrap_or_else(|e| {
                panic!("{}:{}: invalid JSON: {e}", path.display(), line_index + 1)
            });
            let Some(fn_name) = row["fn"].as_str() else {
                continue;
            };
            if !is_script_fn(fn_name) {
                continue;
            }
            let Some(out) = row["out"].as_str() else {
                continue;
            };
            if out.trim().is_empty() {
                continue;
            }
            cases.push(ScriptCase {
                fn_name: fn_name.to_string(),
                case_name: row["case"].as_str().unwrap_or("").to_string(),
                location: format!("{}:{}", path.display(), line_index + 1),
                source: out.to_string(),
            });
        }
    }
    cases
}

#[test]
fn every_golden_script_parses_under_bash() {
    let temp = TempDir::new("script-syntax");
    let cases = collect_golden_script_cases();
    let mut fragment_count = 0usize;
    let mut failures = Vec::new();

    for (index, case) in cases.iter().enumerate() {
        if case.is_full_script() {
            let file_name = format!("{index:03}-full.sh");
            if let Err(err) = check_bash_syntax(temp.path(), &file_name, &case.source) {
                failures.push(format!("{}\n{err}", case.label()));
            }
        } else {
            fragment_count += 1;
            let file_name = format!("{index:03}-fragment.sh");
            if let Err(err) = check_bash_syntax(temp.path(), &file_name, &case.source) {
                failures.push(format!("{}\n{err}", case.label()));
            }
            // Fragments also get embedded in the detached task script verbatim,
            // where surrounding context differs from the function wrapper.
            let wrapped = build_task_script_wrapper(&case.source, "syntax check");
            let file_name = format!("{index:03}-task-fragment.sh");
            if let Err(err) = check_bash_source(temp.path(), &file_name, &wrapped) {
                failures.push(format!(
                    "{} through build_task_script_wrapper\n{err}",
                    case.label()
                ));
            }
        }
    }

    println!(
        "checked {} generated golden scripts ({fragment_count} fragments)",
        cases.len()
    );
    assert!(
        cases.len() >= MIN_CHECKED_SCRIPTS,
        "expected at least {MIN_CHECKED_SCRIPTS} generated scripts, checked {}",
        cases.len()
    );
    assert!(
        failures.is_empty(),
        "bash -n rejected {} generated script(s):\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}

#[test]
fn task_script_wrapper_parses_for_full_scripts() {
    let temp = TempDir::new("script-syntax-task-wrapper");
    let cases = collect_golden_script_cases();
    let mut checked = 0usize;
    let mut failures = Vec::new();

    for case in cases.iter().filter(|case| case.is_full_script()) {
        let wrapped = build_task_script_wrapper(&case.source, "syntax check");
        let file_name = format!("task-{checked:03}.sh");
        checked += 1;
        if let Err(err) = check_bash_source(temp.path(), &file_name, &wrapped) {
            failures.push(format!(
                "{} through build_task_script_wrapper\n{err}",
                case.label()
            ));
        }
    }

    println!("checked {checked} scripts through build_task_script_wrapper");
    assert!(checked >= MIN_CHECKED_SCRIPTS);
    assert!(
        failures.is_empty(),
        "build_task_script_wrapper output does not parse:\n\n{}",
        failures.join("\n\n")
    );
}

#[test]
fn detached_launch_command_parses_under_bash() {
    // A quote and a space in the state directory prove the launch one-liner
    // survives hostile paths, not just the plain temp path.
    let temp = TempDir::new("script-syntax detached 'quote");
    let command = build_detached_launch_command(&temp.path().join("task.sh"), temp.path());

    if let Err(err) = check_bash_command_line(&command) {
        panic!("build_detached_launch_command output does not parse:\n{command}\n{err}");
    }
    assert!(
        command.starts_with("setsid "),
        "unexpected command: {command}"
    );
    assert!(
        command.contains("task.pid"),
        "unexpected command: {command}"
    );
}

#[test]
fn checker_rejects_broken_scripts() {
    let temp = TempDir::new("script-syntax-negative");

    check_bash_syntax(temp.path(), "valid.sh", "set -euo pipefail\necho ok\n")
        .expect("a valid script must parse");

    let full = check_bash_syntax(
        temp.path(),
        "broken-full.sh",
        "set -euo pipefail\nif then\nfi\n",
    )
    .expect_err("bash -n must reject a broken full script");
    assert!(
        full.contains("syntax error"),
        "unexpected diagnostic for broken full script: {full}"
    );

    let fragment = check_bash_syntax(temp.path(), "broken-fragment.sh", "if then\n")
        .expect_err("bash -n must reject a broken fragment");
    assert!(
        fragment.contains("syntax error"),
        "unexpected diagnostic for broken fragment: {fragment}"
    );

    let wrapped = build_task_script_wrapper("if then\n", "negative case");
    let task = check_bash_source(temp.path(), "broken-task.sh", &wrapped)
        .expect_err("bash -n must reject a broken task wrapper");
    assert!(
        task.contains("syntax error"),
        "unexpected diagnostic for broken task wrapper: {task}"
    );

    let command = check_bash_command_line("setsid 'unterminated")
        .expect_err("bash -n -c must reject an unterminated quote");
    assert!(
        command.contains("unexpected EOF"),
        "unexpected diagnostic for broken command line: {command}"
    );
}
