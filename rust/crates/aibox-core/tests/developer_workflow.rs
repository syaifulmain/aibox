//! Contracts for the targeted developer workflow scripts.
//!
//! A fake Cargo records arguments so these tests never compile the workspace or
//! invoke coverage tooling. LCOV fixtures stay in a per-test temporary directory.

mod common;

use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use common::TempDir;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .expect("repo root")
        .to_path_buf()
}

fn write_executable(path: &Path, contents: &str) {
    fs::write(path, contents).unwrap_or_else(|err| panic!("write {}: {err}", path.display()));
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
        .unwrap_or_else(|err| panic!("chmod {}: {err}", path.display()));
}

fn fake_cargo(scratch: &TempDir) -> PathBuf {
    let bin = scratch.path().join("bin");
    fs::create_dir_all(&bin).expect("create fake bin");
    let cargo = bin.join("cargo");
    write_executable(
        &cargo,
        r#"#!/bin/sh
set -eu
if [ "${1:-}" = "--version" ]; then
    echo "fake cargo"
    exit 0
fi
if [ "${1:-}" = "nextest" ] && [ "${2:-}" = "--version" ]; then
    [ "${AIBOX_TEST_NEXTEST:-1}" = "1" ]
    exit
fi
printf '%s\n' "$*" >> "$AIBOX_TEST_CARGO_LOG"
"#,
    );
    cargo
}

fn run(script: &Path, scratch: &TempDir, cargo: &Path, args: &[&str], nextest: bool) -> Output {
    let log = scratch.path().join("cargo.log");
    let path = env::join_paths(
        std::iter::once(cargo.parent().expect("fake cargo parent").to_path_buf())
            .chain(env::split_paths(&env::var_os("PATH").unwrap_or_default())),
    )
    .expect("PATH");
    Command::new(script)
        .args(args)
        .env("PATH", path)
        .env("AIBOX_TEST_CARGO_LOG", &log)
        .env("AIBOX_TEST_NEXTEST", if nextest { "1" } else { "0" })
        .output()
        .unwrap_or_else(|err| panic!("run {}: {err}", script.display()))
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "{}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn check_runs_only_the_selected_nextest_target() {
    let scratch = TempDir::new("developer-check");
    let cargo = fake_cargo(&scratch);
    let output = run(
        &repo_root().join("bin/check"),
        &scratch,
        &cargo,
        &["-p", "aibox-core", "--lib", "config::manifest", "--no-lint"],
        true,
    );

    assert_success(&output);
    let log = fs::read_to_string(scratch.path().join("cargo.log")).expect("read cargo log");
    assert!(log.contains("nextest run -p aibox-core --release --locked"));
    assert!(log.contains("--lib -- config::manifest"));
    assert!(!log.contains("--workspace"));
    assert!(stdout(&output).contains("filter config::manifest"));
}

#[test]
fn check_lints_the_touched_crate_and_falls_back_to_cargo_test() {
    let scratch = TempDir::new("developer-check-fallback");
    let cargo = fake_cargo(&scratch);
    let output = run(
        &repo_root().join("bin/check"),
        &scratch,
        &cargo,
        &["-p", "aibox-app", "--test", "translator"],
        false,
    );

    assert_success(&output);
    let log = fs::read_to_string(scratch.path().join("cargo.log")).expect("read cargo log");
    assert!(log.contains("fmt --all --check"));
    assert!(log.contains("clippy -p aibox-app --all-targets"));
    assert!(log.contains("test -p aibox-app --release --locked"));
    assert!(log.contains("--test translator"));
    assert!(!log.contains("nextest run"));
    assert!(!log.contains("--workspace"));
}

#[test]
fn check_rejects_ambiguous_or_missing_targets() {
    let scratch = TempDir::new("developer-check-usage");
    let cargo = fake_cargo(&scratch);
    for args in [
        vec!["-p", "aibox-core"],
        vec!["-p", "aibox-core", "--lib", "--test", "golden"],
        vec!["-p", "other", "--lib"],
    ] {
        let output = run(
            &repo_root().join("bin/check"),
            &scratch,
            &cargo,
            &args,
            true,
        );
        assert_eq!(output.status.code(), Some(2));
    }
}

#[test]
fn ci_restores_caches_before_the_first_build() {
    let workflow =
        fs::read_to_string(repo_root().join(".github/workflows/ci.yml")).expect("read CI workflow");
    let target_cache = workflow
        .find("name: Cache rust target directory")
        .expect("target cache step");
    let tool_cache = workflow
        .find("name: Cache cargo tools")
        .expect("tool cache step");
    let test = workflow.find("name: Run ./bin/test").expect("test step");
    assert!(target_cache < test);
    assert!(tool_cache < test);
    assert!(workflow
        .contains("hashFiles('rust/Cargo.lock') }}-${{ env.ARCHIVE_SNAPSHOT }}-${{ github.sha }}"));
}

fn lcov_fixture(scratch: &TempDir) -> PathBuf {
    let root_path = repo_root();
    let root = root_path.to_string_lossy();
    let report = scratch.path().join("coverage.info");
    let fixture = format!(
        "TN:\nSF:{root}/rust/crates/aibox-core/src/alpha.rs\nDA:2,0\nDA:3,0\nDA:4,1\nLF:3\nLH:1\nend_of_record\n\
         TN:\nSF:{root}/rust/crates/aibox-core/src/beta.rs\nDA:8,1\nDA:9,1\nLF:2\nLH:2\nend_of_record\n\
         TN:\nSF:{root}/rust/crates/aibox-core/tests/ignored.rs\nDA:1,0\nLF:1\nLH:0\nend_of_record\n\
         TN:\nSF:{root}/rust/crates/aibox-app/src/foreign.rs\nDA:1,0\nLF:1\nLH:0\nend_of_record\n"
    );
    fs::write(&report, fixture).expect("write lcov fixture");
    report
}

#[test]
fn coverage_gaps_ranks_package_sources_without_cargo() {
    let scratch = TempDir::new("developer-gaps");
    let cargo = fake_cargo(&scratch);
    write_executable(&cargo, "#!/bin/sh\nexit 99\n");
    let report = lcov_fixture(&scratch);
    let output = run(
        &repo_root().join("bin/coverage"),
        &scratch,
        &cargo,
        &["--gaps", report.to_str().expect("report path"), "--lines"],
        true,
    );

    assert_success(&output);
    let text = stdout(&output);
    let alpha = text
        .lines()
        .find(|line| line.contains("src/alpha.rs"))
        .expect("alpha coverage row");
    let fields: Vec<&str> = alpha.split_whitespace().collect();
    assert_eq!(fields[0], "2");
    assert_eq!(fields[1], "33.33%");
    assert_eq!(fields[3], "2-3");
    assert!(!text.contains("ignored.rs"));
    assert!(!text.contains("foreign.rs"));
    assert!(!text.contains("beta.rs"));
    assert!(text.contains("no rebuild"));
}

#[test]
fn coverage_gaps_honors_limit_and_rejects_empty_reports() {
    let scratch = TempDir::new("developer-gaps-limit");
    let cargo = fake_cargo(&scratch);
    let report = lcov_fixture(&scratch);
    let output = run(
        &repo_root().join("bin/coverage"),
        &scratch,
        &cargo,
        &[
            "--gaps",
            report.to_str().expect("report path"),
            "--limit",
            "1",
        ],
        true,
    );
    assert_success(&output);
    let text = stdout(&output);
    assert!(text.contains("alpha.rs"));
    assert!(!text.contains("beta.rs"));
    assert_eq!(text.matches("rust/crates/aibox-core/src/").count(), 1);

    let empty = scratch.path().join("empty.info");
    fs::write(&empty, "TN:\n").expect("write empty report");
    let output = run(
        &repo_root().join("bin/coverage"),
        &scratch,
        &cargo,
        &["--gaps", empty.to_str().expect("empty path")],
        true,
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("no aibox-core source coverage"));
}
