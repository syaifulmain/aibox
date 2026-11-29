//! Adversarial workspace archive extraction tests.
//!
//! Each case builds a real gzip tarball, runs the generated import script
//! through `bash`, and checks that hostile members never reach the filesystem
//! outside the target workspace.

mod common;

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use aibox_core::backup::{
    import_environment_script, is_safe_archive_member, unsafe_archive_members,
};

struct Harness {
    dir: common::TempDir,
    bin_dir: PathBuf,
}

impl Harness {
    fn new(prefix: &str) -> Self {
        let dir = common::TempDir::new(prefix);
        let bin_dir = dir.path().join("bin");
        fs::create_dir_all(&bin_dir).expect("create stub bin dir");
        let incus = bin_dir.join("incus");
        fs::write(&incus, "#!/bin/sh\nexit 0\n").expect("write incus stub");
        fs::set_permissions(&incus, fs::Permissions::from_mode(0o755)).expect("chmod incus stub");
        Self { dir, bin_dir }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    /// Runs the production import script with `archive` as the workspace tarball.
    fn run_import(&self, archive: &Path, workspace: &Path) -> Output {
        let backup = self.path().join("dummy-instance.tar.gz");
        fs::write(&backup, b"\x1f\x8bnot-used-by-stub").expect("write dummy instance archive");
        let script = import_environment_script(
            &backup.to_string_lossy(),
            "env",
            &workspace.to_string_lossy(),
            &archive.to_string_lossy(),
        );
        let path_var = format!(
            "{}:{}",
            self.bin_dir.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        Command::new("/bin/bash")
            .args(["-c", &script])
            .env("PATH", path_var)
            .output()
            .expect("run import script")
    }
}

fn tar_create(archive: &Path, current_dir: &Path, members: &[&str]) -> Output {
    let mut command = Command::new("tar");
    command.arg("-czPf").arg(archive).arg("-C").arg(current_dir);
    for member in members {
        command.arg(member);
    }
    command.output().expect("run tar")
}

fn assert_tar_ok(output: &Output, what: &str) {
    assert!(
        output.status.success(),
        "{what} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn make_safe_archive(dir: &Path) -> PathBuf {
    let stage = dir.join("stage-safe");
    fs::create_dir_all(stage.join("sub")).expect("create stage");
    fs::write(stage.join("notes.txt"), b"hello-aibox").expect("write notes");
    fs::write(stage.join("sub/nested.txt"), b"nested").expect("write nested");
    symlink("../notes.txt", stage.join("sub/internal-link")).expect("create internal symlink");

    let archive = dir.join("safe-files.tar.gz");
    assert_tar_ok(&tar_create(&archive, &stage, &["."]), "create safe archive");
    archive
}

fn make_dotdot_archive(dir: &Path) -> PathBuf {
    let stage = dir.join("stage-dotdot");
    fs::create_dir_all(stage.join("sub")).expect("create stage");
    fs::write(stage.join("escape.txt"), b"pwned-via-dotdot").expect("write escape source");

    let archive = dir.join("dotdot.tar.gz");
    assert_tar_ok(
        &tar_create(&archive, &stage.join("sub"), &["../escape.txt"]),
        "create dotdot archive",
    );
    archive
}

fn make_absolute_archive(dir: &Path) -> PathBuf {
    let stage = dir.join("stage-absolute");
    fs::create_dir_all(&stage).expect("create stage");
    let victim = stage.join("victim.txt");
    fs::write(&victim, b"keep-me").expect("write absolute victim");

    let archive = dir.join("absolute.tar.gz");
    let victim_str = victim.to_str().expect("utf8 victim path");
    assert_tar_ok(
        &tar_create(&archive, &stage, &[victim_str]),
        "create absolute archive",
    );
    archive
}

fn make_symlink_archive(dir: &Path, name: &str, target: &Path, member: &str) -> PathBuf {
    let stage = dir.join(format!("stage-{name}"));
    fs::create_dir_all(&stage).expect("create stage");
    symlink(target, stage.join(member)).expect("create archived symlink");

    let archive = dir.join(format!("{name}.tar.gz"));
    assert_tar_ok(
        &tar_create(&archive, &stage, &[member]),
        "create symlink archive",
    );
    archive
}

fn make_hardlink_archive(dir: &Path) -> PathBuf {
    let stage = dir.join("stage-hardlink");
    fs::create_dir_all(&stage).expect("create stage");
    fs::write(stage.join("a.txt"), b"hardlink-content").expect("write hardlink source");
    fs::hard_link(stage.join("a.txt"), stage.join("b.txt")).expect("create hard link");

    let archive = dir.join("hardlink.tar.gz");
    assert_tar_ok(
        &tar_create(&archive, &stage, &["a.txt", "b.txt"]),
        "create hardlink archive",
    );
    archive
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn member_name_guard_matches_shell_guard_expectations() {
    let unsafe_names = unsafe_archive_members(&[
        "ok.txt".to_string(),
        "../escape.txt".to_string(),
        "/etc/passwd".to_string(),
        "dir/../../x".to_string(),
    ]);
    assert_eq!(
        unsafe_names,
        vec![
            "../escape.txt".to_string(),
            "/etc/passwd".to_string(),
            "dir/../../x".to_string(),
        ]
    );
    assert!(is_safe_archive_member("./dir/file"));
    assert!(!is_safe_archive_member(".."));
}

#[test]
fn safe_archive_extracts_into_workspace() {
    let harness = Harness::new("archive-safe");
    let archive = make_safe_archive(harness.path());
    let workspace = harness.path().join("work/ws");

    let output = harness.run_import(&archive, &workspace);
    assert!(
        output.status.success(),
        "safe archive must extract: {}",
        stderr(&output)
    );
    assert_eq!(
        fs::read(workspace.join("notes.txt")).expect("read notes"),
        b"hello-aibox"
    );
    assert_eq!(
        fs::read(workspace.join("sub/nested.txt")).expect("read nested"),
        b"nested"
    );
    let link = fs::read_link(workspace.join("sub/internal-link")).expect("read internal link");
    assert_eq!(link, PathBuf::from("../notes.txt"));
    assert_eq!(
        fs::read(workspace.join("sub/internal-link")).expect("follow internal link"),
        b"hello-aibox"
    );
}

#[test]
fn dotdot_member_is_rejected_before_extraction() {
    let harness = Harness::new("archive-dotdot");
    let archive = make_dotdot_archive(harness.path());
    let workspace = harness.path().join("work/ws");
    fs::create_dir_all(workspace.parent().expect("workspace parent")).expect("create work dir");
    let outside = workspace.parent().expect("parent").join("escape.txt");
    fs::write(&outside, b"original").expect("write outside sentinel");

    let output = harness.run_import(&archive, &workspace);
    assert!(!output.status.success(), "dotdot archive must be rejected");
    assert!(
        stderr(&output).contains("Unsafe archive member"),
        "unexpected stderr: {}",
        stderr(&output)
    );
    assert_eq!(
        fs::read(&outside).expect("read outside sentinel"),
        b"original",
        "outside file must never be overwritten"
    );
}

#[test]
fn absolute_member_is_rejected_before_extraction() {
    let harness = Harness::new("archive-absolute");
    let archive = make_absolute_archive(harness.path());
    let victim = harness.path().join("stage-absolute/victim.txt");
    let workspace = harness.path().join("work/ws");

    let output = harness.run_import(&archive, &workspace);
    assert!(
        !output.status.success(),
        "absolute archive must be rejected"
    );
    assert!(
        stderr(&output).contains("Unsafe archive member"),
        "unexpected stderr: {}",
        stderr(&output)
    );
    assert_eq!(
        fs::read(&victim).expect("read absolute victim"),
        b"keep-me",
        "absolute path outside the workspace must stay untouched"
    );
}

#[test]
fn absolute_symlink_target_is_rejected_before_extraction() {
    let harness = Harness::new("archive-symlink-abs");
    let outside = harness.path().join("outside/secret.txt");
    fs::create_dir_all(outside.parent().expect("outside parent")).expect("create outside dir");
    fs::write(&outside, b"do-not-touch").expect("write outside secret");
    let archive = make_symlink_archive(harness.path(), "symlink_abs", &outside, "link");
    let workspace = harness.path().join("work/ws");

    let output = harness.run_import(&archive, &workspace);
    assert!(
        !output.status.success(),
        "absolute symlink archive must be rejected"
    );
    assert!(
        stderr(&output).contains("Unsafe archive link target"),
        "unexpected stderr: {}",
        stderr(&output)
    );
    assert_eq!(
        fs::read(&outside).expect("read outside secret"),
        b"do-not-touch"
    );
    assert!(
        fs::symlink_metadata(workspace.join("link")).is_err(),
        "escaping symlink must be removed from the workspace"
    );
}

#[test]
fn relative_symlink_escaping_workspace_is_rejected_and_removed() {
    let harness = Harness::new("archive-symlink-up");
    let outside = harness.path().join("outside/secret.txt");
    fs::create_dir_all(outside.parent().expect("outside parent")).expect("create outside dir");
    fs::write(&outside, b"do-not-touch").expect("write outside secret");
    let archive = make_symlink_archive(
        harness.path(),
        "symlink_up",
        Path::new("../../outside"),
        "link",
    );
    let workspace = harness.path().join("work/ws");

    let output = harness.run_import(&archive, &workspace);
    assert!(
        !output.status.success(),
        "relative escaping symlink archive must be rejected"
    );
    assert!(
        stderr(&output).contains("Unsafe symlink target"),
        "unexpected stderr: {}",
        stderr(&output)
    );
    assert_eq!(
        fs::read(&outside).expect("read outside secret"),
        b"do-not-touch"
    );
    assert!(
        fs::symlink_metadata(workspace.join("link")).is_err(),
        "escaping symlink must be removed from the workspace"
    );
}

#[test]
fn hardlink_member_extracts_as_regular_files() {
    let harness = Harness::new("archive-hardlink");
    let archive = make_hardlink_archive(harness.path());
    let workspace = harness.path().join("work/ws");

    let output = harness.run_import(&archive, &workspace);
    assert!(
        output.status.success(),
        "safe hardlink archive must extract: {}",
        stderr(&output)
    );
    assert_eq!(
        fs::read(workspace.join("a.txt")).expect("read a.txt"),
        b"hardlink-content"
    );
    assert_eq!(
        fs::read(workspace.join("b.txt")).expect("read b.txt"),
        b"hardlink-content"
    );
}
