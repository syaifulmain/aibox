//! Edge coverage for `Backend` task attach, cancellation, environment enter,
//! watchdog notifications, and idle auto-stop sampling.
//!
//! This binary stays separate from `backend_domains.rs` and
//! `backend_small_domains.rs` so the lifecycle scenarios remain reviewable.
//! It uses the same project-mode `Fixture`: fake Incus, stubbed desktop helpers,
//! and a private secrets store. No test reaches a real daemon, network, or
//! desktop session, and every detached task is cancelled and reaped.

#[path = "support/backend_harness.rs"]
mod harness;
mod support;

use std::env;
use std::ffi::OsString;
use std::fs;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

use aibox_app as _;
use aibox_core::history::{record_operation_history, RecordOperationParams};
use aibox_core::task::files::{
    read_process_start_time, read_task_result, task_log_path, task_meta_path, task_pid_path,
    task_script_path, write_task_lock, write_task_meta, write_task_result, TaskMeta, TaskResult,
};
use aibox_core::task::lock::{acquire_cli_task_lock, release_cli_task_lock};
use harness::{
    aibox_test_init_gui_app, aibox_test_process_events, aibox_test_shutdown_gui_app, find_env,
    write_executable, BackendHandle, Fixture,
};
use serde_json::{json, Value};

/// Restores an environment variable even when an assertion fails.
struct ScopedEnv {
    key: &'static str,
    previous: Option<OsString>,
}

impl ScopedEnv {
    fn set(key: &'static str, value: &str) -> Self {
        let previous = env::var_os(key);
        env::set_var(key, value);
        Self { key, previous }
    }
}

impl Drop for ScopedEnv {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => env::set_var(self.key, value),
            None => env::remove_var(self.key),
        }
    }
}

fn with_demo<T>(f: impl FnOnce() -> T) -> T {
    let _guard = ScopedEnv::set("AIBOX_DEMO_MODE", "1");
    f()
}

fn write_file(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dir");
    }
    fs::write(path, contents).expect("write fixture file");
}

fn error_message(backend: &BackendHandle) -> String {
    backend.string_property("errorMessage")
}

fn status_message(backend: &BackendHandle) -> String {
    backend.string_property("statusMessage")
}

fn read_json(path: &Path) -> Value {
    let text = fs::read_to_string(path).expect("read JSON fixture");
    serde_json::from_str(&text).expect("parse JSON fixture")
}

fn fixture_list_path(fixture: &Fixture) -> PathBuf {
    fixture.temp.path().join("incus-list.json")
}

fn mutate_fixture_list(fixture: &Fixture, change: impl FnOnce(&mut Value)) {
    let path = fixture_list_path(fixture);
    let mut list = read_json(&path);
    change(&mut list);
    write_file(&path, &list.to_string());
}

fn fixture_environment_mut<'a>(list: &'a mut Value, name: &str) -> &'a mut Value {
    list.as_array_mut()
        .expect("incus list is an array")
        .iter_mut()
        .find(|entry| entry.get("name").and_then(Value::as_str) == Some(name))
        .unwrap_or_else(|| panic!("fixture environment '{name}' missing"))
}

fn fixture_set_config_value(fixture: &Fixture, environment_name: &str, key: &str, value: &str) {
    mutate_fixture_list(fixture, |list| {
        let environment = fixture_environment_mut(list, environment_name);
        let object = environment.as_object_mut().expect("environment object");
        object.entry("config").or_insert_with(|| json!({}))[key] = json!(value);
    });
}

fn set_fixture_running(fixture: &Fixture, environment_name: &str) {
    mutate_fixture_list(fixture, |list| {
        let environment = fixture_environment_mut(list, environment_name);
        environment["status"] = json!("Running");
    });
}

fn set_fixture_stopped(fixture: &Fixture, environment_name: &str) {
    mutate_fixture_list(fixture, |list| {
        let environment = fixture_environment_mut(list, environment_name);
        environment["status"] = json!("Stopped");
    });
}

fn set_fixture_disk_usage(
    fixture: &Fixture,
    environment_name: &str,
    usage_bytes: i64,
    total_bytes: i64,
) {
    mutate_fixture_list(fixture, |list| {
        let environment = fixture_environment_mut(list, environment_name);
        environment["status"] = json!("Running");
        environment["state"] = json!({
            "started_at": "",
            "memory": { "usage": "0", "total": "0", "swap_usage": "0" },
            "disk": {
                "root": {
                    "usage": usage_bytes.to_string(),
                    "total": total_bytes.to_string(),
                }
            },
            "cpu": { "usage": "0" },
            "network": {},
        });
    });
}

fn add_fixture_port_forward(fixture: &Fixture, environment_name: &str) {
    mutate_fixture_list(fixture, |list| {
        let environment = fixture_environment_mut(list, environment_name);
        environment["devices"]["fwd-3000"] = json!({
            "type": "proxy",
            "listen": "tcp:0.0.0.0:3000",
            "connect": "tcp:127.0.0.1:3000",
        });
    });
}

/// A config field exposed to QML that does not alter watchdog or idle decisions.
fn mark_refresh(fixture: &Fixture, value: &str) {
    fixture_set_config_value(fixture, "lab", "user.aibox.record", value);
}

fn wait_for_refresh_marker(backend: &BackendHandle, value: &str) {
    backend.wait_for("refresh marker", || {
        find_env(&backend.environments_json(), "lab")
            .get("recordOverride")
            .and_then(Value::as_str)
            == Some(value)
    });
}

/// Counts watchdog/idle alerts only; detached tasks send their own completion notice.
fn alert_notification_count(fixture: &Fixture) -> usize {
    fixture
        .stub_calls("notify-send")
        .lines()
        .filter(|line| line.contains("AIBox Watchdog") || line.contains("AIBox Idle Auto-Stop"))
        .count()
}

fn stop_call_count(fixture: &Fixture, environment_name: &str) -> usize {
    let quoted = format!("stop '{environment_name}'");
    let plain = format!("stop {environment_name}");
    fixture
        .stub_log()
        .lines()
        .filter(|line| line.contains(&quoted) || line.contains(&plain))
        .count()
}

fn install_active_exec_stub(fixture: &Fixture, environment_name: &str) {
    let log = fixture.temp.path().join("pgrep.log");
    write_executable(
        &fixture.bin.join("pgrep"),
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"{}\"\necho '4242 incus exec {environment_name} -- bash'\nexit 0\n",
            log.display()
        ),
    );
}

/// Counts task commands only. Background workers keep polling `list`, `image`,
/// and `storage`, which must not look like a started task.
fn incus_call_count(fixture: &Fixture) -> usize {
    const BACKGROUND_CALLS: &[&str] = &[
        "list --format=json",
        "storage info default",
        "storage get default size",
        "image list --format=json",
        "monitor --type=lifecycle",
    ];
    fixture
        .stub_log()
        .lines()
        .filter(|line| !BACKGROUND_CALLS.iter().any(|call| line.contains(call)))
        .count()
}

fn terminal_launch_count(fixture: &Fixture) -> usize {
    fixture
        .stub_calls("xdg-terminal-exec")
        .lines()
        .filter(|line| line.starts_with("sh -c"))
        .count()
}

/// Live PIDs whose command line still contains the generated `task.sh` path.
/// The wrapper forks a subshell, so more than one process can share the path.
fn task_script_pids(script_path: &Path) -> Vec<i32> {
    let needle = script_path.to_string_lossy().into_owned();
    let mut pids = Vec::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return pids;
    };
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        if let Ok(cmdline) = fs::read(entry.path().join("cmdline")) {
            if String::from_utf8_lossy(&cmdline).contains(&needle) {
                pids.push(pid);
            }
        }
    }
    pids.sort_unstable();
    pids
}

fn seed_history(fixture: &Fixture, description: &str) {
    let state_dir = fixture.state.to_string_lossy();
    let _ = record_operation_history(&RecordOperationParams {
        state_dir: &state_dir,
        max_entries: 50,
        description,
        env_name: "dev",
        status: "success",
        exit_code: 0,
        started_at_iso: "2026-11-17T10:00:00",
        log_bytes: b"seeded history\n",
        reason: "",
        secret_values: &[],
    });
}

fn write_finished_task(fixture: &Fixture, env_name: &str, exit_code: i32, log_text: &str) {
    let meta = TaskMeta {
        description: "Background coverage task".to_string(),
        env_name: env_name.to_string(),
        target_env_name: env_name.to_string(),
        downloading_os_id: None,
        started_at: "2026-11-17T10:00:00".to_string(),
        reason: None,
    };
    write_task_meta(&fixture.state, &meta).expect("write task.meta");
    write_file(
        &task_log_path(&fixture.state),
        &format!("{log_text}\n@@EXIT:{exit_code}\n"),
    );
    write_task_result(
        &fixture.state,
        &TaskResult {
            exit_code,
            duration_ms: 100,
            last_stage: log_text.to_string(),
            status: if exit_code == 0 {
                "success".to_string()
            } else {
                "failed".to_string()
            },
        },
    )
    .expect("write result.json");
    assert!(!task_pid_path(&fixture.state).exists());
}

fn assert_history_len(backend: &BackendHandle, minimum: usize) {
    let history = backend.property("operationHistory");
    assert!(
        history.as_array().is_some_and(|rows| rows.len() >= minimum),
        "attach did not publish history: {history}"
    );
}

fn history_rows(backend: &BackendHandle) -> Vec<Value> {
    backend
        .property("operationHistory")
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn append_file(path: &Path, contents: &str) {
    let mut file = OpenOptions::new()
        .append(true)
        .open(path)
        .expect("open fixture file for append");
    file.write_all(contents.as_bytes())
        .expect("append fixture file");
}

/// Keeps the seeded `sleep` child from outliving a failed assertion.
struct LiveTaskGuard {
    child: Child,
}

impl LiveTaskGuard {
    fn pid(&self) -> i64 {
        i64::from(self.child.id())
    }
}

impl Drop for LiveTaskGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn seed_live_task(fixture: &Fixture, env_name: &str, log_text: &str) -> LiveTaskGuard {
    let guard = LiveTaskGuard {
        child: Command::new("/bin/sleep")
            .arg("60")
            .spawn()
            .expect("spawn live task process"),
    };
    let meta = TaskMeta {
        description: "Background coverage task".to_string(),
        env_name: env_name.to_string(),
        target_env_name: env_name.to_string(),
        downloading_os_id: None,
        started_at: "2026-11-17T10:00:00".to_string(),
        reason: None,
    };
    write_task_meta(&fixture.state, &meta).expect("write task.meta");
    write_file(&task_log_path(&fixture.state), log_text);
    let start_time = read_process_start_time(guard.pid()).expect("read sleep start time");
    write_task_lock(&fixture.state, guard.pid(), Some(start_time)).expect("write task.pid");
    assert!(fixture.task_lock_active(false), "seeded lock is not active");
    guard
}

fn test_attach_finished_task_reports_success_and_failure() {
    let cases = [
        ("attach-finished-dev", "dev", 0, false, true),
        ("attach-finished-empty", "", 0, true, false),
        ("attach-finished-failed", "dev", 1, false, false),
        ("attach-finished-failed-seeded", "", 1, true, true),
    ];
    for (prefix, env_name, exit_code, seed, expect_success) in cases {
        let fixture = Fixture::new(prefix);
        if seed {
            seed_history(&fixture, "Seeded operation");
        }
        write_finished_task(
            &fixture,
            env_name,
            exit_code,
            "create finished with log line",
        );
        let backend = BackendHandle::new();
        backend.configure(&fixture.project, true);
        assert!(
            !backend.busy(),
            "{prefix}: finished task left the backend busy"
        );
        assert_history_len(&backend, if seed { 2 } else { 1 });

        if expect_success && exit_code == 0 {
            if env_name.is_empty() {
                assert_eq!(
                    status_message(&backend),
                    "Background operation completed successfully."
                );
            } else {
                assert!(
                    status_message(&backend).contains("finished creating in the background"),
                    "{prefix}: unexpected status: {}",
                    status_message(&backend)
                );
            }
            assert!(error_message(&backend).is_empty());
        } else if exit_code != 0 {
            assert!(
                error_message(&backend).contains("Previous background operation failed:")
                    && error_message(&backend).contains("create finished with log line"),
                "{prefix}: unexpected error: {}",
                error_message(&backend)
            );
        }
    }
}

fn test_attach_tolerates_malformed_and_stale_state() {
    // Malformed metadata: attach sees no task and leaves the backend idle.
    {
        let fixture = Fixture::new("attach-malformed-meta");
        write_file(&fixture.state.join("task.meta"), "{ not JSON");
        write_file(&fixture.state.join("task.log"), "ignored\n@@EXIT:0\n");
        let backend = BackendHandle::new();
        backend.configure(&fixture.project, true);
        assert!(!backend.busy());
        assert!(status_message(&backend).is_empty());
        assert!(error_message(&backend).is_empty());
    }

    // Malformed result.json is ignored: the log exit marker decides the outcome.
    {
        let fixture = Fixture::new("attach-malformed-result");
        write_finished_task(&fixture, "dev", 0, "completed");
        write_file(&fixture.state.join("result.json"), "{ not JSON");
        let backend = BackendHandle::new();
        backend.configure(&fixture.project, true);
        assert!(!backend.busy());
        assert!(status_message(&backend).contains("finished creating in the background"));
        assert!(error_message(&backend).is_empty());
    }

    // Missing log: no exit marker means the attach fallback fails closed.
    {
        let fixture = Fixture::new("attach-missing-log");
        write_finished_task(&fixture, "dev", 0, "unused");
        fs::remove_file(task_log_path(&fixture.state)).expect("remove task.log");
        let backend = BackendHandle::new();
        backend.configure(&fixture.project, true);
        assert!(!backend.busy());
        assert!(status_message(&backend).is_empty());
        assert_eq!(error_message(&backend), "Operation failed (exit code 1).");
    }

    // A dead PID with a start time is stale, so attach finishes the task.
    {
        let fixture = Fixture::new("attach-stale-pid");
        write_finished_task(&fixture, "", 0, "stale pid completed");
        write_file(&fixture.state.join("task.pid"), "99999999 1\n");
        assert!(!fixture.task_lock_active(false));
        let backend = BackendHandle::new();
        backend.configure(&fixture.project, true);
        assert!(!backend.busy());
        assert_eq!(
            status_message(&backend),
            "Background operation completed successfully."
        );
        assert_eq!(aibox_core::task::files::read_task_pid(&fixture.state), 0);
    }

    // Empty result and empty last stage still produce a readable success.
    {
        let fixture = Fixture::new("attach-empty-result");
        write_finished_task(&fixture, "", 0, "");
        write_file(
            &fixture.state.join("result.json"),
            r#"{"exit_code":0,"duration_ms":0,"last_stage":"","status":""}"#,
        );
        let backend = BackendHandle::new();
        backend.configure(&fixture.project, true);
        assert!(!backend.busy());
        assert_eq!(
            status_message(&backend),
            "Background operation completed successfully."
        );
        assert!(error_message(&backend).is_empty());
    }
}

fn test_task_lock_conflict_is_reported() {
    let fixture = Fixture::new("task-lock-conflict");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(3);
    backend.clear_error();

    assert!(acquire_cli_task_lock(
        &fixture.state,
        false,
        "External CLI task",
        "dev"
    ));
    assert!(fixture.task_lock_active(false));

    let before = incus_call_count(&fixture);
    backend.invoke("setEgressRecording", json!(["dev", true]));
    assert!(
        error_message(&backend).contains("Another AIBox task is currently running."),
        "unexpected error: {}",
        error_message(&backend)
    );
    assert!(!backend.busy());
    assert_eq!(
        incus_call_count(&fixture),
        before,
        "rejected action started a task:\n{}",
        fixture.stub_log()
    );

    release_cli_task_lock(&fixture.state);
    assert!(!fixture.task_lock_active(false));
}

fn test_cancel_task_when_idle_and_repeated() {
    let fixture = Fixture::new("task-cancel-idle-repeat");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(3);
    backend.clear_error();

    let before = incus_call_count(&fixture);
    backend.invoke("cancelTask", json!([]));
    assert!(!backend.busy());
    assert_eq!(
        incus_call_count(&fixture),
        before,
        "idle cancel touched Incus:\n{}",
        fixture.stub_log()
    );

    let _slow = ScopedEnv::set("AIBOX_TEST_SLOW_PATTERN", "start dev");
    backend.invoke("toggleStartStop", json!(["dev"]));
    backend.wait_for("slow task busy", || backend.busy());
    backend.wait_for("slow incus call", || {
        fixture.stub_log().contains("start dev")
    });
    let script_path = fixture.state.join("task.sh");
    assert!(!task_script_pids(&script_path).is_empty());

    backend.invoke("cancelTask", json!([]));
    backend.invoke("cancelTask", json!([]));
    backend.wait_for("repeated cancel", || {
        !backend.busy() && !fixture.task_lock_active(false)
    });
    drop(_slow);
    backend.wait_for("task processes exited", || {
        task_script_pids(&script_path).is_empty()
    });
    assert_eq!(status_message(&backend), "Operation cancelled.");
    assert!(!fixture.task_lock_active(false));
}

fn test_attach_live_task_then_completes() {
    let fixture = Fixture::new("attach-live-complete");
    let _live = seed_live_task(&fixture, "dev", "@@STAGE:40:Building image\n");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for("live task attach", || backend.busy());
    assert_eq!(backend.string_property("pendingEnvName"), "dev");
    assert_eq!(backend.property("taskProgress").as_i64(), Some(40));
    assert_eq!(backend.string_property("taskStage"), "Building image");
    assert!(error_message(&backend).is_empty());

    append_file(&task_log_path(&fixture.state), "@@EXIT:0\n");
    backend.wait_for("live task completion", || !backend.busy());
    assert_eq!(status_message(&backend), "Environment 'dev' is ready.");
    assert!(error_message(&backend).is_empty());

    let rows = history_rows(&backend);
    let entry = rows
        .iter()
        .find(|row| row.get("envName").and_then(Value::as_str) == Some("dev"))
        .expect("completion did not record history");
    assert_eq!(entry.get("status"), Some(&json!("success")));
    assert_eq!(entry.get("exitCode"), Some(&json!(0)));
    let result = read_task_result(&fixture.state).expect("read result.json");
    assert_eq!(result.exit_code, 0);
    assert_eq!(result.status, "success");
    assert!(!task_pid_path(&fixture.state).exists());
    assert!(!task_meta_path(&fixture.state).exists());
    assert!(!task_script_path(&fixture.state).exists());
    assert!(task_log_path(&fixture.state).exists());
}

fn test_attach_finished_task_with_unrecordable_history() {
    let fixture = Fixture::new("attach-history-unwritable");
    write_finished_task(&fixture, "dev", 0, "create finished");
    write_file(&fixture.state.join("history"), "not a directory");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    assert!(!backend.busy());
    assert!(
        status_message(&backend).contains("finished creating in the background"),
        "unexpected status: {}",
        status_message(&backend)
    );
    assert!(error_message(&backend).is_empty());
    assert!(history_rows(&backend).is_empty());

    let result = read_task_result(&fixture.state).expect("read result.json");
    assert_eq!(result.exit_code, 0);
    assert_eq!(result.status, "success");
    assert!(!task_pid_path(&fixture.state).exists());
    assert!(!task_meta_path(&fixture.state).exists());
    assert!(!task_script_path(&fixture.state).exists());
}

fn test_attach_failed_task_without_log_tail() {
    let fixture = Fixture::new("attach-failed-no-log-tail");
    let meta = TaskMeta {
        description: "Background coverage task".to_string(),
        env_name: "dev".to_string(),
        target_env_name: "dev".to_string(),
        downloading_os_id: None,
        started_at: "2026-11-17T10:00:00".to_string(),
        reason: None,
    };
    write_task_meta(&fixture.state, &meta).expect("write task.meta");
    write_file(&task_log_path(&fixture.state), "");
    write_task_result(
        &fixture.state,
        &TaskResult {
            exit_code: 1,
            duration_ms: 100,
            last_stage: String::new(),
            status: "failed".to_string(),
        },
    )
    .expect("write result.json");

    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    assert!(!backend.busy());
    assert_eq!(backend.string_property("pendingEnvName"), "");
    assert_eq!(error_message(&backend), "Operation failed (exit code 1).");

    let rows = history_rows(&backend);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get("status"), Some(&json!("failed")));
    assert_eq!(rows[0].get("exitCode"), Some(&json!(1)));
    let result = read_task_result(&fixture.state).expect("read result.json");
    assert_eq!(result.exit_code, 1);
    assert_eq!(result.status, "failed");
    assert!(!task_pid_path(&fixture.state).exists());
    assert!(!task_meta_path(&fixture.state).exists());
    assert!(!task_script_path(&fixture.state).exists());

    // A marker-less failure with a log tail must not silently report success.
    let fixture = Fixture::new("attach-failed-log-tail");
    let meta = TaskMeta {
        description: "Background coverage task".to_string(),
        env_name: "dev".to_string(),
        target_env_name: "dev".to_string(),
        downloading_os_id: None,
        started_at: "2026-11-17T10:00:00".to_string(),
        reason: None,
    };
    write_task_meta(&fixture.state, &meta).expect("write task.meta");
    let tail = "failed before exit marker\n";
    write_file(&task_log_path(&fixture.state), tail);
    write_task_result(
        &fixture.state,
        &TaskResult {
            exit_code: 1,
            duration_ms: 100,
            last_stage: String::new(),
            status: "failed".to_string(),
        },
    )
    .expect("write result.json");

    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    assert!(!backend.busy());
    assert_eq!(
        error_message(&backend),
        "Previous background operation failed: failed before exit marker"
    );

    // Whitespace-only tails carry no diagnostic value and use the exit-code message.
    let fixture = Fixture::new("attach-failed-whitespace-tail");
    write_task_meta(&fixture.state, &meta).expect("write task.meta");
    write_file(&task_log_path(&fixture.state), "   \n");
    write_task_result(
        &fixture.state,
        &TaskResult {
            exit_code: 1,
            duration_ms: 100,
            last_stage: String::new(),
            status: "failed".to_string(),
        },
    )
    .expect("write result.json");

    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    assert_eq!(error_message(&backend), "Operation failed (exit code 1).");
}

fn test_cancel_pending_env_cleanup() {
    let fixture = Fixture::new("cancel-pending-cleanup");
    let workspace = fixture.workspaces.join("pendingbox");
    fs::create_dir_all(&workspace).expect("create pending workspace");
    let _live = seed_live_task(&fixture, "pendingbox", "@@STAGE:40:Creating environment\n");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for("pending task attach", || backend.busy());
    assert_eq!(backend.string_property("pendingEnvName"), "pendingbox");
    backend.clear_error();

    backend.invoke("cancelTask", json!([]));
    assert!(!backend.busy());
    assert_eq!(status_message(&backend), "Operation cancelled.");
    assert!(error_message(&backend).is_empty());
    assert_eq!(backend.string_property("pendingEnvName"), "");

    backend.wait_for("cancelled history", || {
        history_rows(&backend).iter().any(|row| {
            row.get("status") == Some(&json!("cancelled"))
                && row.get("exitCode") == Some(&json!(130))
        })
    });
    backend.wait_for("cleanup delete call", || {
        fixture.stub_log().contains("delete pendingbox --force")
    });
    backend.wait_for("pending workspace cleanup", || !workspace.exists());
    let result = read_task_result(&fixture.state).expect("read result.json");
    assert_eq!(result.exit_code, 130);
    assert_eq!(result.status, "cancelled");
    assert!(!fixture.task_lock_active(false));
}

fn test_task_launch_failure_when_mv_fails() {
    let fixture = Fixture::new("task-launch-mv-failure");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(3);
    backend.clear_error();

    let mv_stub = fixture.bin.join("mv");
    let setsid_stub = fixture.bin.join("setsid");
    write_executable(&mv_stub, "#!/bin/sh\nexit 1\n");
    // The launch command reports failure through `mv`; stub `setsid` so the
    // detached task itself cannot race the assertions below.
    write_executable(&setsid_stub, "#!/bin/sh\nexit 0\n");

    let before = incus_call_count(&fixture);
    backend.invoke("setEgressRecording", json!(["dev", true]));
    assert_eq!(error_message(&backend), "Could not launch background task.");
    assert!(!backend.busy());
    assert_eq!(backend.string_property("pendingEnvName"), "");
    assert!(!task_pid_path(&fixture.state).exists());
    assert!(!fixture.task_lock_active(false));
    assert_eq!(
        incus_call_count(&fixture),
        before,
        "failed launch reached Incus:\n{}",
        fixture.stub_log()
    );

    fs::remove_file(&mv_stub).expect("remove mv stub");
    fs::remove_file(&setsid_stub).expect("remove setsid stub");
}

fn test_task_launch_failure_resets_state() {
    let fixture = Fixture::new("task-launch-failure");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(3);
    backend.clear_error();

    let backup = fixture.temp.path().join("state-backup");
    fs::rename(&fixture.state, &backup).expect("move state dir aside");
    fs::write(&fixture.state, "not a directory").expect("replace state dir with a file");

    let before = incus_call_count(&fixture);
    backend.invoke("setEgressRecording", json!(["dev", true]));
    assert!(!backend.busy(), "failed launch left busy set");
    assert!(
        !error_message(&backend).is_empty(),
        "failed launch did not report an error"
    );
    assert_eq!(
        incus_call_count(&fixture),
        before,
        "failed launch reached Incus:\n{}",
        fixture.stub_log()
    );
    assert!(!fixture.state.join("task.pid").exists());

    fs::remove_file(&fixture.state).expect("remove blocking file");
    fs::rename(&backup, &fixture.state).expect("restore state dir");
    assert!(!fixture.task_lock_active(false));
}

fn test_enter_environment_guards() {
    let fixture = Fixture::new("task-enter-guards");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(3);
    backend.clear_error();

    let before = terminal_launch_count(&fixture);
    backend.invoke("enterEnvironment", json!([""]));
    assert_eq!(terminal_launch_count(&fixture), before);
    assert!(error_message(&backend).is_empty());

    backend.invoke("enterEnvironment", json!(["tpl"]));
    assert!(error_message(&backend).contains("Templates cannot be entered"));
    assert_eq!(terminal_launch_count(&fixture), before);
    backend.clear_error();

    with_demo(|| {
        let demo_fixture = Fixture::new("task-enter-demo");
        let demo_backend = BackendHandle::new();
        demo_backend.configure(&demo_fixture.project, true);
        demo_backend.invoke("enterEnvironment", json!(["flutter-pos"]));
        assert!(status_message(&demo_backend).contains("[Demo] Opened terminal"));
        assert_eq!(terminal_launch_count(&demo_fixture), 0);
    });

    let _slow = ScopedEnv::set(
        "AIBOX_TEST_SLOW_PATTERN",
        "config set dev user.aibox.lastused",
    );
    backend.invoke("enterEnvironment", json!(["dev"]));
    backend.wait_for("first enter preparation", || {
        fixture
            .stub_log()
            .contains("config set dev user.aibox.lastused")
    });
    assert!(status_message(&backend).contains("Preparing environment 'dev'"));
    backend.invoke("enterEnvironment", json!(["lab"]));
    assert!(status_message(&backend).contains("Preparing environment 'dev'"));
    assert!(error_message(&backend).is_empty());
    drop(_slow);

    backend.wait_for("single terminal launch", || {
        terminal_launch_count(&fixture) > before
    });
    let calls = fixture.stub_calls("xdg-terminal-exec");
    assert_eq!(
        terminal_launch_count(&fixture),
        before + 1,
        "calls: {calls}"
    );
    assert!(calls.contains("incus exec 'dev'"), "calls: {calls}");
    assert!(!calls.contains("incus exec 'lab'"), "calls: {calls}");
    assert!(status_message(&backend).is_empty());
}

fn install_script_stub(fixture: &Fixture) {
    let log = fixture.temp.path().join("script.log");
    write_executable(
        &fixture.bin.join("script"),
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"{}\"\nexit 0\n",
            log.display()
        ),
    );
}

fn test_enter_environment_keeps_login_user_across_refresh() {
    let fixture = Fixture::new("task-enter-login-user");
    fixture_set_config_value(&fixture, "lab", "user.aibox.user", "dev");
    fixture_set_config_value(&fixture, "lab", "user.aibox.uid", "1000");
    fixture_set_config_value(&fixture, "lab", "user.aibox.gid", "1000");

    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(3);
    backend.clear_error();

    let _slow = ScopedEnv::set(
        "AIBOX_TEST_SLOW_PATTERN",
        "config set lab user.aibox.lastused",
    );
    backend.invoke("enterEnvironment", json!(["lab"]));
    backend.wait_for("enter preparation", || {
        fixture
            .stub_log()
            .contains("config set lab user.aibox.lastused")
    });

    // A refresh started before the clone finished can arrive mid-enter and
    // briefly drop the new instance from the cached list. The login user must
    // survive that refresh instead of falling back to root.
    mutate_fixture_list(&fixture, |list| {
        list.as_array_mut()
            .expect("incus list is an array")
            .retain(|entry| entry.get("name").and_then(Value::as_str) != Some("lab"));
    });
    backend.invoke("refresh", json!([]));
    backend.wait_for("refreshed list without lab", || backend.env_count() == 2);

    drop(_slow);
    backend.wait_for("terminal launch after refresh", || {
        terminal_launch_count(&fixture) > 0
    });
    let calls = fixture.stub_calls("xdg-terminal-exec");
    assert!(calls.contains("incus exec 'lab'"), "calls: {calls}");
    assert!(calls.contains("--user '1000'"), "calls: {calls}");
    assert!(calls.contains("--env 'HOME=/home/dev'"), "calls: {calls}");
}

fn test_enter_allowlist_and_recording_wrap() {
    let fixture = Fixture::new("task-enter-allowlist-record");
    fixture_set_config_value(&fixture, "dev", "user.aibox.netmode", "allowlist");
    fixture_set_config_value(&fixture, "dev", "user.aibox.netallow", "203.0.113.10");
    fixture_set_config_value(&fixture, "dev", "user.aibox.record", "true");
    install_script_stub(&fixture);

    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(3);
    backend.clear_error();

    backend.invoke("enterEnvironment", json!(["dev"]));
    backend.wait_for("allowlist terminal launch", || {
        terminal_launch_count(&fixture) > 0
    });
    let incus_log = fixture.stub_log();
    assert!(
        incus_log.contains("network acl create aibox-dev"),
        "{incus_log}"
    );
    assert!(
        incus_log.contains("destination=203.0.113.10/32"),
        "{incus_log}"
    );
    assert!(incus_log.contains("security.acls=aibox-dev"), "{incus_log}");
    let calls = fixture.stub_calls("xdg-terminal-exec");
    assert!(calls.contains("script -q -f"), "calls: {calls}");
    let redact_bin = env::current_exe().expect("current test binary");
    assert!(calls.contains("--redact-session"), "calls: {calls}");
    assert!(
        calls.contains(&redact_bin.to_string_lossy().into_owned()),
        "calls: {calls}"
    );
    assert!(calls.contains("--log-out"), "calls: {calls}");
    assert!(error_message(&backend).is_empty());

    // `lab` has no assigned secrets, so push_enter_secrets takes the empty
    // pairs branch and launches the terminal directly.
    backend.invoke("enterEnvironment", json!(["lab"]));
    backend.wait_for("secret-free terminal launch", || {
        terminal_launch_count(&fixture) > 1
    });
    let calls = fixture.stub_calls("xdg-terminal-exec");
    assert!(calls.contains("incus exec 'lab'"), "calls: {calls}");
    assert!(error_message(&backend).is_empty());
}

fn test_enter_secret_push_outcomes() {
    let fixture = Fixture::new("task-enter-secret-push");
    // The fake Incus `list` is static; seed the config key that the real
    // assignment script would write so the parsed environment sees it.
    fixture_set_config_value(&fixture, "dev", "user.aibox.secrets", "AIBOX_TEST_GLOBAL");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(3);
    backend.clear_error();

    backend.invoke("reloadEnvironmentSecrets", json!(["dev"]));
    assert_eq!(backend.string_property("environmentSecretsEnvName"), "dev");
    assert_eq!(
        backend.invoke(
            "saveSecret",
            json!(["AIBOX_TEST_GLOBAL", "global-secret-value"])
        ),
        json!("")
    );
    backend.invoke(
        "setEnvironmentSecrets",
        json!(["dev", ["AIBOX_TEST_GLOBAL"]]),
    );
    backend.wait_for_idle(&fixture);
    backend.clear_error();

    backend.invoke("enterEnvironment", json!(["dev"]));
    backend.wait_for("global secret push", || {
        fixture.stub_log().contains("file push")
    });
    backend.wait_for("secret terminal launch", || {
        terminal_launch_count(&fixture) > 0
    });
    assert!(error_message(&backend).is_empty());

    let failures_before = terminal_launch_count(&fixture);
    let _fail = ScopedEnv::set("AIBOX_TEST_FAIL_PATTERN", "file push");
    backend.invoke("enterEnvironment", json!(["dev"]));
    backend.wait_for("secret injection failure", || {
        error_message(&backend).contains("stub incus failure")
    });
    drop(_fail);
    assert_eq!(terminal_launch_count(&fixture), failures_before);
}

fn test_watchdog_disk_warning_and_critical_notifications() {
    let fixture = Fixture::new("watchdog-disk-levels");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(3);
    backend.clear_error();

    assert_eq!(
        backend.invoke("saveWatchdogSettings", json!([true, 80, 95, false])),
        json!("")
    );

    set_fixture_disk_usage(&fixture, "dev", 85_000_000_000, 100_000_000_000);
    backend.invoke("refresh", json!([]));
    backend.wait_for("disk warning notification", || {
        fixture.stub_calls("notify-send").contains("Disk warning")
    });
    let calls = fixture.stub_calls("notify-send");
    assert!(calls.contains("AIBox Watchdog"), "calls: {calls}");
    assert!(calls.contains("'dev'"), "calls: {calls}");
    assert!(!calls.contains("Disk critical"), "calls: {calls}");
    assert_eq!(
        find_env(&backend.environments_json(), "dev")
            .get("diskPercent")
            .and_then(Value::as_i64),
        Some(85)
    );
    assert!(!backend.busy());
    assert!(error_message(&backend).is_empty());

    set_fixture_disk_usage(&fixture, "dev", 96_000_000_000, 100_000_000_000);
    backend.invoke("refresh", json!([]));
    backend.wait_for("disk critical notification", || {
        fixture.stub_calls("notify-send").contains("Disk critical")
    });
    let calls = fixture.stub_calls("notify-send");
    assert!(calls.contains("AIBox Watchdog"), "calls: {calls}");
    assert!(calls.contains("'dev'"), "calls: {calls}");
    assert!(!calls.contains("Auto-stopping"), "calls: {calls}");
    assert_eq!(
        find_env(&backend.environments_json(), "dev")
            .get("diskPercent")
            .and_then(Value::as_i64),
        Some(96)
    );
    assert!(!backend.busy());
    assert!(error_message(&backend).is_empty());
}

fn test_watchdog_auto_stop_and_disabled_paths() {
    let fixture = Fixture::new("watchdog-auto-stop");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(3);
    backend.clear_error();

    fixture_set_config_value(&fixture, "dev", "user.aibox.autostop", "true");
    set_fixture_disk_usage(&fixture, "dev", 96_000_000_000, 100_000_000_000);
    assert_eq!(
        backend.invoke("saveWatchdogSettings", json!([true, 80, 95, true])),
        json!("")
    );
    assert_eq!(stop_call_count(&fixture, "dev"), 0);

    backend.invoke("refresh", json!([]));
    backend.wait_for("watchdog critical notification", || {
        fixture.stub_calls("notify-send").contains("Disk critical")
    });
    assert!(fixture
        .stub_calls("notify-send")
        .contains("Auto-stopping container"));
    backend.wait_for("watchdog stop task", || {
        stop_call_count(&fixture, "dev") > 0
    });
    backend.wait_for_idle(&fixture);
    if backend.busy() {
        backend.invoke("cancelTask", json!([]));
        backend.wait_for_idle(&fixture);
    }
    assert_eq!(stop_call_count(&fixture, "dev"), 1);

    assert_eq!(
        backend.invoke("saveWatchdogSettings", json!([false, 80, 95, false])),
        json!("")
    );
    let notifications_before = alert_notification_count(&fixture);
    mark_refresh(&fixture, "false");
    backend.invoke("refresh", json!([]));
    wait_for_refresh_marker(&backend, "false");
    assert_eq!(alert_notification_count(&fixture), notifications_before);
    assert_eq!(stop_call_count(&fixture, "dev"), 1);
    assert!(!backend.busy());
    assert!(error_message(&backend).is_empty());

    with_demo(|| {
        let demo_fixture = Fixture::new("watchdog-demo");
        let demo_backend = BackendHandle::new();
        demo_backend.configure(&demo_fixture.project, true);
        demo_backend.invoke("refresh", json!([]));
        for _ in 0..3 {
            unsafe { aibox_test_process_events(20) };
        }
        assert_eq!(alert_notification_count(&demo_fixture), 0);
        assert_eq!(incus_call_count(&demo_fixture), 0);
        assert!(!demo_backend.busy());
        assert!(error_message(&demo_backend).is_empty());
    });
}

fn test_idle_auto_stop_tracking_and_early_returns() {
    let fixture = Fixture::new("idle-tracking-early-returns");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(3);
    backend.clear_error();

    assert_eq!(
        backend.invoke("saveIdleStopSettings", json!([0])),
        json!("")
    );
    mark_refresh(&fixture, "false");
    backend.invoke("refresh", json!([]));
    wait_for_refresh_marker(&backend, "false");
    assert_eq!(alert_notification_count(&fixture), 0);
    assert_eq!(stop_call_count(&fixture, "dev"), 0);
    assert!(!backend.busy());

    set_fixture_stopped(&fixture, "lab");
    assert_eq!(
        backend.invoke("saveIdleStopSettings", json!([15])),
        json!("")
    );
    mark_refresh(&fixture, "true");
    backend.invoke("refresh", json!([]));
    wait_for_refresh_marker(&backend, "true");
    backend.wait_for_idle(&fixture);
    assert_eq!(alert_notification_count(&fixture), 0);
    assert_eq!(stop_call_count(&fixture, "dev"), 0);

    set_fixture_running(&fixture, "dev");
    mark_refresh(&fixture, "false");
    backend.invoke("refresh", json!([]));
    wait_for_refresh_marker(&backend, "false");
    backend.wait_for_idle(&fixture);
    assert_eq!(alert_notification_count(&fixture), 0);
    assert_eq!(stop_call_count(&fixture, "dev"), 0);
    assert!(!backend.busy());

    backend.invoke("setEnvironmentIdleStop", json!(["dev", "off", false]));
    backend.wait_for("idle override task", || {
        fixture
            .stub_log()
            .contains("config set dev user.aibox.idlestop=off user.aibox.idlestop_ports=false")
    });
    backend.wait_for_idle(&fixture);
    if backend.busy() {
        backend.invoke("cancelTask", json!([]));
        backend.wait_for_idle(&fixture);
    }
    fixture_set_config_value(&fixture, "dev", "user.aibox.idlestop", "off");
    mark_refresh(&fixture, "true");
    backend.invoke("refresh", json!([]));
    wait_for_refresh_marker(&backend, "true");
    assert_eq!(
        find_env(&backend.environments_json(), "dev")
            .get("idleStopOverride")
            .and_then(Value::as_str),
        Some("off")
    );
    assert_eq!(alert_notification_count(&fixture), 0);
    assert_eq!(stop_call_count(&fixture, "dev"), 0);
    assert!(error_message(&backend).is_empty());
}

fn test_idle_auto_stop_respects_ports_and_active_exec() {
    let fixture = Fixture::new("idle-ports-and-exec");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(3);
    backend.clear_error();

    set_fixture_stopped(&fixture, "lab");
    set_fixture_running(&fixture, "dev");
    add_fixture_port_forward(&fixture, "dev");
    assert_eq!(
        backend.invoke("saveIdleStopSettings", json!([15])),
        json!("")
    );
    mark_refresh(&fixture, "false");
    backend.invoke("refresh", json!([]));
    wait_for_refresh_marker(&backend, "false");
    backend.wait_for_idle(&fixture);
    assert_eq!(
        find_env(&backend.environments_json(), "dev")
            .get("portForwardCount")
            .and_then(Value::as_i64),
        Some(1)
    );
    assert_eq!(alert_notification_count(&fixture), 0);
    assert_eq!(stop_call_count(&fixture, "dev"), 0);

    fixture_set_config_value(&fixture, "dev", "user.aibox.idlestop_ports", "true");
    mark_refresh(&fixture, "true");
    backend.invoke("refresh", json!([]));
    wait_for_refresh_marker(&backend, "true");
    backend.wait_for_idle(&fixture);
    assert_eq!(
        find_env(&backend.environments_json(), "dev")
            .get("idleStopIgnorePorts")
            .and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(alert_notification_count(&fixture), 0);
    assert_eq!(stop_call_count(&fixture, "dev"), 0);
    assert!(!backend.busy());

    install_active_exec_stub(&fixture, "dev");
    mark_refresh(&fixture, "false");
    backend.invoke("refresh", json!([]));
    wait_for_refresh_marker(&backend, "false");
    backend.wait_for("active exec probe", || {
        fixture.temp.path().join("pgrep.log").exists()
    });
    backend.wait_for_idle(&fixture);
    assert_eq!(alert_notification_count(&fixture), 0);
    assert_eq!(stop_call_count(&fixture, "dev"), 0);
    assert!(!backend.busy());
    assert!(error_message(&backend).is_empty());
}

fn main() -> std::process::ExitCode {
    if support::nextest_list_only("backend_task_edges") {
        return std::process::ExitCode::SUCCESS;
    }

    let _ = aibox_app::ensure_cxx_qt_linked();
    // Notification paths require a GUI platform. `minimal` keeps the test
    // headless without suppressing the stubbed `notify-send` calls.
    let _platform = ScopedEnv::set("QT_QPA_PLATFORM", "minimal");
    unsafe { aibox_test_init_gui_app() };
    // The watcher queues Qt callbacks from background threads; keep the event
    // loop moving so waits observe the final state even without window events.
    for _ in 0..5 {
        unsafe { aibox_test_process_events(5) };
    }

    let tests: &[(&str, fn())] = &[
        (
            "attach_finished_task_reports_success_and_failure",
            test_attach_finished_task_reports_success_and_failure,
        ),
        (
            "attach_tolerates_malformed_and_stale_state",
            test_attach_tolerates_malformed_and_stale_state,
        ),
        (
            "task_lock_conflict_is_reported",
            test_task_lock_conflict_is_reported,
        ),
        (
            "cancel_task_when_idle_and_repeated",
            test_cancel_task_when_idle_and_repeated,
        ),
        (
            "attach_live_task_then_completes",
            test_attach_live_task_then_completes,
        ),
        (
            "attach_finished_task_with_unrecordable_history",
            test_attach_finished_task_with_unrecordable_history,
        ),
        (
            "attach_failed_task_without_log_tail",
            test_attach_failed_task_without_log_tail,
        ),
        (
            "cancel_pending_env_cleanup",
            test_cancel_pending_env_cleanup,
        ),
        (
            "task_launch_failure_when_mv_fails",
            test_task_launch_failure_when_mv_fails,
        ),
        (
            "task_launch_failure_resets_state",
            test_task_launch_failure_resets_state,
        ),
        ("enter_environment_guards", test_enter_environment_guards),
        (
            "enter_environment_keeps_login_user_across_refresh",
            test_enter_environment_keeps_login_user_across_refresh,
        ),
        (
            "enter_allowlist_and_recording_wrap",
            test_enter_allowlist_and_recording_wrap,
        ),
        (
            "enter_secret_push_outcomes",
            test_enter_secret_push_outcomes,
        ),
        (
            "watchdog_disk_warning_and_critical_notifications",
            test_watchdog_disk_warning_and_critical_notifications,
        ),
        (
            "watchdog_auto_stop_and_disabled_paths",
            test_watchdog_auto_stop_and_disabled_paths,
        ),
        (
            "idle_auto_stop_tracking_and_early_returns",
            test_idle_auto_stop_tracking_and_early_returns,
        ),
        (
            "idle_auto_stop_respects_ports_and_active_exec",
            test_idle_auto_stop_respects_ports_and_active_exec,
        ),
    ];

    let code = support::run_scenarios(tests);
    unsafe { aibox_test_shutdown_gui_app() };
    std::process::ExitCode::from(code)
}
