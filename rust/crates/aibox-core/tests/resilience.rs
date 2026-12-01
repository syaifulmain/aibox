//! Resilience, load, and legacy-state tests for AIBox.
//!
//! Disk-full conditions are simulated with command and writer stubs that return
//! `ENOSPC` at a chosen step: the host disk is never filled and no tmpfs or real
//! Incus/btrfs/desktop session is involved. Detached-task scenarios use real
//! short-lived processes that are always killed and reaped by the test, and
//! performance guards measure thread CPU time (best of N) instead of wall time.

mod common;
mod support;

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use serde_json::{json, Value};

use aibox_core::backup::{
    build_export_steps_with_options, manifest_path_for, read_backup_manifest,
    verify_backup_archive, write_backup_manifest, CompressionCodec,
};
use aibox_core::config::{load_checked, save};
use aibox_core::engine::Engine;
use aibox_core::history::{
    acknowledge_operation_history, history_dir_path, load_operation_history,
    recent_failed_history_count, record_operation_history, RecordOperationParams,
};
use aibox_core::incus::list::{parse_with_now_checked, CounterState, ParseDefaults};
use aibox_core::process::CommandOutput;
use aibox_core::secrets::{
    environment_secrets_dir_path, environment_secrets_store_path, load_secrets_store,
    save_secrets_store, SecretsState,
};
use aibox_core::session::redact_session_log_file;
use aibox_core::snapshot::{create_snapshot_script, restore_snapshot_script};
use aibox_core::task::files::{read_task_meta, read_task_result, task_log_path, task_meta_path};
use aibox_core::task::lock::{is_task_lock_active, release_cli_task_lock};
use aibox_core::task::progress::{evaluate_attach_existing_task, AttachOutcome};
use aibox_core::task::runner::{prepare_shell_task, PrepareShellTaskParams};
use aibox_core::theme::{derive_palette, parse_colors, parse_colors_file, ThemeColors};
use aibox_core::util::paths::atomic_write_with;
use aibox_core::util::perf::best_cpu_average_duration;

use support::cli_harness::EnvGuard;
use support::fake_incus::FakeIncus;
use support::stub_runner::StubRunner;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/legacy");
const POLL_INTERVAL: Duration = Duration::from_millis(10);
const STATE_DEADLINE: Duration = Duration::from_secs(10);
const LOAD_200_CPU_BUDGET: Duration = Duration::from_millis(60);
const HISTORY_10K_CPU_BUDGET: Duration = Duration::from_millis(250);
const DIFF_5K_CPU_BUDGET: Duration = Duration::from_millis(150);

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn write_executable(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create stub parent");
    }
    fs::write(path, body).expect("write stub");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod stub");
}

fn stderr_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn run_with_path(bin_dir: &Path, script: &str) -> Output {
    let path_var = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    Command::new("/bin/bash")
        .args(["-c", script])
        .env("PATH", path_var)
        .output()
        .expect("run script with stub PATH")
}

fn wait_until(deadline: std::time::Instant, mut predicate: impl FnMut() -> bool) -> bool {
    loop {
        if predicate() {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

fn temp_files_in(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".tmp."))
        .collect();
    names.sort();
    names
}

// ---------------------------------------------------------------------------
// A. Disk full / failed I/O
// ---------------------------------------------------------------------------

#[test]
fn enospc_writer_failure_keeps_old_file_and_leaves_no_temp() {
    let dir = common::TempDir::new("enospc-writer");
    let target = dir.path().join("state.json");
    fs::write(&target, b"OLD-BYTES").expect("seed old state");
    let original = fs::read(&target).expect("read old state");

    // A writer stub that fails after consuming bytes reproduces ENOSPC without
    // filling the host disk. `atomic_write_with` must remove its temp file and
    // leave the previous file untouched.
    let result = atomic_write_with(&target, None, |file| {
        file.write_all(b"NEW-BYTES")?;
        Err(io::Error::from_raw_os_error(libc::ENOSPC))
    });
    assert!(result.is_err(), "the ENOSPC writer must fail");
    assert_eq!(
        fs::read(&target).expect("read preserved state"),
        original,
        "a failed write must not replace the old file"
    );
    assert!(
        temp_files_in(dir.path()).is_empty(),
        "failed write left temp files: {:?}",
        temp_files_in(dir.path())
    );

    // No stale anchor or lock was left behind: a later write still succeeds.
    atomic_write_with(&target, None, |file| {
        file.write_all(b"NEW-BYTES")?;
        Ok(true)
    })
    .expect("write after recovery");
    assert_eq!(fs::read(&target).expect("read new state"), b"NEW-BYTES");
}

#[test]
fn export_enospc_stub_never_publishes_a_partial_archive() {
    let dir = common::TempDir::new("enospc-export");
    let bin = dir.path().join("bin");
    fs::create_dir_all(&bin).expect("create stub bin");
    write_executable(
        &bin.join("incus"),
        r#"#!/bin/sh
if [ "$1" = "export" ]; then
    printf 'partial-instance-bytes' > "$3"
    echo "incus: No space left on device" >&2
    exit 1
fi
exit 0
"#,
    );

    let backup = dir.path().join("backups/dev-20261130-120000.tar.gz");
    let workspace_archive = dir
        .path()
        .join("backups/dev-20261130-120000-workspace.tar.gz");
    let workspace = dir.path().join("workspace/dev");
    fs::create_dir_all(backup.parent().expect("backups dir")).expect("create backups");
    fs::create_dir_all(&workspace).expect("create workspace");
    fs::write(workspace.join("notes.txt"), b"keep-me").expect("write workspace file");
    fs::write(&backup, b"complete-instance-bytes").expect("seed valid archive");
    fs::write(&workspace_archive, b"complete-workspace-bytes").expect("seed workspace archive");
    let manifest = write_backup_manifest(
        "dev",
        &text(&backup),
        Some(&text(&workspace_archive)),
        CompressionCodec::Gzip,
        1_795_000_000,
    )
    .expect("write pre-existing manifest");
    assert_eq!(manifest, manifest_path_for(&text(&backup)));
    let old_manifest = fs::read(&manifest).expect("read pre-existing manifest");

    let script = build_export_steps_with_options(
        "dev",
        &text(&backup),
        &text(&workspace),
        &text(&workspace_archive),
        CompressionCodec::Gzip,
        true,
    );
    let output = run_with_path(&bin, &script);
    assert!(!output.status.success(), "ENOSPC export must fail");
    assert!(
        stderr_text(&output).contains("No space left on device"),
        "unexpected stderr: {}",
        stderr_text(&output)
    );

    assert_eq!(
        fs::read(&manifest).expect("read manifest after failure"),
        old_manifest,
        "a partial export must not rewrite the manifest"
    );
    assert_eq!(
        fs::read(workspace.join("notes.txt")).expect("read workspace file"),
        b"keep-me",
        "a failed export must not touch the workspace"
    );
    let published = read_backup_manifest(&text(&backup))
        .expect("manifest parses")
        .expect("old manifest survives");
    assert_eq!(published.env_name, "dev");
    assert!(
        verify_backup_archive(&text(&backup), &text(&workspace_archive)).is_err(),
        "a partial archive with a stale manifest must not verify"
    );
}

#[test]
fn import_enospc_stub_keeps_workspace_and_creates_no_partial_extract() {
    let dir = common::TempDir::new("enospc-import");
    let bin = dir.path().join("bin");
    fs::create_dir_all(&bin).expect("create stub bin");
    write_executable(&bin.join("incus"), "#!/bin/sh\nexit 0\n");
    write_executable(&bin.join("setfacl"), "#!/bin/sh\nexit 0\n");
    let workspace = dir.path().join("workspace/imported");
    let workspace_text = text(&workspace);
    // The guard lists the archive, then `tar -xzf` writes a partial member and
    // reports ENOSPC. Neither listing step extracts anything.
    write_executable(
        &bin.join("tar"),
        &format!(
            r##"#!/bin/sh
printf '%s\n' "$*" >> "{log}"
case "$1" in
    -tPf|-tvPf) exit 0 ;;
    -xzf)
        printf 'partial-member' > "{ws}/partial.txt"
        echo "tar: No space left on device" >&2
        exit 1
        ;;
    *) echo "unexpected tar invocation: $*" >&2; exit 99 ;;
esac
"##,
            log = text(&dir.path().join("tar.log")),
            ws = workspace_text
        ),
    );

    fs::create_dir_all(&workspace).expect("create workspace");
    fs::write(workspace.join("keep.txt"), b"old-workspace").expect("seed workspace");
    let backup = dir.path().join("instance.tar.gz");
    fs::write(&backup, b"\x1f\x8bfake-instance-archive").expect("write instance archive");
    let workspace_archive = dir.path().join("workspace.tar.gz");
    fs::write(&workspace_archive, b"\x1f\x8bfake-workspace-archive")
        .expect("write workspace archive");

    let script = aibox_core::backup::import_environment_script(
        &text(&backup),
        "imported",
        &text(&workspace),
        &text(&workspace_archive),
    );
    let output = run_with_path(&bin, &script);
    assert!(!output.status.success(), "ENOSPC import must fail");
    assert!(
        stderr_text(&output).contains("No space left on device"),
        "unexpected stderr: {}",
        stderr_text(&output)
    );
    assert_eq!(
        fs::read(workspace.join("keep.txt")).expect("read old workspace file"),
        b"old-workspace",
        "import failure must not delete the previous workspace"
    );
    assert!(
        !String::from_utf8_lossy(&output.stdout).contains("Environment import complete."),
        "a partial extraction must not be reported as a completed import"
    );
    let tar_log = fs::read_to_string(dir.path().join("tar.log")).expect("read tar log");
    assert!(
        tar_log.contains("-tPf"),
        "the archive guard must list first"
    );
    assert!(
        tar_log.contains("-tvPf"),
        "the archive guard must check link targets"
    );
}

#[test]
fn snapshot_enospc_stub_stops_before_workspace_snapshot() {
    let dir = common::TempDir::new("enospc-snapshot");
    let bin = dir.path().join("bin");
    fs::create_dir_all(&bin).expect("create stub bin");
    let workspace = dir.path().join("workspace/dev");
    fs::create_dir_all(&workspace).expect("create workspace");
    fs::write(workspace.join("notes.txt"), b"keep-me").expect("write workspace file");
    let snap_root = dir.path().join("snapshots");

    write_executable(
        &bin.join("incus"),
        &format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> "{log}"
if [ "$1" = "snapshot" ] && [ "$2" = "create" ]; then
    echo "incus: No space left on device" >&2
    exit 1
fi
exit 0
"#,
            log = text(&dir.path().join("incus.log"))
        ),
    );
    // Would create a workspace snapshot if the script reached that stage.
    write_executable(
        &bin.join("btrfs"),
        &format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> "{log}"
mkdir -p "$5"
exit 0
"#,
            log = text(&dir.path().join("btrfs.log"))
        ),
    );
    write_executable(&bin.join("stat"), "#!/bin/sh\nif [ \"$1\" = \"-f\" ]; then echo btrfs; exit 0; fi\nif [ \"$1\" = \"-c\" ]; then echo 256; exit 0; fi\nexec /usr/bin/stat \"$@\"\n");

    let script = create_snapshot_script("dev", "snap-full", &text(&workspace), true);
    let output = run_with_path(&bin, &script);
    assert!(!output.status.success(), "ENOSPC snapshot must fail");
    assert!(
        stderr_text(&output).contains("No space left on device"),
        "unexpected stderr: {}",
        stderr_text(&output)
    );
    assert!(
        !snap_root.join("dev/snap-full").exists(),
        "a failed system snapshot must not leave a partial snapshot"
    );
    assert_eq!(
        fs::read(workspace.join("notes.txt")).expect("read workspace file"),
        b"keep-me"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("btrfs.log")).unwrap_or_default(),
        "",
        "the workspace snapshot must not run after a failed system snapshot"
    );
    let incus_log = fs::read_to_string(dir.path().join("incus.log")).expect("read incus log");
    assert!(incus_log.contains("snapshot create dev snap-full"));
}

#[test]
fn workspace_restore_enospc_stub_keeps_workspace_and_no_temp_dirs() {
    let dir = common::TempDir::new("enospc-restore");
    let bin = dir.path().join("bin");
    fs::create_dir_all(&bin).expect("create stub bin");
    let workspace = dir.path().join("workspace/dev");
    fs::create_dir_all(&workspace).expect("create workspace");
    // `workspace_snapshot_dir` uses the workspace's parent, not the workspace.
    let snap_dir = workspace
        .parent()
        .expect("workspace parent")
        .join(".snapshots/dev/snap-full");
    fs::create_dir_all(&snap_dir).expect("create snapshot dir");
    fs::write(snap_dir.join("notes.txt"), b"snapshot-content").expect("write snapshot file");
    fs::write(workspace.join("notes.txt"), b"current-content").expect("write current file");

    write_executable(
        &bin.join("incus"),
        "#!/bin/sh\nif [ \"$1\" = \"info\" ]; then echo 'Status: STOPPED'; fi\nexit 0\n",
    );
    write_executable(&bin.join("stat"), "#!/bin/sh\nif [ \"$1\" = \"-f\" ]; then echo btrfs; exit 0; fi\nif [ \"$1\" = \"-c\" ]; then echo 256; exit 0; fi\nexec /usr/bin/stat \"$@\"\n");
    write_executable(
        &bin.join("btrfs"),
        r#"#!/bin/sh
printf '%s\n' "$*" >> "$FAKE_BTRFS_LOG"
if [ "$1" = "subvolume" ] && [ "$2" = "snapshot" ] && [ "$3" != "-r" ]; then
    echo "btrfs: No space left on device" >&2
    exit 1
fi
exit 0
"#,
    );
    fs::write(dir.path().join("btrfs.log"), "").expect("create btrfs log");

    let script = restore_snapshot_script(
        "dev",
        "snap-full",
        &text(&workspace),
        "workspace",
        false,
        1_795_000_000,
    );
    let mut command = Command::new("/bin/bash");
    let path_var = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let output = command
        .args(["-c", &script])
        .env("PATH", path_var)
        .env("FAKE_BTRFS_LOG", text(&dir.path().join("btrfs.log")))
        .output()
        .expect("run restore script");
    assert!(!output.status.success(), "ENOSPC restore must fail");
    assert!(
        stderr_text(&output).contains("No space left on device"),
        "unexpected stderr: {}",
        stderr_text(&output)
    );
    assert_eq!(
        fs::read(workspace.join("notes.txt")).expect("read current workspace"),
        b"current-content",
        "a failed restore must not damage the live workspace"
    );
    assert!(
        !dir.path().join("workspace/dev.restore-old").exists(),
        "a failed restore must not leave an old-workspace swap"
    );
    assert!(
        !dir.path().join("workspace/dev.restore-tmp").exists(),
        "a failed restore must not leave a partial subvolume"
    );
}

#[test]
fn failed_native_writes_keep_previous_files_byte_identical() {
    let dir = common::TempDir::new("enospc-native-writes");

    // Secrets store: block the parent directory so the read-modify-write cycle
    // fails before it can open a temp file (root-safe, no chmod needed).
    let config = dir.path().join("config");
    let store = config.join("secrets.json");
    fs::create_dir_all(&config).expect("create config dir");
    let old_pair = ("OLD_KEY".to_string(), "fixture-only-old-value".to_string());
    save_secrets_store(&text(&store), std::slice::from_ref(&old_pair), &[], &[])
        .expect("seed secrets store");
    let old_store = fs::read(&store).expect("read secrets store");
    let preserved_config = dir.path().join("config-preserved");
    fs::rename(&config, &preserved_config).expect("move config dir aside");
    fs::write(&config, b"not a directory").expect("plant blocking file");
    let canary = "fixture-only-new-value".to_string();
    let result = save_secrets_store(
        &text(&store),
        &[("NEW_KEY".to_string(), canary.clone())],
        &[],
        &[],
    );
    assert!(result.is_err(), "blocked secrets write must fail");
    assert_eq!(
        fs::read(preserved_config.join("secrets.json")).expect("read preserved store"),
        old_store,
        "failed secrets write must keep the old file byte-identical"
    );
    assert!(
        temp_files_in(&preserved_config).is_empty(),
        "failed secrets write left temp files"
    );
    assert!(!String::from_utf8_lossy(&old_store).contains(&canary));

    // History: rewriting the monthly JSONL and the seen marker both fail while
    // the previous history files remain intact.
    let state = dir.path().join("state");
    let history = history_dir_path(&text(&state));
    fs::create_dir_all(&history).expect("create history dir");
    let old_entry = json!({"id":"20260101-000000-001","description":"old","status":"success"});
    let old_jsonl = format!("{old_entry}\n");
    fs::write(Path::new(&history).join("2026-01.jsonl"), &old_jsonl).expect("seed history");
    fs::write(
        Path::new(&state).join("history-seen"),
        "20260101-000000-001",
    )
    .expect("seed seen marker");
    let preserved_state = dir.path().join("state-preserved");
    fs::rename(&state, &preserved_state).expect("move state dir aside");
    fs::write(&state, b"not a directory").expect("plant state blocker");

    let recorded = record_operation_history(&RecordOperationParams {
        state_dir: &text(&state),
        max_entries: 50,
        description: "failed write",
        env_name: "dev",
        status: "success",
        exit_code: 0,
        started_at_iso: "",
        log_bytes: b"ignored",
        reason: "",
        secret_values: &[],
    });
    assert!(recorded.is_none(), "history write must fail cleanly");
    assert!(acknowledge_operation_history(&text(&state), "newer-id", "").is_none());
    let preserved_history = preserved_state.join("history");
    assert_eq!(
        fs::read(preserved_history.join("2026-01.jsonl")).expect("read preserved history"),
        old_jsonl.as_bytes()
    );
    assert_eq!(
        fs::read_to_string(preserved_state.join("history-seen")).expect("read preserved marker"),
        "20260101-000000-001"
    );
    assert!(temp_files_in(&preserved_history).is_empty());

    // Session redaction: a scan may run, but a failed atomic rewrite keeps the
    // original log bytes and mode.
    let sessions = dir.path().join("sessions");
    fs::create_dir_all(&sessions).expect("create sessions dir");
    let log_path = sessions.join("dev.log");
    fs::write(&log_path, b"token=fixture-canary\n").expect("seed session log");
    fs::set_permissions(&log_path, fs::Permissions::from_mode(0o600)).expect("chmod log");
    let preserved_sessions = dir.path().join("sessions-preserved");
    fs::rename(&sessions, &preserved_sessions).expect("move sessions dir aside");
    fs::write(&sessions, b"not a directory").expect("plant sessions blocker");
    assert!(!redact_session_log_file(
        &text(&log_path),
        &["fixture-canary".to_string()]
    ));
    assert_eq!(
        fs::read(preserved_sessions.join("dev.log")).expect("read preserved log"),
        b"token=fixture-canary\n"
    );
    assert!(temp_files_in(&preserved_sessions).is_empty());
}

// ---------------------------------------------------------------------------
// B. Interruption and restart
// ---------------------------------------------------------------------------

#[test]
fn interrupted_detached_task_reattaches_then_a_new_task_starts() {
    let fake = FakeIncus::new();
    let _guard = EnvGuard::isolate(&fake);
    write_executable(&fake.root().join("bin/notify-send"), "#!/bin/sh\nexit 0\n");
    let state = fake.state_dir();

    let launch = prepare_shell_task(&PrepareShellTaskParams {
        state_dir: &state,
        description: "Creating 'dev'",
        script: "echo '@@STAGE:40:Waiting...'\n/bin/sleep 30\n",
        created_env_name: "dev",
        target_env_name: "dev",
        downloading_os_id: "",
        reason: "",
    })
    .expect("prepare detached task");
    assert!(launch.contains("setsid"));
    fake.run_script(&launch);

    let deadline = std::time::Instant::now() + STATE_DEADLINE;
    assert!(
        wait_until(deadline, || state.join("task.pid").exists()),
        "detached task never wrote task.pid"
    );
    let pid = aibox_core::task::files::read_task_pid(&state);
    assert!(pid > 0, "task.pid has no live pid");
    assert_eq!(is_task_lock_active(&state, false), (true, pid));
    // The wrapper writes task.pid before the script emits its first stage line,
    // so poll until the reattached progress reflects it.
    assert!(
        wait_until(deadline, || {
            matches!(
                evaluate_attach_existing_task(&state, &[], 50),
                AttachOutcome::StillRunning { progress, .. }
                    if progress.task_stage.contains("Waiting")
            )
        }),
        "live detached task never reported the Waiting stage"
    );
    match evaluate_attach_existing_task(&state, &[], 50) {
        AttachOutcome::StillRunning {
            description,
            env_name,
            progress,
            ..
        } => {
            assert_eq!(description, "Creating 'dev'");
            assert_eq!(env_name, "dev");
            assert!(progress.task_stage.contains("Waiting"));
        }
        other => panic!("live detached task did not reattach: {other:?}"),
    }

    // Kill the whole detached session: the sleep child is in the same process
    // group, so no background process survives the scenario.
    unsafe {
        libc::kill(-pid as libc::pid_t, libc::SIGKILL);
    }
    assert!(
        wait_until(deadline, || !is_task_lock_active(&state, false).0),
        "the lock stayed active after the detached task was killed"
    );
    assert!(
        read_task_meta(&state).is_some(),
        "task.meta survived the kill"
    );

    match evaluate_attach_existing_task(&state, &[], 50) {
        AttachOutcome::Finished {
            env_name,
            exit_code,
            has_exit_code,
            ..
        } => {
            assert_eq!(env_name, "dev");
            assert_eq!(exit_code, 1, "a killed task must not report success");
            assert!(!has_exit_code, "a killed task has no @@EXIT marker");
        }
        other => panic!("killed task did not finish on reattach: {other:?}"),
    }
    let result = read_task_result(&state).expect("result.json after recovery");
    assert_eq!(result.exit_code, 1);
    assert_eq!(result.status, "failed");
    assert!(!task_meta_path(&state).exists());
    assert!(!is_task_lock_active(&state, false).0);

    // A brand-new task can start immediately: no stale lock, no stale meta.
    let second = prepare_shell_task(&PrepareShellTaskParams {
        state_dir: &state,
        description: "Restarted task",
        script: "echo '@@STAGE:100:Ready!'",
        created_env_name: "dev",
        target_env_name: "dev",
        downloading_os_id: "",
        reason: "",
    })
    .expect("prepare replacement task");
    fake.run_script(&second);
    assert!(
        wait_until(deadline, || fs::read_to_string(task_log_path(&state))
            .map(|log| log.contains("@@EXIT:0"))
            .unwrap_or(false)),
        "the replacement task never finished"
    );
    assert!(
        wait_until(deadline, || !is_task_lock_active(&state, false).0),
        "the replacement task left a lock behind"
    );
    release_cli_task_lock(&state);
}

#[test]
fn legacy_task_meta_with_missing_fields_does_not_stick_the_lock() {
    let dir = common::TempDir::new("legacy-task-meta");
    let state = dir.path().join("state");
    fs::create_dir_all(&state).expect("create state dir");
    fs::copy(
        Path::new(FIXTURES).join("state/task.meta"),
        task_meta_path(&state),
    )
    .expect("copy legacy task.meta");

    let meta = read_task_meta(&state).expect("legacy task.meta parses");
    assert_eq!(meta.description, "Creating 'legacy'");
    assert_eq!(meta.env_name, "legacy");
    // Missing fields come from serde defaults instead of making the file unusable.
    assert_eq!(meta.target_env_name, "");
    assert_eq!(meta.downloading_os_id, None);
    assert_eq!(meta.reason, None);
    assert_eq!(meta.started_at, "2026-01-02T10:00:00");

    // No task.pid means no live task: the stale meta is consumed once and the
    // lock is free for a new operation.
    match evaluate_attach_existing_task(&state, &[], 50) {
        AttachOutcome::Finished {
            env_name,
            exit_code,
            ..
        } => {
            assert_eq!(env_name, "legacy");
            assert_eq!(
                exit_code, 1,
                "a task without a result must not be a success"
            );
        }
        other => panic!("legacy task.meta did not attach: {other:?}"),
    }
    assert!(!task_meta_path(&state).exists());
    assert!(read_task_result(&state).is_some());
    assert!(!is_task_lock_active(&state, false).0);
}

// ---------------------------------------------------------------------------
// C. Load
// ---------------------------------------------------------------------------

fn build_list_json(count: usize) -> Vec<u8> {
    let environments: Vec<Value> = (0..count)
        .map(|index| {
            json!({
                "name": format!("env-{index:03}"),
                "status": "Stopped",
                "type": "container",
                "profiles": ["default"],
                "config": {},
                "expanded_devices": {},
                "snapshots": []
            })
        })
        .collect();
    serde_json::to_vec(&environments).expect("serialize environment list")
}

#[test]
fn load_200_environments_is_cpu_bounded() {
    let bytes = build_list_json(200);
    let mut state = CounterState::new();
    let mut parse_once = || {
        let envs = parse_with_now_checked(
            &bytes,
            "",
            &mut state,
            0,
            ParseDefaults::default(),
            false,
            1_795_000_000_000,
        )
        .expect("200 environments parse");
        assert_eq!(envs.len(), 200);
        std::hint::black_box(envs);
    };
    parse_once();

    let measured = best_cpu_average_duration(3, 5, parse_once);
    eprintln!("200-environment parse best CPU average: {measured:?}");
    assert!(
        measured < LOAD_200_CPU_BUDGET,
        "200-environment parse took {measured:?}, budget {LOAD_200_CPU_BUDGET:?}"
    );
}

#[test]
fn load_10000_history_entries_is_cpu_bounded() {
    let dir = common::TempDir::new("history-10k");
    let state_dir = text(dir.path());
    let history = history_dir_path(&state_dir);
    fs::create_dir_all(&history).expect("create history dir");
    let mut buffer = String::with_capacity(10_000 * 160);
    for index in 0..10_000 {
        let status = if index % 5 == 0 { "failed" } else { "success" };
        buffer.push_str(&format!(
            "{{\"id\":\"20261130-120000-{index:05}\",\"description\":\"Operation {index}\",\"status\":\"{status}\",\"envName\":\"dev\"}}\n"
        ));
    }
    fs::write(Path::new(&history).join("2026-11.jsonl"), buffer).expect("write history");

    let load_once = || {
        let entries = load_operation_history(&state_dir);
        let failed = recent_failed_history_count(&entries, "");
        assert_eq!(entries.len(), 10_000);
        assert_eq!(failed, 2_000);
        std::hint::black_box((entries, failed));
    };
    load_once();

    let measured = best_cpu_average_duration(3, 3, load_once);
    eprintln!("10k history load + count best CPU average: {measured:?}");
    assert!(
        measured < HISTORY_10K_CPU_BUDGET,
        "10k history load took {measured:?}, budget {HISTORY_10K_CPU_BUDGET:?}"
    );
}

fn rsync_itemize_lines(count: usize) -> String {
    let mut buffer = String::with_capacity(count * 48);
    for index in 0..count {
        buffer.push_str(&format!(">f+++++++++ 12 file-{index:05}.txt\n"));
    }
    buffer
}

#[test]
fn diff_5000_entries_is_capped_and_cpu_bounded() {
    let exact = rsync_itemize_lines(5_000);
    let result = aibox_core::workspace::diff::process_workspace_diff_output("snap", "", &exact);
    assert!(!result.summary.truncated);
    assert_eq!(result.entries.len(), 5_000);
    assert_eq!(result.summary.added_count, 0);
    assert_eq!(result.summary.deleted_count, 5_000);

    // One extra entry must be truncated at the documented cap, not hang.
    let over = rsync_itemize_lines(5_001);
    let capped = aibox_core::workspace::diff::process_workspace_diff_output("snap", "", &over);
    assert!(capped.summary.truncated);
    assert_eq!(capped.entries.len(), 5_000);

    let parse_once = || {
        let parsed = aibox_core::workspace::diff::process_workspace_diff_output("snap", "", &exact);
        assert_eq!(parsed.entries.len(), 5_000);
        std::hint::black_box(parsed);
    };
    parse_once();
    let measured = best_cpu_average_duration(3, 3, parse_once);
    eprintln!("5000-entry diff parse best CPU average: {measured:?}");
    assert!(
        measured < DIFF_5K_CPU_BUDGET,
        "5000-entry diff took {measured:?}, budget {DIFF_5K_CPU_BUDGET:?}"
    );
}

#[test]
fn refresh_200_environments_uses_a_fixed_command_count() {
    let dir = common::TempDir::new("refresh-200");
    let project = dir.path().join("project");
    let aibox_dir = project.join(".aibox");
    fs::create_dir_all(aibox_dir.join("state")).expect("create project state");
    fs::write(
        aibox_dir.join("config.json"),
        json!({"version": 1, "firstRunCompleted": true}).to_string(),
    )
    .expect("write config");
    let mut guard = EnvGuard::capture();
    guard.set(
        "AIBOX_SECRETS_PATH",
        Some(&text(&dir.path().join("secrets.json"))),
    );

    let list_json = String::from_utf8(build_list_json(200)).expect("utf-8 list");
    let rows = vec![
        (
            "incus",
            "list --format=json",
            CommandOutput {
                exit_code: 0,
                std_out: list_json.clone(),
                std_err: String::new(),
            },
        ),
        (
            "incus",
            "image list --format=json",
            CommandOutput {
                exit_code: 0,
                std_out: "[]".to_string(),
                std_err: String::new(),
            },
        ),
        (
            "incus",
            "storage info default --bytes",
            CommandOutput {
                exit_code: 0,
                std_out: "name: default\ndriver: dir\n".to_string(),
                std_err: String::new(),
            },
        ),
        (
            "incus",
            "storage get default size",
            CommandOutput {
                exit_code: 0,
                std_out: "100GiB\n".to_string(),
                std_err: String::new(),
            },
        ),
    ];
    let runner = StubRunner::table(rows);
    let mut engine = Engine::new(Some(&text(&project)), true, &text(dir.path()));
    let first = engine.refresh(&runner).expect("first refresh");
    assert!(first.list_parsed);
    assert_eq!(engine.environments.len(), 200);
    assert_eq!(
        runner.count_calls("incus list"),
        1,
        "a refresh must fetch the list once, not once per environment"
    );
    assert!(
        runner.calls().len() <= 4,
        "unexpected per-environment commands: {:?}",
        runner.calls()
    );

    // An unchanged list is skipped without touching Incus again.
    runner.clear_calls();
    let second = engine.refresh(&runner).expect("second refresh");
    assert!(
        !second.environments_changed,
        "an unchanged list must not produce an environment change"
    );
    assert_eq!(runner.count_calls("incus list"), 1);
    assert_eq!(engine.environments.len(), 200);
    drop(guard);
}

// ---------------------------------------------------------------------------
// D. Legacy state upgrade
// ---------------------------------------------------------------------------

fn fixture(name: &str) -> PathBuf {
    Path::new(FIXTURES).join(name)
}

#[test]
fn legacy_config_fixtures_migrate_load_save_and_reload() {
    for (name, expect_dark, expect_high_contrast, expect_plugin) in [
        ("config-v0.json", false, false, false),
        ("config-v1.json", true, true, true),
    ] {
        let config = load_checked(
            &text(&fixture(name)),
            "/fallback/workspaces",
            "/fallback/os-images",
        )
        .unwrap_or_else(|err| panic!("{name} must load: {err}"));
        assert!(config.first_run_completed, "{name}");
        assert_eq!(config.workspace_base, "/srv/aibox/workspaces", "{name}");
        assert_eq!(config.schema_version, 2, "{name}");
        assert_eq!(config.high_contrast, expect_high_contrast, "{name}");
        assert_eq!(config.theme_mode_override == "dark", expect_dark, "{name}");
        assert_eq!(
            config.extra.contains_key("futurePluginSetting"),
            expect_plugin
        );

        // Save into a scratch path, reload, and confirm a second save is a no-op.
        let dir = common::TempDir::new("legacy-config");
        let saved_path = dir.path().join("config.json");
        save(&text(&saved_path), &config).expect("save migrated config");
        let saved_bytes = fs::read(&saved_path).expect("read saved config");
        let reloaded = load_checked(
            &text(&saved_path),
            "/fallback/workspaces",
            "/fallback/os-images",
        )
        .expect("reload migrated config");
        assert_eq!(reloaded.schema_version, 2);
        assert_eq!(reloaded.first_run_completed, config.first_run_completed);
        assert_eq!(reloaded.workspace_base, config.workspace_base);
        assert_eq!(reloaded.extra, config.extra);
        assert_eq!(
            reloaded.theme_mode_override, config.theme_mode_override,
            "{name}"
        );
        save(&text(&saved_path), &reloaded).expect("re-save identical config");
        assert_eq!(
            fs::read(&saved_path).expect("re-read"),
            saved_bytes,
            "{name}: a no-op save must not rewrite bytes"
        );
    }
}

#[test]
fn legacy_history_fixture_keeps_known_and_unknown_fields() {
    let dir = common::TempDir::new("legacy-history");
    let history = history_dir_path(&text(dir.path()));
    fs::create_dir_all(&history).expect("create history dir");
    fs::copy(
        fixture("history-v1.jsonl"),
        Path::new(&history).join("2026-01.jsonl"),
    )
    .expect("copy legacy history");

    let entries = load_operation_history(&text(dir.path()));
    assert_eq!(entries.len(), 4, "invalid lines and empty ids are ignored");
    assert_eq!(entries[0]["id"], "20260105-130000-004");
    let with_extra = entries
        .iter()
        .find(|entry| entry["id"] == "20260103-110000-002")
        .expect("legacy entry with extra field");
    assert_eq!(
        with_extra["extraFutureField"], "kept",
        "unknown fields must survive a load"
    );
    assert_eq!(with_extra["reason"], "legacy failure");
    assert_eq!(
        recent_failed_history_count(&entries, "20260103-110000-002"),
        0
    );
    assert_eq!(recent_failed_history_count(&entries, ""), 1);

    let original = fs::read(Path::new(&history).join("2026-01.jsonl")).expect("read fixture copy");
    let _ = acknowledge_operation_history(&text(dir.path()), "newest-id", "");
    assert_eq!(
        fs::read(Path::new(&history).join("2026-01.jsonl")).expect("read history again"),
        original,
        "an unrelated marker write must not rewrite legacy history"
    );
}

#[test]
fn legacy_secrets_fixtures_load_into_state_and_round_trip() {
    let dir = common::TempDir::new("legacy-secrets");
    let store = dir.path().join("config/secrets.json");
    fs::create_dir_all(store.parent().expect("store parent")).expect("create config dir");
    fs::copy(fixture("secrets-v1.json"), &store).expect("copy legacy secrets");
    fs::set_permissions(&store, fs::Permissions::from_mode(0o600)).expect("chmod store");

    let pairs = load_secrets_store(&text(&store)).expect("legacy store loads");
    assert_eq!(pairs.len(), 2);
    assert!(pairs
        .iter()
        .any(|(name, value)| name == "LEGACY_GLOBAL" && value == "fixture-only-value-global"));

    let env_dir = PathBuf::from(environment_secrets_dir_path(&text(&store)));
    fs::create_dir_all(&env_dir).expect("create secrets.d");
    let env_store = PathBuf::from(environment_secrets_store_path(&text(&store), "legacy"));
    fs::copy(fixture("legacy-env.json"), &env_store).expect("copy legacy env secrets");
    fs::set_permissions(&env_store, fs::Permissions::from_mode(0o600)).expect("chmod env store");

    let mut state = SecretsState::new(text(&store));
    state.reload_secrets(false);
    assert_eq!(state.secrets_list().len(), 2);
    state.reload_environment_secrets("legacy", &["LEGACY_SHARED".to_string()], false);
    assert!(state
        .environment_secrets
        .iter()
        .any(|row| { row.name == "LEGACY_LOCAL" && row.value == "fixture-only-value-local" }));
    assert!(state
        .all_secret_values()
        .contains(&"fixture-only-value-shared".to_string()));

    // Saving with the current writer keeps every legacy value and adds the new
    // optional lists without dropping unknown historical data.
    save_secrets_store(
        &text(&store),
        &[
            (
                "LEGACY_GLOBAL".to_string(),
                "fixture-only-value-global".to_string(),
            ),
            (
                "LEGACY_SHARED".to_string(),
                "fixture-only-value-shared".to_string(),
            ),
        ],
        &["LEGACY_SHARED".to_string()],
        &[],
    )
    .expect("save migrated secrets");
    let migrated = load_secrets_store(&text(&store)).expect("load migrated secrets");
    assert_eq!(migrated.len(), 2);
    assert_eq!(
        aibox_core::secrets::load_secret_name_list(&text(&store), "disabled"),
        vec!["LEGACY_SHARED"]
    );
    assert_eq!(
        fs::read(&env_store).expect("read unchanged env store"),
        fs::read(fixture("legacy-env.json")).expect("read fixture")
    );
}

#[test]
fn legacy_theme_fixture_uses_documented_defaults_for_missing_keys() {
    let parsed = parse_colors_file(&text(&fixture("theme/colors.toml")));
    let defaults = ThemeColors::default();
    assert!(parsed.is_dark);
    assert_eq!(parsed.mode, "dark");
    assert_eq!(parsed.accent, "#a6b9ff");
    assert_eq!(parsed.background, "#101014");
    assert_eq!(parsed.red, "#ff6b6b");
    // Keys the old file did not have fall back to the current defaults.
    assert_eq!(parsed.darker_background, defaults.darker_background);
    assert_eq!(parsed.selection, defaults.selection);
    assert_eq!(parsed.yellow, defaults.yellow);
    // Inline parsing and file parsing agree, and the palette derives cleanly.
    let raw = fs::read_to_string(fixture("theme/colors.toml")).expect("read legacy theme");
    assert_eq!(parse_colors(&raw), parsed);
    let palette = derive_palette(&parsed);
    assert_eq!(palette.accent.3, 255, "derived accent must be opaque");
}
