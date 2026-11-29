//! Drives the body of `#[qinvokable]` `Backend` methods through the generic C++
//! shim `aibox_test_backend_invoke`.
//!
//! `backend_contract.rs` only proves that every invokable has a trace. This
//! harness adds the missing half: a `Backend` configured against a `TempDir`
//! and a stateful fake `incus` in `PATH`, invokables called with real argument
//! JSON, and assertions on the resulting QObject state, JSON, or error message.
//!
//! The binary is a custom harness like `backend_qobject.rs`, so the Qt
//! application, the fake `PATH`, and `AIBOX_DEMO_MODE` stay process-wide and
//! tests run sequentially.

mod support;

use std::ffi::CString;
use std::fs;
use std::os::raw::{c_char, c_int, c_void};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use aibox_app as _;
use serde_json::{json, Value};

extern "C" {
    fn aibox_test_init_gui_app();
    fn aibox_test_shutdown_gui_app();
    fn aibox_test_process_events(max_ms: c_int);

    fn aibox_test_backend_new() -> *mut c_void;
    fn aibox_test_backend_free(ptr: *mut c_void);
    fn aibox_test_backend_configure(ptr: *mut c_void, path: *const c_char, project_mode: bool);
    fn aibox_test_backend_invoke(
        ptr: *mut c_void,
        method: *const c_char,
        args_json: *const c_char,
        buf: *mut c_char,
        buf_len: c_int,
    ) -> c_int;
    fn aibox_test_backend_property(
        ptr: *mut c_void,
        name: *const c_char,
        buf: *mut c_char,
        buf_len: c_int,
    ) -> c_int;
    fn aibox_test_backend_busy(ptr: *mut c_void) -> bool;
    fn aibox_test_backend_env_count(ptr: *mut c_void) -> c_int;
    fn aibox_test_backend_environments_json(
        ptr: *mut c_void,
        buf: *mut c_char,
        buf_len: c_int,
    ) -> c_int;
    fn aibox_test_backend_selected_env_json(
        ptr: *mut c_void,
        buf: *mut c_char,
        buf_len: c_int,
    ) -> c_int;
}

const CALL_TIMEOUT: Duration = Duration::from_secs(20);

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        let path = std::env::temp_dir().join(format!(
            "aibox-invokables-{prefix}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_executable(path: &Path, content: &str) {
    fs::write(path, content).expect("write fake executable");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod +x");
}

/// A project-mode AIBox root with a fake `incus` that answers `list`, `image`,
/// `info`, and `storage` calls and records every invocation to a log file.
struct Fixture {
    temp: TempDir,
    project: PathBuf,
    state: PathBuf,
    workspaces: PathBuf,
    os_storage: PathBuf,
    stub_log: PathBuf,
    old_path: Option<String>,
}

impl Fixture {
    fn new(prefix: &str) -> Self {
        let temp = TempDir::new(prefix);
        let project = temp.path().join("proj");
        let state = project.join(".aibox/state");
        let workspaces = project.join(".aibox/workspaces");
        let os_storage = project.join(".aibox/os-images");
        let bin = temp.path().join("bin");
        let stub_log = temp.path().join("incus.log");
        for dir in [&bin, &state, &workspaces, &os_storage] {
            fs::create_dir_all(dir).expect("create fixture dir");
        }
        fs::create_dir_all(workspaces.join("dev")).expect("create dev workspace");
        fs::create_dir_all(workspaces.join("lab")).expect("create lab workspace");

        fs::write(
            project.join(".aibox/config.json"),
            format!(
                r#"{{"firstRunCompleted":true,"workspaceBase":"{}","osStoragePath":"{}"}}"#,
                workspaces.display(),
                os_storage.display()
            ),
        )
        .expect("write config");

        let list_json = format!(
            r#"[
  {{
    "name": "dev",
    "status": "Stopped",
    "type": "container",
    "profiles": ["default"],
    "config": {{ "limits.cpu": "2", "limits.memory": "4GiB" }},
    "expanded_devices": {{ "workspace": {{ "type": "disk", "source": "{}/dev", "path": "/home/workspace" }} }},
    "snapshots": []
  }},
  {{
    "name": "lab",
    "status": "Running",
    "type": "container",
    "profiles": ["default"],
    "config": {{ "limits.cpu": "4", "limits.memory": "8GiB" }},
    "expanded_devices": {{ "workspace": {{ "type": "disk", "source": "{}/lab", "path": "/home/workspace" }} }},
    "snapshots": []
  }}
]"#,
            workspaces.display(),
            workspaces.display()
        );
        let list_path = temp.path().join("incus-list.json");
        fs::write(&list_path, list_json).expect("write fake incus list");

        let script = format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> "{log}"
if [ "$1" = "list" ]; then
    cat "{list}"
    exit 0
fi
if [ "$1" = "image" ]; then
    echo '[]'
    exit 0
fi
if [ "$1" = "info" ]; then
    echo 'Status: STOPPED'
    exit 0
fi
if [ "$1" = "storage" ] && [ "$2" = "info" ]; then
    echo 'info: {{name: default, driver: dir}}'
    exit 0
fi
exit 0
"#,
            log = stub_log.display(),
            list = list_path.display()
        );
        write_executable(&bin.join("incus"), &script);

        let old_path = std::env::var("PATH").ok();
        let new_path = format!("{}:{}", bin.display(), old_path.clone().unwrap_or_default());
        std::env::set_var("PATH", new_path);

        Self {
            temp,
            project,
            state,
            workspaces,
            os_storage,
            stub_log,
            old_path,
        }
    }

    fn stub_log(&self) -> String {
        fs::read_to_string(&self.stub_log).unwrap_or_default()
    }

    fn task_lock_active(&self, busy: bool) -> bool {
        aibox_core::task::lock::is_task_lock_active(&self.state, busy).0
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        match self.old_path.take() {
            Some(path) => std::env::set_var("PATH", path),
            None => std::env::remove_var("PATH"),
        }
    }
}

struct Invoked {
    status: i32,
    ok: bool,
    value: Value,
    error: String,
}

struct BackendHandle(*mut c_void);

impl BackendHandle {
    fn new() -> Self {
        let ptr = unsafe { aibox_test_backend_new() };
        assert!(!ptr.is_null(), "Backend allocation failed");
        Self(ptr)
    }

    fn configure(&self, path: &Path, project_mode: bool) {
        let c_path = CString::new(path.to_string_lossy().as_ref()).expect("path");
        unsafe { aibox_test_backend_configure(self.0, c_path.as_ptr(), project_mode) };
    }

    fn invoke_raw(&self, method: &str, args: &Value) -> Invoked {
        let c_method = CString::new(method).expect("method name");
        let c_args = CString::new(args.to_string()).expect("args json");
        let mut buf = vec![0u8; 65536];
        let status = unsafe {
            aibox_test_backend_invoke(
                self.0,
                c_method.as_ptr(),
                c_args.as_ptr(),
                buf.as_mut_ptr() as *mut c_char,
                buf.len() as c_int,
            )
        };
        let text = String::from_utf8_lossy(&buf)
            .trim_end_matches('\0')
            .to_string();
        let envelope: Value = serde_json::from_str(&text)
            .unwrap_or_else(|err| panic!("invoke {method}: invalid envelope {text:?}: {err}"));
        Invoked {
            status,
            ok: envelope.get("ok").and_then(Value::as_bool).unwrap_or(false),
            value: envelope.get("value").cloned().unwrap_or(Value::Null),
            error: envelope
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        }
    }

    /// Asserts the method exists, accepts the arguments, and the call itself
    /// succeeded. Domain-level errors are asserted separately through
    /// `errorMessage` or a returned string.
    fn invoke(&self, method: &str, args: Value) -> Value {
        let invoked = self.invoke_raw(method, &args);
        assert_eq!(
            invoked.status, 0,
            "invoke {method} {args} failed: {}",
            invoked.error
        );
        assert!(invoked.ok, "invoke {method} {args} returned an error");
        invoked.value
    }

    fn invoke_expect_shim_error(&self, method: &str, args: Value) -> String {
        let invoked = self.invoke_raw(method, &args);
        assert_ne!(
            invoked.status, 0,
            "invoke {method} {args} unexpectedly succeeded"
        );
        assert!(!invoked.error.is_empty(), "missing shim error message");
        invoked.error
    }

    fn property(&self, name: &str) -> Value {
        let c_name = CString::new(name).expect("property name");
        let mut buf = vec![0u8; 65536];
        let status = unsafe {
            aibox_test_backend_property(
                self.0,
                c_name.as_ptr(),
                buf.as_mut_ptr() as *mut c_char,
                buf.len() as c_int,
            )
        };
        let text = String::from_utf8_lossy(&buf)
            .trim_end_matches('\0')
            .to_string();
        let envelope: Value = serde_json::from_str(&text)
            .unwrap_or_else(|err| panic!("property {name}: invalid envelope {text:?}: {err}"));
        assert_eq!(status, 0, "property {name} failed: {text}");
        envelope.get("value").cloned().unwrap_or(Value::Null)
    }

    fn string_property(&self, name: &str) -> String {
        self.property(name).as_str().unwrap_or_default().to_string()
    }

    fn busy(&self) -> bool {
        unsafe { aibox_test_backend_busy(self.0) }
    }

    fn env_count(&self) -> i32 {
        unsafe { aibox_test_backend_env_count(self.0) }
    }

    fn environments_json(&self) -> Value {
        let mut buf = vec![0u8; 131072];
        let len = unsafe {
            aibox_test_backend_environments_json(
                self.0,
                buf.as_mut_ptr() as *mut c_char,
                buf.len() as c_int,
            )
        };
        serde_json::from_slice(&buf[..len as usize]).expect("environments json")
    }

    fn selected_env_json(&self) -> Value {
        let mut buf = vec![0u8; 131072];
        let len = unsafe {
            aibox_test_backend_selected_env_json(
                self.0,
                buf.as_mut_ptr() as *mut c_char,
                buf.len() as c_int,
            )
        };
        serde_json::from_slice(&buf[..len as usize]).expect("selected environment json")
    }

    fn wait_for(&self, label: &str, mut predicate: impl FnMut() -> bool) {
        let deadline = Instant::now() + CALL_TIMEOUT;
        while Instant::now() < deadline {
            unsafe { aibox_test_process_events(20) };
            if predicate() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("timed out waiting for {label}");
    }

    fn wait_for_environments(&self, expected: i32) {
        self.wait_for("environments", || self.env_count() >= expected);
    }

    /// Waits until the detached task and its monitor report completion. The Qt
    /// event loop must run for `qt_thread.queue` callbacks to land.
    fn wait_for_idle(&self, fixture: &Fixture) {
        self.wait_for("background task", || {
            !self.busy() && !fixture.task_lock_active(false)
        });
        assert!(
            self.string_property("errorMessage").is_empty(),
            "background task reported an error: {}",
            self.string_property("errorMessage")
        );
    }

    fn clear_error(&self) {
        self.invoke("clearError", json!([]));
    }
}

impl Drop for BackendHandle {
    fn drop(&mut self) {
        unsafe { aibox_test_backend_free(self.0) };
    }
}

#[allow(clippy::too_many_arguments)]
fn create_args(name: &str) -> Value {
    json!([
        name,
        "ubuntu-24.04",
        "full",
        "35GiB",
        "6GiB",
        4,
        "4096",
        "Unlimited",
        "",
        "",
        false,
        "",
        false
    ])
}

fn clone_args(source: &str, new_name: &str) -> Value {
    json!([source, new_name])
}

fn find_env<'a>(environments: &'a Value, name: &str) -> &'a Value {
    environments
        .as_array()
        .and_then(|entries| {
            entries
                .iter()
                .find(|entry| entry.get("name").and_then(Value::as_str) == Some(name))
        })
        .unwrap_or_else(|| panic!("environment '{name}' missing from {environments}"))
}

// ---------------------------------------------------------------------------
// Harness plumbing
// ---------------------------------------------------------------------------

fn test_shim_rejects_unknown_method_and_bad_arguments() {
    let fixture = Fixture::new("shim-errors");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);

    // Unknown method.
    let error = backend.invoke_expect_shim_error("noSuchInvokable", json!([]));
    assert!(
        error.contains("noSuchInvokable"),
        "unexpected error: {error}"
    );

    // Wrong argument count.
    let error = backend.invoke_expect_shim_error("setSelectedIndex", json!([]));
    assert!(error.contains("argument"), "unexpected error: {error}");

    // Wrong JSON type for the declared parameter.
    let error = backend.invoke_expect_shim_error("setSelectedIndex", json!(["one"]));
    assert!(error.contains("int"), "unexpected error: {error}");
}

fn test_url_conversion_round_trips() {
    let fixture = Fixture::new("url");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);

    let target = fixture.workspaces.join("dev");
    let url = backend.invoke("pathToUrl", json!([target.to_string_lossy()]));
    let url = url.as_str().expect("url string");
    assert!(url.starts_with("file://"), "unexpected URL: {url}");

    let path = backend.invoke("localPath", json!([url]));
    let path = path.as_str().expect("local path string");
    let expected = target.canonicalize().expect("canonical workspace");
    assert_eq!(Path::new(path), expected);

    // An empty path falls back to the home directory instead of failing.
    let home_url = backend.invoke("pathToUrl", json!([""]));
    assert!(home_url.as_str().unwrap_or_default().starts_with("file://"));
}

fn test_selection_and_window_flags() {
    let fixture = Fixture::new("selection");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    assert_eq!(backend.property("selectedIndex"), json!(0));
    let selected = backend.selected_env_json();
    assert_eq!(
        selected.get("name").and_then(Value::as_str),
        Some("dev"),
        "selected environment: {selected}"
    );

    backend.invoke("setSelectedIndex", json!([1]));
    assert_eq!(backend.property("selectedIndex"), json!(1));
    assert_eq!(
        backend
            .selected_env_json()
            .get("name")
            .and_then(Value::as_str),
        Some("lab")
    );

    // Out-of-range indices are still setters; they must not panic and must
    // leave the QML-visible index unchanged from what was requested.
    backend.invoke("setSelectedIndex", json!([9]));
    assert_eq!(backend.property("selectedIndex"), json!(9));

    backend.invoke("setWindowActive", json!([false]));
    backend.invoke("setWindowActive", json!([true]));
    assert!(backend.string_property("errorMessage").is_empty());
}

// ---------------------------------------------------------------------------
// Provisioning and duplicate-name validation
// ---------------------------------------------------------------------------

fn test_create_rejects_empty_and_duplicate_names() {
    let fixture = Fixture::new("create-errors");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    backend.invoke("createEnvironment", create_args(""));
    let empty_error = backend.string_property("errorMessage");
    assert!(!empty_error.is_empty(), "empty name was accepted");
    assert!(!backend.busy());
    assert!(!fixture.task_lock_active(false));

    backend.clear_error();
    backend.invoke("createEnvironment", create_args("dev"));
    let duplicate_error = backend.string_property("errorMessage");
    assert!(
        duplicate_error.contains("dev"),
        "duplicate name error did not mention the name: {duplicate_error}"
    );
    assert!(!backend.busy());
    assert!(!fixture.task_lock_active(false));
}

fn test_clone_rejects_unknown_source_and_duplicate_name() {
    let fixture = Fixture::new("clone-errors");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    backend.invoke("cloneEnvironment", clone_args("ghost", "copy"));
    let missing = backend.string_property("errorMessage");
    assert!(
        missing.contains("ghost") || missing.to_lowercase().contains("not"),
        "unexpected unknown-source error: {missing}"
    );
    assert!(!backend.busy());

    backend.clear_error();
    backend.invoke("cloneEnvironment", clone_args("dev", "lab"));
    let duplicate = backend.string_property("errorMessage");
    assert!(
        duplicate.contains("lab"),
        "duplicate clone name error did not mention the name: {duplicate}"
    );
    assert!(!backend.busy());
    assert!(!fixture.task_lock_active(false));
}

fn test_demo_mode_rejects_duplicate_name_and_exposes_demo_state() {
    let fixture = Fixture::new("demo");
    std::env::set_var("AIBOX_DEMO_MODE", "1");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);

    assert!(
        backend.env_count() > 0,
        "demo mode did not populate environments"
    );
    let demo_envs = backend.environments_json();
    assert!(find_env(&demo_envs, "flutter-pos").get("name").is_some());

    // NOTES sesi 08: demo names lived only in `demo_environments`, so backend
    // validation accepted duplicates. The backend must reject them now.
    backend.invoke("createEnvironment", create_args("flutter-pos"));
    let error = backend.string_property("errorMessage");
    assert!(
        error.contains("flutter-pos"),
        "demo duplicate name was accepted: {error:?}"
    );
    assert!(!backend.busy());

    // Demo globals are visible in the secrets list; hiding one flips the flag.
    let secret = "ANTHROPIC_API_KEY";
    let result = backend.invoke("setGlobalSecretInstanceVisible", json!([secret, false]));
    assert_eq!(result, json!(""));
    let secrets = backend.property("secretsList");
    let row = secrets
        .as_array()
        .and_then(|rows| {
            rows.iter()
                .find(|row| row.get("name").and_then(Value::as_str) == Some(secret))
        })
        .unwrap_or_else(|| panic!("demo secret {secret} missing from {secrets}"));
    assert_eq!(
        row.get("visibleInEnvironments"),
        Some(&json!(false)),
        "hiding the global secret did not update the list row"
    );

    // Prefetch is a no-op in demo mode and must not start a task.
    backend.invoke("prefetchOsImage", json!(["ubuntu-24.04"]));
    assert!(!backend.busy());
    assert!(!fixture.task_lock_active(false));

    drop(backend);
    std::env::remove_var("AIBOX_DEMO_MODE");
}

// ---------------------------------------------------------------------------
// History sessions and recordings
// ---------------------------------------------------------------------------

fn test_operation_history_acknowledge_and_clear() {
    let fixture = Fixture::new("history");
    aibox_core::history::record_operation_history(&aibox_core::history::RecordOperationParams {
        state_dir: fixture.state.to_str().expect("state dir"),
        max_entries: 100,
        description: "Create dev",
        env_name: "dev",
        status: "failed",
        exit_code: 1,
        started_at_iso: "",
        log_bytes: b"boom\n",
        reason: "",
        secret_values: &[],
    })
    .expect("record history");

    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    let history = backend.property("operationHistory");
    assert_eq!(
        history.as_array().map(Vec::len),
        Some(1),
        "configure did not load history: {history}"
    );

    backend.invoke("acknowledgeOperationHistory", json!([]));
    let marker = fixture.state.join("history-seen");
    assert!(marker.exists(), "acknowledge did not write the marker");
    assert!(!fs::read_to_string(&marker).unwrap_or_default().is_empty());

    backend.invoke("clearOperationHistory", json!([]));
    assert_eq!(backend.property("operationHistory"), json!([]));
    assert!(!marker.exists(), "clear left the history marker behind");
    let history_dir = fixture.state.join("history");
    let remaining = fs::read_dir(&history_dir)
        .map(|entries| entries.filter_map(Result::ok).count())
        .unwrap_or(0);
    assert_eq!(remaining, 0, "clear left history files behind");
}

fn test_delete_recorded_session_is_path_guarded() {
    let fixture = Fixture::new("sessions");
    let session_dir = fixture.state.join("sessions/dev");
    fs::create_dir_all(&session_dir).expect("session dir");
    let log_path = session_dir.join("1.log");
    let timing_path = session_dir.join("1.timing");
    fs::write(&log_path, "session\n").unwrap();
    fs::write(&timing_path, "0 1\n").unwrap();
    let outside = fixture.temp.path().join("outside.log");
    fs::write(&outside, "keep\n").unwrap();

    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);

    let refused = backend.invoke(
        "deleteRecordedSession",
        json!([outside.to_string_lossy(), ""]),
    );
    assert!(
        !refused.as_str().unwrap_or_default().is_empty(),
        "path outside the sessions directory was accepted"
    );
    assert!(outside.exists(), "outside file was deleted");

    let removed = backend.invoke(
        "deleteRecordedSession",
        json!([log_path.to_string_lossy(), timing_path.to_string_lossy()]),
    );
    assert_eq!(removed, json!(""));
    assert!(!log_path.exists(), "session log was not deleted");
    assert!(!timing_path.exists(), "session timing was not deleted");
    assert!(backend.string_property("errorMessage").is_empty());
}

// ---------------------------------------------------------------------------
// Backups and OS images
// ---------------------------------------------------------------------------

fn test_delete_backup_removes_archive_manifest_and_workspace() {
    let fixture = Fixture::new("backup");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);

    let backup = fixture.os_storage.join("dev-20260101.tar.gz");
    let manifest = PathBuf::from(format!("{}.manifest.json", backup.display()));
    let workspace = fixture.os_storage.join("dev-20260101-workspace.tar.gz");
    for path in [&backup, &manifest, &workspace] {
        fs::write(path, "archive").unwrap();
    }

    backend.invoke(
        "deleteBackup",
        json!([backup.to_string_lossy(), workspace.to_string_lossy()]),
    );
    for path in [&backup, &manifest, &workspace] {
        assert!(!path.exists(), "deleteBackup left {}", path.display());
    }
    assert!(!backend.string_property("statusMessage").is_empty());
}

fn test_download_os_image_rejects_unknown_catalog_id() {
    let fixture = Fixture::new("os-download");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);

    backend.invoke("downloadOsImage", json!(["not-in-the-catalog"]));
    let error = backend.string_property("errorMessage");
    assert!(
        error.contains("not-in-the-catalog"),
        "unknown OS id did not produce an error: {error:?}"
    );
    assert!(!backend.busy());
    assert!(!fixture.task_lock_active(false));
}

// ---------------------------------------------------------------------------
// Clipboard, secrets, and workspace helpers
// ---------------------------------------------------------------------------

fn test_clipboard_and_secret_helpers_guard_their_inputs() {
    let fixture = Fixture::new("clipboard");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    // Empty text is rejected before the clipboard shim runs.
    assert_eq!(
        backend.invoke("copyText", json!(["", "label"])),
        json!(false)
    );
    // Unknown secret names return false and leave the error state untouched.
    assert_eq!(
        backend.invoke("copySecret", json!(["MISSING_SECRET"])),
        json!(false)
    );
    assert_eq!(
        backend.invoke("copyEnvironmentSecret", json!(["dev", "MISSING_SECRET"])),
        json!(false)
    );

    backend.invoke("pasteImageToWorkspace", json!([""]));
    let empty_error = backend.string_property("errorMessage");
    assert!(
        empty_error.to_lowercase().contains("select an environment"),
        "unexpected empty-name error: {empty_error}"
    );

    backend.clear_error();
    backend.invoke("pasteImageToWorkspace", json!(["ghost"]));
    let missing_error = backend.string_property("errorMessage");
    assert!(
        missing_error.contains("ghost"),
        "unknown environment was not reported: {missing_error}"
    );

    backend.clear_error();
    backend.invoke("pasteImageToWorkspace", json!(["dev"]));
    let clipboard_error = backend.string_property("errorMessage");
    assert!(
        clipboard_error.to_lowercase().contains("clipboard"),
        "missing clipboard image was not reported: {clipboard_error}"
    );
    assert!(!backend.busy());

    let hint = backend.invoke("localDomainSetupCommand", json!([]));
    assert!(hint
        .as_str()
        .unwrap_or_default()
        .contains("incus network set incusbr0 dns.domain=aibox.test"));
}

// ---------------------------------------------------------------------------
// Error paths of task-spawning actions
// ---------------------------------------------------------------------------

fn test_task_actions_reject_invalid_input_without_spawning() {
    let fixture = Fixture::new("task-errors");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    // Empty names short-circuit before any background task exists.
    backend.invoke("toggleStartStop", json!([""]));
    backend.invoke("createSnapshot", json!(["", "snap-x"]));
    backend.invoke("deleteSnapshot", json!(["", ""]));
    backend.invoke("wipeEnvironment", json!(["", true]));
    backend.invoke("setEnvironmentAutoSnapshot", json!(["", true]));
    backend.invoke("setEnvironmentTemplate", json!(["", true]));
    backend.invoke("setEnvironmentExtraDevice", json!(["", "camera", true]));
    backend.invoke("testEnvironmentAudio", json!([""]));
    backend.invoke("testEnvironmentGpu", json!([""]));
    backend.invoke("testEnvironmentDbus", json!([""]));
    // Unknown environment exits before building a script.
    backend.invoke("convertWorkspaceToSubvolume", json!(["ghost"]));
    backend.invoke(
        "setEnvironmentExtraDevice",
        json!(["ghost", "camera", true]),
    );
    backend.invoke("testEnvironmentAudio", json!(["ghost"]));
    backend.invoke("testEnvironmentGpu", json!(["ghost"]));
    backend.invoke("testEnvironmentDbus", json!(["ghost"]));
    // Cancelling when idle is a no-op.
    backend.invoke("cancelTask", json!([]));

    assert!(!backend.busy(), "an invalid action started a task");
    assert!(
        !fixture.task_lock_active(false),
        "an invalid action left a task lock"
    );

    // Workspace snapshot restore for a snapshot that does not exist is
    // rejected before the restore script is built.
    backend.invoke("restoreSnapshot", json!(["dev", "missing-ws", "workspace"]));
    let restore_error = backend.string_property("errorMessage");
    assert!(
        restore_error.contains("missing-ws"),
        "missing workspace snapshot was not reported: {restore_error}"
    );

    // Autostart options are validated in the body, not by the QML layer.
    backend.clear_error();
    let invalid = backend.invoke("setEnvironmentAutostart", json!(["dev", true, 1001, 0]));
    assert!(
        !invalid.as_str().unwrap_or_default().is_empty(),
        "invalid autostart priority was accepted"
    );
    assert!(!backend.busy());
    assert!(!fixture.task_lock_active(false));
}

// ---------------------------------------------------------------------------
// Real effects through the detached task runner and fake incus
// ---------------------------------------------------------------------------

fn test_task_actions_apply_effects_through_fake_incus() {
    let fixture = Fixture::new("task-effects");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    // Snapshot creation runs `incus snapshot create dev snap-test`.
    backend.invoke("createSnapshot", json!(["dev", "snap-test"]));
    backend.wait_for_idle(&fixture);
    assert!(
        fixture.stub_log().contains("snapshot create dev snap-test"),
        "fake incus never saw the snapshot command:\n{}",
        fixture.stub_log()
    );

    // Removing a pre-subvolume backup deletes the host directory tree.
    let pre_subvol = fixture.workspaces.join("dev.pre-subvol");
    fs::create_dir_all(pre_subvol.join("nested")).unwrap();
    fs::write(pre_subvol.join("nested/file.txt"), "backup").unwrap();
    backend.invoke("deletePreSubvolBackup", json!(["dev"]));
    backend.wait_for_idle(&fixture);
    assert!(
        !pre_subvol.exists(),
        "deletePreSubvolBackup left {}",
        pre_subvol.display()
    );

    // Template marking writes the Incus config key.
    backend.invoke("setEnvironmentTemplate", json!(["dev", true]));
    backend.wait_for_idle(&fixture);
    assert!(
        fixture
            .stub_log()
            .contains("config set dev user.aibox.template=true"),
        "fake incus never saw the template config set:\n{}",
        fixture.stub_log()
    );

    // Extra-device toggles persist all three flags even when no host device
    // is present.
    backend.invoke("setEnvironmentExtraDevice", json!(["dev", "camera", true]));
    backend.wait_for_idle(&fixture);
    assert!(
        fixture.stub_log().contains("user.aibox.camera=on"),
        "fake incus never saw the camera flag:\n{}",
        fixture.stub_log()
    );

    // The GPU probe runs `incus exec` inside the environment.
    backend.invoke("testEnvironmentGpu", json!(["dev"]));
    backend.wait_for_idle(&fixture);
    assert!(
        fixture.stub_log().contains("exec dev"),
        "fake incus never saw the GPU probe:\n{}",
        fixture.stub_log()
    );

    // Removing a cached OS image deletes both cache entries.
    let cache_base = fixture.os_storage.join("testos");
    fs::write(&cache_base, "image").unwrap();
    fs::write(format!("{}.root", cache_base.display()), "root").unwrap();
    backend.invoke("removeOsImage", json!(["testos"]));
    backend.wait_for_idle(&fixture);
    assert!(!cache_base.exists(), "removeOsImage left the cache file");
    assert!(
        !PathBuf::from(format!("{}.root", cache_base.display())).exists(),
        "removeOsImage left the cache root"
    );

    assert!(!backend.busy());
    assert!(!fixture.task_lock_active(false));
}

fn main() {
    if support::nextest_list_only("backend_invokables") {
        return;
    }

    let _ = aibox_app::ensure_cxx_qt_linked();
    unsafe { aibox_test_init_gui_app() };

    let tests: &[(&str, fn())] = &[
        (
            "shim_rejects_unknown_method_and_bad_arguments",
            test_shim_rejects_unknown_method_and_bad_arguments,
        ),
        (
            "url_conversion_round_trips",
            test_url_conversion_round_trips,
        ),
        (
            "selection_and_window_flags",
            test_selection_and_window_flags,
        ),
        (
            "create_rejects_empty_and_duplicate_names",
            test_create_rejects_empty_and_duplicate_names,
        ),
        (
            "clone_rejects_unknown_source_and_duplicate_name",
            test_clone_rejects_unknown_source_and_duplicate_name,
        ),
        (
            "demo_mode_rejects_duplicate_name_and_exposes_demo_state",
            test_demo_mode_rejects_duplicate_name_and_exposes_demo_state,
        ),
        (
            "operation_history_acknowledge_and_clear",
            test_operation_history_acknowledge_and_clear,
        ),
        (
            "delete_recorded_session_is_path_guarded",
            test_delete_recorded_session_is_path_guarded,
        ),
        (
            "delete_backup_removes_archive_manifest_and_workspace",
            test_delete_backup_removes_archive_manifest_and_workspace,
        ),
        (
            "download_os_image_rejects_unknown_catalog_id",
            test_download_os_image_rejects_unknown_catalog_id,
        ),
        (
            "clipboard_and_secret_helpers_guard_their_inputs",
            test_clipboard_and_secret_helpers_guard_their_inputs,
        ),
        (
            "task_actions_reject_invalid_input_without_spawning",
            test_task_actions_reject_invalid_input_without_spawning,
        ),
        (
            "task_actions_apply_effects_through_fake_incus",
            test_task_actions_apply_effects_through_fake_incus,
        ),
    ];

    println!("running {} tests", tests.len());
    for (name, f) in tests {
        f();
        println!("test {name} ... ok");
    }
    println!("test result: ok. {} passed; 0 failed", tests.len());
    unsafe { aibox_test_shutdown_gui_app() };
}
