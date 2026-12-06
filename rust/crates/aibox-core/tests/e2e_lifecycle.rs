//! End-to-end lifecycle tests against a stateful fake `incus`.
//!
//! The production script builders are executed with `/bin/bash -c` exactly like
//! `Engine::run_script_blocking`, but every external program they call resolves
//! to a stub on `PATH`. Any unhandled `incus` subcommand exits 99, so a gap in
//! the fake fails the test instead of passing silently.

mod common;
mod support;

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use aibox_core::backup::scripts::{export_environment_script, import_environment_script};
use aibox_core::provision::clone::{build_clone_environment_script, CloneScriptSpec};
use aibox_core::provision::create::{
    build_create_environment_script, CreateScriptSpec, DisplayBridgeSetup,
};
use aibox_core::provision::lifecycle::{
    build_start_environment_script, build_stop_environment_script,
};
use aibox_core::provision::ResourceQuotasSpec;
use aibox_core::snapshot::workspace::workspace_snapshot_dir;
use aibox_core::snapshot::{
    create_snapshot_script, delete_snapshot_script, restore_snapshot_script,
    wipe_environment_script,
};

use support::fake_incus::FakeIncus;

fn default_quotas() -> ResourceQuotasSpec<'static> {
    ResourceQuotasSpec {
        cpu_cores: 4,
        ram_limit_spec: "6GiB",
        disk_quota_spec: "35GiB",
        process_limit: "512",
        io_limit: "200MB",
        swap_limit: "Off",
    }
}

fn build_create_script(fake: &FakeIncus, name: &str, workspace: &Path) -> String {
    let workspace_text = workspace.to_string_lossy().to_string();
    let cache_text = fake
        .root()
        .join("os-images/aibox-archlinux")
        .to_string_lossy()
        .to_string();
    build_create_environment_script(&CreateScriptSpec {
        environment_name: name,
        local_alias: "aibox-archlinux",
        remote_image: "images:archlinux",
        host_workspace_path: &workspace_text,
        host_environment_root: &workspace_text,
        container_workspace_path: "/home/workspace",
        cache_base_path: &cache_text,
        profile_flags: "-p default -p ai-gui",
        quotas: default_quotas(),
        has_x11: false,
        is_vm: false,
        display_bridge: DisplayBridgeSetup::SessionBridge(""),
        user_setup_snippet: "",
        tool_packs: &[],
    })
}

/// Network knobs for a clone scenario.
struct CloneNetwork<'a> {
    mode: &'a str,
    allowlist: &'a str,
    resolved_cidrs: &'a [String],
}

fn build_clone_script(
    source: &str,
    destination: &str,
    host_workspace: &Path,
    source_workspace: &Path,
    network: &CloneNetwork<'_>,
    should_start_after: bool,
) -> String {
    let host_workspace_text = host_workspace.to_string_lossy().to_string();
    let source_workspace_text = source_workspace.to_string_lossy().to_string();
    build_clone_environment_script(&CloneScriptSpec {
        source_name: source,
        new_name: destination,
        host_workspace_path: &host_workspace_text,
        host_environment_root: &host_workspace_text,
        container_workspace_path: "/home/workspace",
        source_workspace_path: &source_workspace_text,
        quotas: ResourceQuotasSpec {
            cpu_cores: 4,
            ram_limit_spec: "8GiB",
            disk_quota_spec: "40GiB",
            process_limit: "1024",
            io_limit: "100MB",
            swap_limit: "Off",
        },
        should_start_after,
        network_mode: network.mode,
        network_allowlist: network.allowlist,
        resolved_cidrs: network.resolved_cidrs,
        is_vm: false,
    })
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent directory");
    }
    fs::write(path, content).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
}

fn read_file(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn stdout_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn stderr_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

fn assert_success(fake: &FakeIncus, script: &str) -> Output {
    let output = fake.run_script(script);
    assert!(
        output.status.success(),
        "script failed (status {:?})\nstdout:\n{}\nstderr:\n{}\nincus log:\n{}\nbtrfs log:\n{}",
        output.status.code(),
        stdout_text(&output),
        stderr_text(&output),
        fake.log(),
        fake.btrfs_log()
    );
    output
}

fn assert_failure(fake: &FakeIncus, script: &str) -> Output {
    let output = fake.run_script(script);
    assert!(
        !output.status.success(),
        "script unexpectedly succeeded\nstdout:\n{}\nstderr:\n{}\nincus log:\n{}",
        stdout_text(&output),
        stderr_text(&output),
        fake.log()
    );
    output
}

/// Asserts every needle occurs in the incus log, strictly in the given order.
fn assert_log_order(fake: &FakeIncus, needles: &[&str]) {
    let log = fake.log();
    let mut cursor = 0;
    for needle in needles {
        let found = log[cursor..].find(needle).unwrap_or_else(|| {
            panic!("missing {needle:?} after byte {cursor} in incus log:\n{log}")
        });
        cursor += found + needle.len();
    }
}

fn assert_gzip_tar(path: &Path) {
    let bytes = fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    assert!(
        bytes.len() > 2 && bytes[0] == 0x1f && bytes[1] == 0x8b,
        "{} is not a gzip archive",
        path.display()
    );
    let output = Command::new("tar")
        .arg("-tzf")
        .arg(path)
        .output()
        .expect("run tar -tzf");
    assert!(
        output.status.success(),
        "{} is not a readable gzip tar: {}",
        path.display(),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn tar_listing(path: &Path) -> String {
    let output = Command::new("tar")
        .arg("-tzf")
        .arg(path)
        .output()
        .expect("run tar -tzf");
    assert!(
        output.status.success(),
        "cannot list {}: {}",
        path.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).to_string()
}

#[test]
fn create_environment_launches_with_quotas_and_workspace() {
    let fake = FakeIncus::new();
    let workspace = fake.workspace_base().join("dev-box");
    let script = build_create_script(&fake, "dev-box", &workspace);

    let output = assert_success(&fake, &script);
    assert!(stdout_text(&output).contains("@@STAGE:100:Environment ready!"));
    assert!(workspace.is_dir(), "workspace should have been created");
    assert_eq!(fake.instance_status("dev-box").as_deref(), Some("RUNNING"));

    let config = fake.instance_config("dev-box");
    assert!(config.contains("limits.cpu=4"), "config: {config}");
    assert!(config.contains("limits.memory=6GiB"), "config: {config}");
    assert!(config.contains("limits.processes=512"), "config: {config}");
    assert!(
        config.contains("limits.memory.swap=false"),
        "config: {config}"
    );

    let root = fake
        .instance_device("dev-box", "root")
        .expect("root device");
    assert!(root.contains("size=35GiB"), "root device: {root}");
    assert!(root.contains("limits.read=200MB"), "root device: {root}");
    assert!(root.contains("limits.write=200MB"), "root device: {root}");

    let workspace_device = fake
        .instance_device("dev-box", "workspace")
        .expect("workspace device");
    let workspace_source = format!("source={}", workspace.display());
    assert!(
        workspace_device.contains(&workspace_source),
        "workspace device: {workspace_device}"
    );
    assert!(
        workspace_device.contains("path=/home/workspace"),
        "workspace device: {workspace_device}"
    );
    assert!(
        workspace_device.contains("shift=true"),
        "workspace device: {workspace_device}"
    );

    assert_log_order(
        &fake,
        &[
            "image copy images:archlinux local: --alias aibox-archlinux --auto-update",
            "launch aibox-archlinux dev-box -s default -p default -p ai-gui -c limits.cpu=4",
            "config device add dev-box workspace disk",
            "exec dev-box",
        ],
    );
    assert!(!stderr_text(&output).contains("[rollback]"));
    assert!(!fake.log().contains("delete dev-box --force"));
}

#[test]
fn create_environment_rolls_back_workspace_when_launch_fails() {
    let fake = FakeIncus::new();
    let workspace = fake.workspace_base().join("dev-box");
    fake.set_fail_on("launch");
    let script = build_create_script(&fake, "dev-box", &workspace);

    let output = assert_failure(&fake, &script);
    assert!(!fake.instance_exists("dev-box"));
    assert!(!workspace.exists(), "new workspace must be rolled back");

    let stderr = stderr_text(&output);
    assert!(stderr.contains("[rollback]"), "stderr: {stderr}");
    assert!(stderr.contains("Removed workspace"), "stderr: {stderr}");
    // This stub fails before `incus launch` creates anything, so there is
    // nothing to delete and no ACL was created; rollback stays symmetric
    // instead of touching more state. The partial-launch case (create succeeds,
    // start fails) is covered by the dedicated test below.
    assert!(!fake.log().contains("delete dev-box --force"));
    assert!(!fake.acl_exists("aibox-dev-box"));
}

#[test]
fn create_environment_rolls_back_instance_and_workspace_on_device_failure() {
    let fake = FakeIncus::new();
    let workspace = fake.workspace_base().join("dev-box");
    fake.set_fail_on("config.device.add");
    let script = build_create_script(&fake, "dev-box", &workspace);

    let output = assert_failure(&fake, &script);
    assert!(
        !fake.instance_exists("dev-box"),
        "instance must be rolled back"
    );
    assert!(!workspace.exists(), "workspace must be rolled back");

    let stderr = stderr_text(&output);
    assert!(stderr.contains("[rollback]"), "stderr: {stderr}");
    assert!(stderr.contains("Removed instance"), "stderr: {stderr}");

    let log = fake.log();
    assert!(log.contains("delete dev-box --force"), "log: {log}");
    assert!(
        log.contains("network acl delete aibox-dev-box"),
        "log: {log}"
    );
    assert!(
        log.contains("network acl delete aibox-log-dev-box"),
        "log: {log}"
    );
}

#[test]
fn create_environment_cleans_instance_and_acls_after_partial_launch() {
    let fake = FakeIncus::new();
    let workspace = fake.workspace_base().join("dev-box");
    // Network allowlist setup creates these ACLs after a successful launch, so
    // seed them to prove a partial launch rolls both of them back too.
    assert_success(&fake, "incus network acl create aibox-dev-box");
    assert_success(&fake, "incus network acl create aibox-log-dev-box");
    // The stub creates the instance first and only then reports the failure,
    // which is what a start-time error (KVM, storage, quota) looks like.
    fake.set_fail_after("launch");
    let script = build_create_script(&fake, "dev-box", &workspace);

    let output = assert_failure(&fake, &script);
    assert!(
        !fake.instance_exists("dev-box"),
        "partially launched instance must be rolled back"
    );
    assert!(
        !fake.acl_exists("aibox-dev-box"),
        "instance ACL must be rolled back"
    );
    assert!(
        !fake.acl_exists("aibox-log-dev-box"),
        "log ACL must be rolled back"
    );
    assert!(!workspace.exists(), "workspace must be rolled back");

    let stderr = stderr_text(&output);
    assert!(stderr.contains("[rollback]"), "stderr: {stderr}");
    assert!(stderr.contains("Removed instance"), "stderr: {stderr}");
    let log = fake.log();
    assert!(log.contains("delete dev-box --force"), "log: {log}");
    assert!(
        log.contains("network acl delete aibox-dev-box"),
        "log: {log}"
    );
    assert!(
        log.contains("network acl delete aibox-log-dev-box"),
        "log: {log}"
    );
}

#[test]
fn create_environment_preserves_an_instance_that_existed_before_launch() {
    let fake = FakeIncus::new();
    fake.seed_running_container("dev-box");
    let workspace = fake.workspace_base().join("dev-box");
    let script = build_create_script(&fake, "dev-box", &workspace);

    // `incus launch` fails because the name is taken, but rollback must not
    // delete a pre-existing instance that this run did not create.
    let output = assert_failure(&fake, &script);
    assert!(
        fake.instance_exists("dev-box"),
        "pre-existing instance must survive a failed create"
    );
    assert_eq!(fake.instance_status("dev-box").as_deref(), Some("RUNNING"));
    assert!(
        !workspace.exists(),
        "new workspace must still be rolled back"
    );

    let stderr = stderr_text(&output);
    assert!(stderr.contains("[rollback]"), "stderr: {stderr}");
    assert!(!stderr.contains("Removed instance"), "stderr: {stderr}");
    assert!(!fake.log().contains("delete dev-box --force"));
}

#[test]
fn clone_environment_copies_instance_quotas_and_network_modes() {
    let fake = FakeIncus::new();
    fake.seed_running_container("source-tpl");
    let source_workspace = fake.workspace_base().join("source-tpl");
    write_file(&source_workspace.join("notes.txt"), "source data");

    let allow_workspace = fake.workspace_base().join("clone-allow");
    let cidrs = vec!["1.1.1.1/32".to_string()];
    let script = build_clone_script(
        "source-tpl",
        "clone-allow",
        &allow_workspace,
        &source_workspace,
        &CloneNetwork {
            mode: "allowlist",
            allowlist: "1.1.1.1",
            resolved_cidrs: &cidrs,
        },
        true,
    );
    assert_success(&fake, &script);

    assert_eq!(
        read_file(&allow_workspace.join("notes.txt")),
        "source data",
        "cloned workspace must be isolated from the source"
    );
    assert!(fake.instance_exists("clone-allow"));
    assert_eq!(
        fake.instance_status("clone-allow").as_deref(),
        Some("RUNNING")
    );

    let config = fake.instance_config("clone-allow");
    assert!(config.contains("limits.cpu=4"), "config: {config}");
    assert!(config.contains("limits.memory=8GiB"), "config: {config}");
    assert!(config.contains("limits.processes=1024"), "config: {config}");
    assert!(
        config.contains("limits.memory.swap=false"),
        "config: {config}"
    );
    assert!(
        config.contains("user.aibox.netmode=allowlist"),
        "config: {config}"
    );
    assert!(
        config.contains("user.aibox.netallow=1.1.1.1"),
        "config: {config}"
    );

    let root = fake
        .instance_device("clone-allow", "root")
        .expect("cloned root device");
    assert!(root.contains("size=40GiB"), "root device: {root}");
    assert!(root.contains("limits.read=100MB"), "root device: {root}");
    assert!(root.contains("limits.write=100MB"), "root device: {root}");

    let log = fake.log();
    assert!(
        log.contains("copy source-tpl clone-allow --instance-only --stateless"),
        "log: {log}"
    );
    assert!(
        log.contains("config device add clone-allow workspace disk"),
        "log: {log}"
    );
    assert!(
        log.contains(
            "config device override clone-allow eth0 \
             security.acls=aibox-clone-allow security.acls.default.egress.action=drop"
        ),
        "log: {log}"
    );
    assert!(fake.acl_exists("aibox-clone-allow"));
    assert!(
        fake.acl_rules("aibox-clone-allow")
            .contains("destination=1.1.1.1/32"),
        "rules: {}",
        fake.acl_rules("aibox-clone-allow")
    );
    let source_snapshot = format!(
        "subvolume snapshot {} {}",
        source_workspace.display(),
        allow_workspace.display()
    );
    assert!(
        fake.btrfs_log().contains(&source_snapshot),
        "btrfs log: {}",
        fake.btrfs_log()
    );

    let offline_workspace = fake.workspace_base().join("clone-offline");
    let script = build_clone_script(
        "source-tpl",
        "clone-offline",
        &offline_workspace,
        &source_workspace,
        &CloneNetwork {
            mode: "offline",
            allowlist: "",
            resolved_cidrs: &[],
        },
        false,
    );
    assert_success(&fake, &script);
    assert!(fake.instance_exists("clone-offline"));
    assert_eq!(
        fake.instance_status("clone-offline").as_deref(),
        Some("STOPPED")
    );
    let eth0 = fake
        .instance_device("clone-offline", "eth0")
        .expect("offline eth0 device");
    assert!(eth0.contains("type=none"), "eth0: {eth0}");
    assert!(
        fake.log()
            .contains("config device add clone-offline eth0 none"),
        "log: {}",
        fake.log()
    );
}

#[test]
fn snapshot_create_restore_delete_lifecycle() {
    let fake = FakeIncus::new();
    fake.seed_running_container("dev-box");
    let workspace = fake.workspace_base().join("dev-box");
    write_file(&workspace.join("notes.txt"), "clean");
    let workspace_text = workspace.to_string_lossy().to_string();
    let snap_dir = workspace_snapshot_dir(&workspace_text, "dev-box");

    assert_success(
        &fake,
        &build_start_environment_script("dev-box", "", "", ""),
    );
    assert_eq!(fake.instance_status("dev-box").as_deref(), Some("RUNNING"));

    assert_success(
        &fake,
        &create_snapshot_script("dev-box", "snap-a", &workspace_text, true),
    );
    assert!(fake.snapshot_exists("dev-box", "snap-a"));
    assert_eq!(
        read_file(&Path::new(&snap_dir).join("snap-a/notes.txt")),
        "clean"
    );

    write_file(&workspace.join("notes.txt"), "broken");
    assert_success(
        &fake,
        &build_stop_environment_script("dev-box", false, "", ""),
    );
    assert_eq!(fake.instance_status("dev-box").as_deref(), Some("STOPPED"));

    assert_success(
        &fake,
        &restore_snapshot_script(
            "dev-box",
            "snap-a",
            &workspace_text,
            "both",
            true,
            1_700_000_123,
        ),
    );
    assert_eq!(read_file(&workspace.join("notes.txt")), "clean");
    assert_eq!(
        fake.instance_status("dev-box").as_deref(),
        Some("STOPPED"),
        "restore must not start the environment on its own"
    );

    let safety_snapshot = Path::new(&snap_dir).join("pre-restore-1700000123/notes.txt");
    assert!(
        safety_snapshot.is_file(),
        "restore must take a safety snapshot before swapping the workspace"
    );
    assert_eq!(read_file(&safety_snapshot), "broken");

    let btrfs_log = fake.btrfs_log();
    let safety_at = btrfs_log
        .find(&format!("{snap_dir}/pre-restore-1700000123"))
        .expect("safety snapshot command");
    let swap_at = btrfs_log
        .find(&format!("{snap_dir}/snap-a {}", workspace.display()))
        .or_else(|| {
            btrfs_log.find(&format!(
                "{snap_dir}/snap-a {}.restore-tmp",
                workspace.display()
            ))
        })
        .expect("restore swap command");
    assert!(
        safety_at < swap_at,
        "safety snapshot must be taken before the swap:\n{btrfs_log}"
    );

    assert_success(
        &fake,
        &build_start_environment_script("dev-box", "", "", ""),
    );
    assert_eq!(fake.instance_status("dev-box").as_deref(), Some("RUNNING"));

    assert_log_order(
        &fake,
        &[
            "start dev-box",
            "snapshot create dev-box snap-a",
            "stop dev-box",
            "snapshot restore dev-box snap-a",
            "start dev-box",
        ],
    );

    assert_success(
        &fake,
        &delete_snapshot_script("dev-box", "snap-a", &workspace_text, true, true),
    );
    assert!(!fake.snapshot_exists("dev-box", "snap-a"));
    assert!(!Path::new(&snap_dir).join("snap-a").exists());
}

#[test]
fn export_import_roundtrip_moves_real_archives() {
    let fake = FakeIncus::new();
    fake.seed_running_container("backup-src");
    let workspace = fake.workspace_base().join("backup-src");
    write_file(&workspace.join("project.txt"), "hello backup");

    let workspace_text = workspace.to_string_lossy().to_string();
    let backup = fake.backups_dir().join("backup-src.tar.gz");
    let workspace_archive = fake.backups_dir().join("backup-src-workspace.tar.gz");
    let backup_text = backup.to_string_lossy().to_string();
    let archive_text = workspace_archive.to_string_lossy().to_string();

    assert_success(
        &fake,
        &export_environment_script("backup-src", &backup_text, &workspace_text, &archive_text),
    );
    assert!(
        fake.instance_exists("backup-src"),
        "export must keep the source"
    );
    assert_gzip_tar(&backup);
    assert_gzip_tar(&workspace_archive);
    assert!(
        tar_listing(&workspace_archive).contains("project.txt"),
        "workspace archive must contain the project files"
    );

    let restored_workspace = fake.workspace_base().join("restored-box");
    let restored_text = restored_workspace.to_string_lossy().to_string();
    assert_success(
        &fake,
        &import_environment_script(&backup_text, "restored-box", &restored_text, &archive_text),
    );
    assert!(fake.instance_exists("restored-box"));
    assert_eq!(
        fake.instance_status("restored-box").as_deref(),
        Some("STOPPED")
    );
    assert_eq!(
        read_file(&restored_workspace.join("project.txt")),
        "hello backup"
    );
    let log = fake.log();
    assert!(
        log.contains(&format!("import {backup_text} restored-box")),
        "log: {log}"
    );
    assert!(
        log.contains(&format!(
            "config device add restored-box workspace disk source={restored_text} path=/home/workspace"
        )),
        "log: {log}"
    );
}

#[test]
fn wipe_removes_instance_and_only_requested_workspace() {
    let fake = FakeIncus::new();

    // Wipe without workspace files keeps the directory, its snapshots, session
    // state, secrets, and every backup archive.
    fake.seed_running_container("wipe-box");
    let workspace = fake.workspace_base().join("wipe-box");
    write_file(&workspace.join("data.txt"), "keep");
    let workspace_text = workspace.to_string_lossy().to_string();
    let snap_dir = workspace_snapshot_dir(&workspace_text, "wipe-box");
    write_file(&Path::new(&snap_dir).join("snap-old/data.txt"), "old");
    let sessions = fake.state_dir().join("sessions/wipe-box");
    write_file(&sessions.join("session.txt"), "session");
    let secrets = fake.state_dir().join("secrets/wipe-box.json");
    write_file(&secrets, "{}");
    let backup = fake.backups_dir().join("keep.tar.gz");
    write_file(&backup, "backup archive");

    assert_success(
        &fake,
        &wipe_environment_script(
            "wipe-box",
            &workspace_text,
            false,
            &sessions.to_string_lossy(),
            &secrets.to_string_lossy(),
        ),
    );
    assert!(!fake.instance_exists("wipe-box"));
    assert!(
        workspace.is_dir(),
        "workspace must survive when not requested"
    );
    assert!(Path::new(&snap_dir).is_dir());
    assert!(backup.is_file(), "backup archives must never be touched");
    // Session state and instance secrets belong to the deleted instance, so
    // they are removed even when workspace files are kept.
    assert!(!sessions.exists());
    assert!(!secrets.exists());

    // Wipe with workspace files removes the workspace, its snapshots, session
    // state, and instance secrets, but still keeps backup archives.
    fake.seed_running_container("wipe-all");
    let workspace = fake.workspace_base().join("wipe-all");
    write_file(&workspace.join("data.txt"), "remove");
    let workspace_text = workspace.to_string_lossy().to_string();
    let snap_dir = workspace_snapshot_dir(&workspace_text, "wipe-all");
    write_file(&Path::new(&snap_dir).join("snap-old/data.txt"), "old");
    let sessions = fake.state_dir().join("sessions/wipe-all");
    write_file(&sessions.join("session.txt"), "session");
    let secrets = fake.state_dir().join("secrets/wipe-all.json");
    write_file(&secrets, "{}");

    assert_success(
        &fake,
        &wipe_environment_script(
            "wipe-all",
            &workspace_text,
            true,
            &sessions.to_string_lossy(),
            &secrets.to_string_lossy(),
        ),
    );
    assert!(!fake.instance_exists("wipe-all"));
    assert!(!workspace.exists(), "workspace must be removed on request");
    assert!(!Path::new(&snap_dir).exists());
    assert!(!sessions.exists());
    assert!(!secrets.exists());
    assert!(backup.is_file(), "backup archives must never be touched");

    let log = fake.log();
    assert!(log.contains("delete wipe-box --force"), "log: {log}");
    assert!(
        log.contains("network acl delete aibox-wipe-box"),
        "log: {log}"
    );
    assert!(log.contains("delete wipe-all --force"), "log: {log}");
}

#[test]
fn fake_incus_rejects_unknown_subcommands() {
    let fake = FakeIncus::new();
    let output = fake.run_script("incus definitely-not-a-command");
    assert_eq!(output.status.code(), Some(99));
    assert!(
        stderr_text(&output).contains("unhandled: definitely-not-a-command"),
        "stderr: {}",
        stderr_text(&output)
    );

    // A lifecycle script that reaches a gap must fail instead of continuing.
    let output = fake.run_script("set -e\nincus definitely-not-a-command\necho SHOULD_NOT_PRINT");
    assert!(!output.status.success());
    assert!(!stdout_text(&output).contains("SHOULD_NOT_PRINT"));
}
