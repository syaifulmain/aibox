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
//! tests run sequentially. Domain-specific scenarios live in
//! `backend_domains.rs`; this file keeps the core Backend surface and the
//! regression cases from earlier batches.

#[path = "support/backend_harness.rs"]
mod harness;
mod support;

use std::fs;
use std::path::{Path, PathBuf};

use aibox_app as _;
use harness::{
    aibox_test_init_gui_app, aibox_test_shutdown_gui_app, clone_args, create_args, find_env,
    BackendHandle, Fixture,
};
use serde_json::{json, Value};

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

    let backups = fixture.backups_dir();
    fs::create_dir_all(&backups).expect("create backups dir");
    let backup = backups.join("dev-20260101.tar.gz");
    let manifest = PathBuf::from(format!("{}.manifest.json", backup.display()));
    let workspace = backups.join("dev-20260101-workspace.tar.gz");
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

fn test_workspace_readme_round_trips_and_guards_unknown_names() {
    let fixture = Fixture::new("readme");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    let readme = fixture.workspaces.join("dev/README/README.md");
    let empty = backend.invoke("readWorkspaceReadme", json!(["dev"]));
    assert_eq!(empty.get("content").and_then(Value::as_str), Some(""));
    assert_eq!(empty.get("error").and_then(Value::as_str), Some(""));
    assert!(fixture.workspaces.join("dev/README").is_dir());

    let saved = backend.invoke("saveWorkspaceReadme", json!(["dev", "# Dev\n\nNotes.\n"]));
    assert_eq!(saved, json!(""));
    assert_eq!(fs::read_to_string(&readme).unwrap(), "# Dev\n\nNotes.\n");

    let loaded = backend.invoke("readWorkspaceReadme", json!(["dev"]));
    assert_eq!(
        loaded.get("content").and_then(Value::as_str),
        Some("# Dev\n\nNotes.\n")
    );
    assert_eq!(
        loaded.get("dir").and_then(Value::as_str),
        Some(
            fixture
                .workspaces
                .join("dev/README")
                .to_string_lossy()
                .as_ref()
        )
    );
    let base_url = loaded
        .get("baseUrl")
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(
        base_url.starts_with("file://"),
        "unexpected base URL: {base_url}"
    );
    assert!(
        base_url.ends_with('/'),
        "base URL must end with a slash: {base_url}"
    );

    // The harness clipboard has no image, so the editor must fall back to a
    // normal text paste instead of reporting an error.
    let pasted = backend.invoke("pasteWorkspaceReadmeImage", json!(["dev"]));
    assert_eq!(
        pasted.get("status").and_then(Value::as_str),
        Some("no-image")
    );

    let rendered = backend.invoke(
        "renderWorkspaceReadmeMarkdown",
        json!(["# Hi\n\n```bash\necho hi\n```\n"]),
    );
    let segments = rendered.as_array().expect("rendered segments");
    assert_eq!(segments.len(), 2, "unexpected segments: {rendered}");
    assert_eq!(
        segments[1].get("kind").and_then(Value::as_str),
        Some("code")
    );
    assert_eq!(
        segments[1].get("language").and_then(Value::as_str),
        Some("bash")
    );
    assert_eq!(
        segments[1].get("code").and_then(Value::as_str),
        Some("echo hi")
    );

    // Unknown names must never resolve to a host path.
    let missing = backend.invoke("readWorkspaceReadme", json!(["../escape"]));
    assert!(
        !missing
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .is_empty(),
        "unknown environment was accepted: {missing}"
    );
    assert!(!fixture.temp.path().join("escape/README").exists());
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

fn main() -> std::process::ExitCode {
    if support::nextest_list_only("backend_invokables") {
        return std::process::ExitCode::SUCCESS;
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
            "workspace_readme_round_trips_and_guards_unknown_names",
            test_workspace_readme_round_trips_and_guards_unknown_names,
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

    let code = support::run_scenarios(tests);
    unsafe { aibox_test_shutdown_gui_app() };
    std::process::ExitCode::from(code)
}
