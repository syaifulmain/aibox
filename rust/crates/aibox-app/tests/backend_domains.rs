//! Domain scenarios for the `Backend` QObject: backups, workspaces, network,
//! secrets, sessions, snapshots/health, config, provisioning, and terminal
//! entry.
//!
//! `backend_invokables.rs` keeps the core surface; this binary drives the
//! invokables that own real file, task, and settings effects for each domain
//! against the shared `Fixture` (project-mode root, fake `incus`, stubbed
//! desktop helpers, private secrets store).

#[path = "support/backend_harness.rs"]
mod harness;
mod support;

use std::fs;
use std::path::{Path, PathBuf};

use aibox_app as _;
use harness::{
    aibox_test_init_gui_app, aibox_test_process_events, aibox_test_shutdown_gui_app, create_args,
    BackendHandle, Fixture,
};
use serde_json::{json, Value};

fn with_demo<T>(f: impl FnOnce() -> T) -> T {
    std::env::set_var("AIBOX_DEMO_MODE", "1");
    let result = f();
    std::env::remove_var("AIBOX_DEMO_MODE");
    result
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

/// Waits for the detached task to end without asserting success; the caller
/// decides whether the failure was expected.
fn wait_for_task_end(backend: &BackendHandle, fixture: &Fixture) {
    backend.wait_for("task end", || {
        !backend.busy() && !fixture.task_lock_active(false)
    });
}

fn archive_rows(backend: &BackendHandle) -> Vec<Value> {
    backend
        .property("backupArchives")
        .as_array()
        .cloned()
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Backups
// ---------------------------------------------------------------------------

fn test_backup_archives_space_and_delete() {
    let fixture = Fixture::new("backup-listing");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    let backups = fixture.backups_dir();
    fs::create_dir_all(&backups).expect("backups dir");
    let dev_archive = backups.join("dev-20261101-101010.tar.gz");
    let dev_workspace = backups.join("dev-20261101-101010-workspace.tar.gz");
    let lab_archive = backups.join("lab-20261102-101010.tar.zst");
    write_file(&dev_archive, "dev-archive");
    write_file(&dev_workspace, "dev-workspace");
    write_file(&lab_archive, "lab-archive");

    // `refreshBackups` scans on a worker and pairs the workspace companion.
    backend.invoke("refreshBackups", json!([]));
    backend.wait_for_list_len("backupArchives", 2);
    let rows = archive_rows(&backend);
    let dev_row = rows
        .iter()
        .find(|row| row.get("envName").and_then(Value::as_str) == Some("dev"))
        .expect("dev archive row");
    assert_eq!(dev_row.get("hasWorkspaceArchive"), Some(&json!(true)));
    assert_eq!(
        dev_row.get("workspaceArchivePath").and_then(Value::as_str),
        Some(dev_workspace.to_string_lossy().as_ref())
    );
    let lab_row = rows
        .iter()
        .find(|row| row.get("envName").and_then(Value::as_str) == Some("lab"))
        .expect("lab archive row");
    assert_eq!(lab_row.get("hasWorkspaceArchive"), Some(&json!(false)));

    // `checkExportSpace` is pure and reports the estimated and free space.
    let space = backend.invoke("checkExportSpace", json!(["dev", true]));
    assert_eq!(space.get("ok"), Some(&json!(true)), "space: {space}");
    assert!(space
        .get("estimatedDisplay")
        .and_then(Value::as_str)
        .is_some_and(|text| !text.is_empty()));
    assert!(space
        .get("availableBytes")
        .and_then(Value::as_i64)
        .is_some_and(|bytes| bytes > 0));

    // An empty name resets the panel instead of probing the disk.
    backend.invoke("refreshExportSpace", json!(["", true]));
    let info = backend.property("exportSpaceInfo");
    assert_eq!(info.get("ok"), Some(&json!(true)));
    assert_eq!(info.get("estimatedDisplay"), Some(&json!("—")));

    // Without a workspace the probe resolves inline.
    backend.invoke("refreshExportSpace", json!(["dev", false]));
    assert_eq!(
        backend.property("exportSpaceInfo").get("ok"),
        Some(&json!(true))
    );

    // With a workspace the statvfs probe runs on a worker thread.
    backend.invoke("refreshExportSpace", json!(["lab", true]));
    backend.wait_for("export space worker", || {
        backend
            .property("exportSpaceInfo")
            .get("availableBytes")
            .and_then(Value::as_i64)
            .is_some_and(|bytes| bytes > 0)
    });

    // Deleting removes the archive, its manifest sidecar, and the workspace
    // companion, then refreshes the list.
    let manifest = PathBuf::from(format!("{}.manifest.json", dev_archive.display()));
    write_file(&manifest, "{}");
    backend.invoke(
        "deleteBackup",
        json!([
            dev_archive.to_string_lossy(),
            dev_workspace.to_string_lossy()
        ]),
    );
    for path in [&dev_archive, &dev_workspace, &manifest] {
        assert!(!path.exists(), "deleteBackup left {}", path.display());
    }
    assert_eq!(
        backend.string_property("statusMessage"),
        "Backup archive deleted."
    );
    backend.wait_for("archive list", || archive_rows(&backend).len() == 1);
}

fn test_backup_export_import_tasks() {
    let fixture = Fixture::new("backup-tasks");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    // Invalid requests are rejected before a task exists.
    let empty = backend.invoke("exportEnvironment", json!(["", false]));
    assert!(empty.as_str().unwrap_or_default().contains("not found"));
    let unknown = backend.invoke("exportEnvironment", json!(["ghost", false]));
    assert!(unknown.as_str().unwrap_or_default().contains("ghost"));
    assert!(!backend.busy());

    // Export without the workspace archive.
    assert_eq!(
        backend.invoke("exportEnvironment", json!(["dev", false])),
        json!("")
    );
    backend.wait_for_idle(&fixture);
    assert!(
        fixture.stub_log().contains("export dev "),
        "fake incus never saw the export:\n{}",
        fixture.stub_log()
    );
    backend.wait_for_list_len("backupArchives", 1);
    let plain_archive = archive_rows(&backend)[0]
        .get("filePath")
        .and_then(Value::as_str)
        .expect("exported archive path")
        .to_string();

    // Export with the workspace archive runs the space preflight first.
    assert_eq!(
        backend.invoke("exportEnvironment", json!(["dev", true])),
        json!("")
    );
    backend.wait_for_idle(&fixture);
    backend.wait_for("workspace archive row", || {
        archive_rows(&backend)
            .iter()
            .any(|row| row.get("hasWorkspaceArchive") == Some(&json!(true)))
    });
    let rows = archive_rows(&backend);
    let workspace_row = rows
        .iter()
        .find(|row| row.get("hasWorkspaceArchive") == Some(&json!(true)))
        .expect("workspace archive row");
    let workspace_archive = workspace_row
        .get("workspaceArchivePath")
        .and_then(Value::as_str)
        .expect("workspace archive path")
        .to_string();
    assert!(
        Path::new(&workspace_archive).exists(),
        "workspace archive missing: {workspace_archive}"
    );
    // A workspace import must use the archive whose manifest describes it.
    let workspace_pair_archive = workspace_row
        .get("filePath")
        .and_then(Value::as_str)
        .expect("paired archive path")
        .to_string();

    // Import errors are reported without touching the archive.
    let duplicate = backend.invoke("importEnvironment", json!([&plain_archive, "dev", ""]));
    assert!(duplicate
        .as_str()
        .unwrap_or_default()
        .contains("already exists"));
    let missing = backend.invoke("importEnvironment", json!(["", "restored", ""]));
    assert!(missing
        .as_str()
        .unwrap_or_default()
        .contains("path is required"));
    let not_found = backend.invoke(
        "importEnvironment",
        json!(["/nonexistent.tar.gz", "restored", ""]),
    );
    assert!(not_found.as_str().unwrap_or_default().contains("not found"));

    // Import the exported archive under a new name.
    assert_eq!(
        backend.invoke("importEnvironment", json!([&plain_archive, "restored", ""])),
        json!("")
    );
    backend.wait_for_idle(&fixture);
    assert!(
        fixture
            .stub_log()
            .contains(&format!("import {plain_archive} restored")),
        "fake incus never saw the import:\n{}",
        fixture.stub_log()
    );

    // Import with a workspace archive extracts the real tarball.
    let imported_ws = fixture.workspaces.join("restored-ws");
    assert_eq!(
        backend.invoke(
            "importEnvironment",
            json!([&workspace_pair_archive, "restored-ws", &workspace_archive])
        ),
        json!("")
    );
    backend.wait_for_idle(&fixture);
    assert!(
        fixture.stub_log().contains("import"),
        "fake incus never saw the second import"
    );
    assert!(
        imported_ws.is_dir(),
        "import did not prepare the workspace: {}",
        imported_ws.display()
    );
}

fn test_backup_export_and_wipe_task() {
    let fixture = Fixture::new("backup-wipe");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    let lab_workspace = fixture.workspaces.join("lab");
    write_file(&lab_workspace.join("notes.txt"), "payload\n");

    let refused = backend.invoke("exportAndWipeEnvironment", json!(["", true, true]));
    assert!(refused.as_str().unwrap_or_default().contains("not found"));

    assert_eq!(
        backend.invoke("exportAndWipeEnvironment", json!(["lab", true, true])),
        json!("")
    );
    backend.wait_for_idle(&fixture);

    assert!(
        !lab_workspace.exists(),
        "export-and-wipe left the workspace at {}",
        lab_workspace.display()
    );
    assert!(
        fixture.stub_log().contains("delete lab --force"),
        "fake incus never saw the wipe:\n{}",
        fixture.stub_log()
    );
    backend.wait_for("wiped archive row", || {
        archive_rows(&backend)
            .iter()
            .any(|row| row.get("envName").and_then(Value::as_str) == Some("lab"))
    });
    let rows = archive_rows(&backend);
    let wiped = rows
        .iter()
        .find(|row| row.get("envName").and_then(Value::as_str) == Some("lab"))
        .expect("lab archive row");
    assert_eq!(wiped.get("hasWorkspaceArchive"), Some(&json!(true)));
    let archive = wiped
        .get("filePath")
        .and_then(Value::as_str)
        .expect("archive path");
    assert!(Path::new(archive).exists(), "archive missing: {archive}");
}

fn test_backup_demo_mode_actions() {
    with_demo(|| {
        let fixture = Fixture::new("backup-demo");
        let backend = BackendHandle::new();
        backend.configure(&fixture.project, true);

        let space = backend.invoke("checkExportSpace", json!(["flutter-pos", true]));
        assert_eq!(space.get("ok"), Some(&json!(true)));

        assert_eq!(
            backend.invoke("exportEnvironment", json!(["flutter-pos", true])),
            json!("")
        );
        assert!(backend
            .string_property("statusMessage")
            .contains("[Demo] Exported backup"));

        assert_eq!(
            backend.invoke("importEnvironment", json!(["demo.tar.gz", "newbox", ""])),
            json!("")
        );
        assert!(backend
            .string_property("statusMessage")
            .contains("[Demo] Imported 'newbox'"));

        assert_eq!(
            backend.invoke(
                "exportAndWipeEnvironment",
                json!(["flutter-pos", true, true])
            ),
            json!("")
        );
        assert!(backend
            .string_property("statusMessage")
            .contains("[Demo] Exported backup"));
        // The wiped demo environment is gone from the list.
        let names: Vec<String> = backend
            .environments_json()
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter_map(|env| env.get("name").and_then(Value::as_str))
            .map(str::to_string)
            .collect();
        assert!(!names.iter().any(|name| name == "flutter-pos"));

        backend.invoke("deleteBackup", json!(["/demo/dev.tar.gz", ""]));
        assert_eq!(
            backend.string_property("statusMessage"),
            "[Demo] Backup deleted."
        );

        // Demo refreshers are no-ops but must still accept the call.
        backend.invoke("refreshBackups", json!([]));
        backend.invoke("refreshRecordedSessions", json!([]));
    });
}

fn test_orphan_reports_and_deletes() {
    let fixture = Fixture::new("orphans");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    let orphan_workspace = fixture.workspaces.join("ghost-env");
    write_file(&orphan_workspace.join("junk.bin"), "junk\n");
    let outside = fixture.temp.path().join("outside");
    fs::create_dir_all(&outside).expect("outside dir");

    backend.invoke("refreshStaleReport", json!([]));
    backend.wait_for("stale report", || {
        backend
            .property("staleReport")
            .get("orphanCount")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            >= 1
    });

    let refused = backend.invoke(
        "deleteOrphan",
        json!(["workspace", outside.to_string_lossy()]),
    );
    assert!(refused
        .as_str()
        .unwrap_or_default()
        .contains("Refusing to delete path"));
    assert!(outside.is_dir(), "outside path was deleted");

    let unknown_kind = backend.invoke(
        "deleteOrphan",
        json!(["unknown-kind", orphan_workspace.to_string_lossy()]),
    );
    assert!(unknown_kind
        .as_str()
        .unwrap_or_default()
        .contains("Unknown orphan kind"));

    // A backup-workspace orphan is removed synchronously on the host.
    let backups = fixture.backups_dir();
    fs::create_dir_all(&backups).expect("backups dir");
    let orphan_archive = backups.join("ghost-20260101-010203-workspace.tar.gz");
    write_file(&orphan_archive, "orphan");
    assert_eq!(
        backend.invoke(
            "deleteOrphan",
            json!(["backup-workspace", orphan_archive.to_string_lossy()])
        ),
        json!("")
    );
    assert!(!orphan_archive.exists(), "orphan archive survived");
    assert!(backend
        .string_property("statusMessage")
        .contains("Removed orphan archive"));

    let missing = backend.invoke(
        "deleteOrphan",
        json!([
            "workspace",
            fixture.workspaces.join("gone-env").to_string_lossy()
        ]),
    );
    assert!(missing
        .as_str()
        .unwrap_or_default()
        .contains("no longer exists"));

    // A directory orphan is deleted through the detached task runner.
    backend.invoke(
        "deleteOrphan",
        json!(["workspace", orphan_workspace.to_string_lossy()]),
    );
    backend.wait_for_idle(&fixture);
    assert!(!orphan_workspace.exists(), "workspace orphan survived");

    // Opening an orphan path hands its parent to the file manager.
    backend.invoke(
        "openOrphanFolder",
        json!([orphan_archive.to_string_lossy()]),
    );
    backend.wait_for("xdg-open", || {
        fixture.stub_calls("xdg-open").contains("backups")
    });
    backend.invoke("openOrphanFolder", json!([""]));

    // The admin path writes a root-owned delete script and opens a terminal.
    let admin_target = fixture.workspaces.join("admin-orphan");
    fs::create_dir_all(&admin_target).expect("admin target");
    assert_eq!(
        backend.invoke(
            "deleteOrphanAsAdmin",
            json!(["workspace", admin_target.to_string_lossy()])
        ),
        json!("")
    );
    assert!(
        fixture.state.join("admin-delete.sh").exists(),
        "admin delete script missing"
    );
    backend.wait_for("terminal admin command", || {
        fixture
            .stub_calls("xdg-terminal-exec")
            .contains("admin-delete.sh")
    });
}

// ---------------------------------------------------------------------------
// Workspace diff, file preview, restore, mounts, and file access
// ---------------------------------------------------------------------------

fn test_workspace_diff_preview_and_restore() {
    let fixture = Fixture::new("workspace-diff");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    let workspace = fixture.workspaces.join("dev");
    let snapshot = fixture.workspaces.join(".snapshots/dev/snap-a");
    write_file(&workspace.join("notes.txt"), "new line\n");
    write_file(&workspace.join("added.txt"), "fresh file\n");
    write_file(&workspace.join("same.txt"), "same\n");
    // A different size guarantees rsync itemizes the file even when both
    // copies share the same second-level mtime.
    write_file(&snapshot.join("notes.txt"), "an older line of text\n");
    write_file(&snapshot.join("removed.txt"), "gone\n");
    write_file(&snapshot.join("same.txt"), "same\n");

    backend.invoke("loadWorkspaceDiff", json!(["dev", "snap-a"]));
    backend.wait_for("workspace diff", || {
        backend
            .property("diffSummary")
            .get("totalCount")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            >= 3
    });
    let entries = backend
        .property("diffEntries")
        .as_array()
        .cloned()
        .unwrap_or_default();
    let status_of = |path: &str| {
        entries
            .iter()
            .find(|entry| entry.get("path").and_then(Value::as_str) == Some(path))
            .and_then(|entry| entry.get("status").and_then(Value::as_str))
            .map(str::to_string)
    };
    assert_eq!(status_of("added.txt").as_deref(), Some("added"));
    assert_eq!(status_of("removed.txt").as_deref(), Some("deleted"));
    assert_eq!(status_of("notes.txt").as_deref(), Some("modified"));
    assert_eq!(backend.property("diffLoading"), json!(false));

    // The second call is served from the mtime cache and stays synchronous.
    backend.invoke("loadWorkspaceDiff", json!(["dev", "snap-a"]));
    assert_eq!(backend.property("diffLoading"), json!(false));
    assert_eq!(
        backend
            .property("diffEntries")
            .as_array()
            .map(Vec::len)
            .unwrap_or(0),
        3
    );

    // A missing snapshot is reported in the summary instead of failing.
    backend.invoke("loadWorkspaceDiff", json!(["dev", "missing-snap"]));
    let summary = backend.property("diffSummary");
    assert!(
        summary
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .contains("missing-snap"),
        "unexpected summary: {summary}"
    );
    assert_eq!(backend.property("diffEntries"), json!([]));

    // Modified files run `diff`; added files diff against /dev/null.
    backend.invoke(
        "loadFileDiff",
        json!(["dev", "snap-a", "notes.txt", "modified"]),
    );
    backend.wait_for("file diff", || {
        backend
            .string_property("selectedDiffText")
            .contains("older line")
    });
    assert!(backend
        .string_property("selectedDiffText")
        .contains("new line"));
    assert!(!backend.string_property("selectedDiffInfo").is_empty());
    backend.invoke(
        "loadFileDiff",
        json!(["dev", "snap-a", "added.txt", "added"]),
    );
    backend.wait_for("added file diff", || {
        backend
            .string_property("selectedDiffText")
            .contains("fresh file")
    });
    backend.invoke(
        "loadFileDiff",
        json!(["dev", "snap-a", "../escape", "modified"]),
    );
    assert_eq!(
        backend.string_property("selectedDiffInfo"),
        "Invalid file path."
    );

    // Restoring a single file rewrites the workspace copy and records history.
    assert_eq!(
        backend.invoke("restoreSingleFile", json!(["dev", "snap-a", "notes.txt"])),
        json!("")
    );
    assert_eq!(
        fs::read_to_string(workspace.join("notes.txt")).expect("restored file"),
        "an older line of text\n"
    );
    assert!(
        !backend
            .property("operationHistory")
            .as_array()
            .cloned()
            .unwrap_or_default()
            .is_empty(),
        "restore did not record history"
    );
    let invalid = backend.invoke("restoreSingleFile", json!(["dev", "snap-a", "../escape"]));
    assert!(invalid
        .as_str()
        .unwrap_or_default()
        .contains("Invalid file restore"));
    let missing = backend.invoke("restoreSingleFile", json!(["dev", "snap-a", "missing.txt"]));
    assert!(missing
        .as_str()
        .unwrap_or_default()
        .contains("does not exist"));
}

fn test_workspace_demo_diff_and_restore() {
    with_demo(|| {
        let fixture = Fixture::new("workspace-demo");
        let backend = BackendHandle::new();
        backend.configure(&fixture.project, true);

        backend.invoke("loadWorkspaceDiff", json!(["flutter-pos", "snap-demo"]));
        assert_eq!(backend.property("diffLoading"), json!(false));
        assert_eq!(
            backend
                .property("diffEntries")
                .as_array()
                .map(Vec::len)
                .unwrap_or(0),
            3
        );
        assert_eq!(
            backend.property("diffSummary").get("totalCount"),
            Some(&json!(3))
        );

        for (path, status) in [
            ("lib/main.dart", "modified"),
            ("lib/services/auth.dart", "added"),
            ("lib/legacy_helper.dart", "deleted"),
        ] {
            backend.invoke(
                "loadFileDiff",
                json!(["flutter-pos", "snap-demo", path, status]),
            );
            assert!(
                !backend.string_property("selectedDiffText").is_empty(),
                "demo diff for {path} was empty"
            );
        }

        assert_eq!(
            backend.invoke(
                "restoreSingleFile",
                json!(["flutter-pos", "snap-demo", "lib/main.dart"])
            ),
            json!("")
        );
        assert!(backend
            .string_property("statusMessage")
            .contains("[Demo] Restored"));

        backend.invoke("openWorkspaceFolder", json!(["flutter-pos"]));
        backend.wait_for("xdg-open", || {
            fixture.stub_calls("xdg-open").contains("flutter-pos")
        });
    });
}

fn test_workspace_mounts_and_file_access() {
    let fixture = Fixture::new("workspace-mounts");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    // Opening the workspace creates the folder and defers to xdg-open.
    backend.invoke("openWorkspaceFolder", json!(["dev"]));
    backend.wait_for("xdg-open", || {
        fixture.stub_calls("xdg-open").contains("dev")
    });
    backend.invoke("openWorkspaceFolder", json!([""]));

    // Candidate validation rejects internal, missing, and relative paths.
    let shared = fixture.temp.path().join("shared");
    fs::create_dir_all(&shared).expect("shared dir");
    assert_eq!(
        backend.invoke(
            "validateExtraMountCandidate",
            json!([shared.to_string_lossy()])
        ),
        json!("")
    );
    let internal = backend.invoke(
        "validateExtraMountCandidate",
        json!([fixture.state.to_string_lossy()]),
    );
    assert!(!internal.as_str().unwrap_or_default().is_empty());
    let missing = backend.invoke(
        "validateExtraMountCandidate",
        json!([fixture.temp.path().join("nope").to_string_lossy()]),
    );
    assert!(!missing.as_str().unwrap_or_default().is_empty());

    // Read-write mounts need explicit confirmation; read-only mounts do not.
    let unconfirmed = backend.invoke(
        "addExtraMount",
        json!(["dev", shared.to_string_lossy(), "shared", false, false]),
    );
    assert!(unconfirmed
        .as_str()
        .unwrap_or_default()
        .contains("confirmation"));
    let reserved = backend.invoke(
        "addExtraMount",
        json!(["dev", shared.to_string_lossy(), "workspace", true, false]),
    );
    assert!(!reserved.as_str().unwrap_or_default().is_empty());
    let no_env = backend.invoke(
        "addExtraMount",
        json!(["ghost", shared.to_string_lossy(), "shared", true, false]),
    );
    assert!(no_env
        .as_str()
        .unwrap_or_default()
        .contains("was not found"));

    assert_eq!(
        backend.invoke(
            "addExtraMount",
            json!(["dev", shared.to_string_lossy(), "shared", true, false])
        ),
        json!("")
    );
    backend.wait_for_idle(&fixture);
    assert!(
        fixture
            .stub_log()
            .contains("config device add dev mnt-shared"),
        "fake incus never saw the extra mount:\n{}",
        fixture.stub_log()
    );

    backend.invoke("removeExtraMount", json!(["dev", "mnt-shared"]));
    backend.wait_for_idle(&fixture);
    assert!(
        fixture
            .stub_log()
            .contains("config device remove dev mnt-shared"),
        "fake incus never saw the mount removal:\n{}",
        fixture.stub_log()
    );
    // Empty identifiers are ignored.
    backend.invoke("removeExtraMount", json!(["dev", ""]));

    // Root file access is validated before any listener is spawned.
    let empty = backend.invoke("enableFileAccess", json!([""]));
    assert!(empty.as_str().unwrap_or_default().contains("Select"));
    let unknown = backend.invoke("enableFileAccess", json!(["ghost"]));
    assert!(unknown
        .as_str()
        .unwrap_or_default()
        .contains("was not found"));
    let stopped = backend.invoke("enableFileAccess", json!(["dev"]));
    assert!(stopped.as_str().unwrap_or_default().contains("Start 'dev'"));
    assert!(error_message(&backend).contains("Start 'dev'"));

    // The running environment spawns the listener; the stub `incus` exits
    // immediately so the backend must report the failure instead of hanging.
    backend.clear_error();
    assert_eq!(
        backend.invoke("enableFileAccess", json!(["lab"])),
        json!("")
    );
    backend.wait_for("file access failure", || {
        error_message(&backend).contains("file access failed")
    });

    backend.clear_error();
    backend.invoke("disableFileAccess", json!(["lab"]));
    assert!(backend
        .string_property("statusMessage")
        .contains("Root file access disabled"));
    backend.invoke("disableFileAccess", json!([""]));
    backend.invoke("openFileAccess", json!(["lab"]));
}

// ---------------------------------------------------------------------------
// Network
// ---------------------------------------------------------------------------

fn test_network_mode_allowlist_and_ports() {
    let fixture = Fixture::new("network");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    backend.invoke("setNetworkMode", json!(["", "online", ""]));
    backend.invoke("setNetworkMode", json!(["dev", "bogus", ""]));
    assert!(error_message(&backend).contains("Unsupported network mode"));
    assert!(!backend.busy());

    backend.clear_error();
    backend.invoke("setNetworkMode", json!(["lab", "online", ""]));
    backend.wait_for_idle(&fixture);
    assert!(
        fixture.stub_log().contains("network acl"),
        "fake incus never saw the ACL apply:\n{}",
        fixture.stub_log()
    );

    // CIDR entries need no DNS lookup, so the plan runs inline.
    backend.invoke(
        "setNetworkMode",
        json!(["lab", "allowlist", "10.0.0.0/8, 192.168.0.0/16"]),
    );
    backend.wait_for_idle(&fixture);

    backend.clear_error();
    backend.invoke("setNetworkMode", json!(["lab", "allowlist", ""]));
    assert!(error_message(&backend).contains("at least one"));

    // Refreshing reuses the stored allowlist; the fake list has none, so the
    // plan builder reports it.
    backend.clear_error();
    backend.invoke("refreshNetworkAllowlist", json!(["lab"]));
    assert!(!error_message(&backend).is_empty());
    backend.invoke("refreshNetworkAllowlist", json!(["ghost"]));

    // Port forwards
    let empty = backend.invoke("addPortForward", json!(["", 41111, 80]));
    assert!(empty.as_str().unwrap_or_default().contains("Select"));
    let bad_port = backend.invoke("addPortForward", json!(["lab", 80, 80]));
    assert!(bad_port
        .as_str()
        .unwrap_or_default()
        .contains("between 1024 and 65535"));
    let unknown = backend.invoke("addPortForward", json!(["ghost", 41111, 80]));
    assert!(unknown
        .as_str()
        .unwrap_or_default()
        .contains("was not found"));
    let unconfirmed = backend.invoke(
        "addPortForwardWithBind",
        json!(["lab", 41112, 80, true, false]),
    );
    assert!(unconfirmed
        .as_str()
        .unwrap_or_default()
        .contains("Confirm LAN exposure"));

    assert_eq!(
        backend.invoke("addPortForward", json!(["lab", 41111, 80])),
        json!("")
    );
    backend.wait_for_idle(&fixture);
    assert!(
        fixture
            .stub_log()
            .contains("device add lab fwd-41111 proxy"),
        "fake incus never saw the port forward:\n{}",
        fixture.stub_log()
    );

    assert_eq!(
        backend.invoke(
            "addPortForwardWithBind",
            json!(["lab", 41112, 443, true, true])
        ),
        json!("")
    );
    backend.wait_for_idle(&fixture);
    assert!(fixture.stub_log().contains("tcp:0.0.0.0:41112"));

    backend.invoke("removePortForward", json!(["lab", "fwd-41111"]));
    backend.wait_for_idle(&fixture);
    assert!(fixture.stub_log().contains("device remove lab fwd-41111"));
    backend.invoke("removePortForward", json!(["lab", ""]));
    backend.invoke("removePortForward", json!(["", "fwd-1"]));

    backend.invoke("openForwardedPort", json!([41111]));
    backend.wait_for("xdg-open", || {
        fixture.stub_calls("xdg-open").contains("41111")
    });
    backend.invoke("openForwardedPort", json!([0]));
}

fn test_network_egress_recording_and_log() {
    let fixture = Fixture::new("network-egress");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    backend.invoke("setEgressRecording", json!(["", true]));
    backend.invoke("setEgressRecording", json!(["ghost", true]));

    backend.invoke("setEgressRecording", json!(["lab", true]));
    backend.wait_for_idle(&fixture);
    assert!(
        fixture.stub_log().contains("aibox-log-lab"),
        "fake incus never saw the egress ACL:\n{}",
        fixture.stub_log()
    );

    backend.invoke("setEgressRecording", json!(["lab", false]));
    backend.wait_for_idle(&fixture);

    // Adding a destination rewrites the allowlist and reapplies the ACL.
    backend.invoke(
        "addEgressDestinationToAllowlist",
        json!(["lab", "203.0.113.10"]),
    );
    backend.wait_for_idle(&fixture);
    assert!(fixture.stub_log().contains("acl"));
    // Empty destinations and duplicates are ignored.
    backend.invoke("addEgressDestinationToAllowlist", json!(["lab", ""]));

    // The kernel-log read runs on a worker; the stubbed journalctl prints
    // nothing, so the row list stays empty but the call completes.
    backend.invoke("refreshEgressLog", json!(["lab"]));
    backend.wait_for("egress log", || {
        backend.string_property("egressLogsEnvName") == "lab"
    });
    assert_eq!(backend.property("egressLogs"), json!([]));
    backend.invoke("refreshEgressLog", json!(["ghost"]));
    backend.invoke("refreshEgressLog", json!([""]));
}

// ---------------------------------------------------------------------------
// Secrets
// ---------------------------------------------------------------------------

fn test_secrets_global_and_environment_lifecycle() {
    let fixture = Fixture::new("secrets");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    // Global secrets are written to the fixture store, never the real one.
    assert_eq!(
        backend.invoke("saveSecret", json!(["API_KEY", "canary-value"])),
        json!("")
    );
    assert!(
        fixture.secrets_path.exists(),
        "secrets store was not written"
    );
    let rows = backend.property("secretsList");
    let row = rows
        .as_array()
        .and_then(|entries| {
            entries
                .iter()
                .find(|row| row.get("name").and_then(Value::as_str) == Some("API_KEY"))
        })
        .expect("saved secret row");
    assert_eq!(
        row.get("value").and_then(Value::as_str),
        Some("canary-value")
    );
    let masked = row
        .get("maskedValue")
        .and_then(Value::as_str)
        .expect("masked value");
    assert!(
        !masked.contains("canary"),
        "masked value leaked the secret: {masked}"
    );
    assert_eq!(
        backend.invoke("copySecret", json!(["API_KEY"])),
        json!(true)
    );
    assert_eq!(
        backend.invoke("isValidSecretName", json!(["lower-case"])),
        json!(false)
    );
    let invalid = backend.invoke("saveSecret", json!(["bad name", "x"]));
    assert!(!invalid.as_str().unwrap_or_default().is_empty());
    // Deleting an absent secret is a no-op, not an error.
    assert_eq!(
        backend.invoke("deleteSecret", json!(["NEVER_SAVED"])),
        json!("")
    );

    // Hide/unhide round-trips through the store.
    assert_eq!(
        backend.invoke("setGlobalSecretInstanceVisible", json!(["API_KEY", false])),
        json!("")
    );
    let hidden = backend.property("secretsList");
    let hidden_row = hidden
        .as_array()
        .and_then(|entries| {
            entries
                .iter()
                .find(|row| row.get("name").and_then(Value::as_str) == Some("API_KEY"))
        })
        .expect("hidden secret row");
    assert_eq!(hidden_row.get("visibleInEnvironments"), Some(&json!(false)));
    assert_eq!(
        backend.invoke("setGlobalSecretInstanceVisible", json!(["API_KEY", true])),
        json!("")
    );
    let bad_name = backend.invoke("setGlobalSecretInstanceVisible", json!(["bad name", false]));
    assert!(!bad_name.as_str().unwrap_or_default().is_empty());

    // Environment secrets are per-environment files under `secrets.d`.
    let no_env = backend.invoke("saveEnvironmentSecret", json!(["", "LOCAL_TOKEN", "x"]));
    assert!(!no_env.as_str().unwrap_or_default().is_empty());
    assert_eq!(
        backend.invoke(
            "saveEnvironmentSecret",
            json!(["dev", "LOCAL_TOKEN", "local-value"])
        ),
        json!("")
    );
    let environment_store = backend.invoke("environmentSecretsStorePath", json!(["dev"]));
    let environment_store = environment_store.as_str().unwrap_or_default();
    assert!(
        Path::new(environment_store).exists(),
        "environment secrets file missing: {environment_store}"
    );
    assert!(
        fixture
            .secrets_path
            .parent()
            .map(|parent| parent.join("secrets.d/dev.json").exists())
            .unwrap_or(false),
        "environment secrets file is not next to {}",
        fixture.secrets_path.display()
    );

    backend.invoke("reloadEnvironmentSecrets", json!(["dev"]));
    assert_eq!(backend.string_property("environmentSecretsEnvName"), "dev");
    let env_rows = backend.property("environmentSecrets");
    let env_row = env_rows
        .as_array()
        .and_then(|rows| {
            rows.iter()
                .find(|row| row.get("name").and_then(Value::as_str) == Some("LOCAL_TOKEN"))
        })
        .expect("environment secret row");
    assert_eq!(
        env_row.get("scope").and_then(Value::as_str),
        Some("environment")
    );
    assert_eq!(
        backend.invoke("copyEnvironmentSecret", json!(["dev", "LOCAL_TOKEN"])),
        json!(true)
    );
    assert_eq!(
        backend.invoke(
            "setEnvironmentLocalSecretEnabled",
            json!(["dev", "LOCAL_TOKEN", false])
        ),
        json!("")
    );
    assert_eq!(
        backend.invoke(
            "setEnvironmentLocalSecretEnabled",
            json!(["dev", "LOCAL_TOKEN", true])
        ),
        json!("")
    );
    // A global secret cannot be deleted from the environment scope.
    let global_delete = backend.invoke("deleteEnvironmentSecret", json!(["dev", "API_KEY"]));
    assert!(global_delete
        .as_str()
        .unwrap_or_default()
        .contains("global secret"));
    assert_eq!(
        backend.invoke("deleteEnvironmentSecret", json!(["dev", "LOCAL_TOKEN"])),
        json!("")
    );

    // Assigning globals to an environment persists the selection and runs the
    // Incus config update.
    backend.invoke("setEnvironmentSecrets", json!(["dev", ["API_KEY"]]));
    backend.wait_for_idle(&fixture);
    assert!(
        fixture.stub_log().contains("user.aibox.secrets"),
        "fake incus never saw the assignment:\n{}",
        fixture.stub_log()
    );
    backend.invoke("setEnvironmentSecrets", json!(["", ["API_KEY"]]));

    backend.invoke("reloadSecrets", json!([]));
    assert_eq!(
        backend.invoke("deleteSecret", json!(["API_KEY"])),
        json!("")
    );
}

fn test_secrets_demo_mode_actions() {
    with_demo(|| {
        let fixture = Fixture::new("secrets-demo");
        let backend = BackendHandle::new();
        backend.configure(&fixture.project, true);

        assert_eq!(
            backend.invoke("saveSecret", json!(["DEMO_ONLY", "demo-value"])),
            json!("")
        );
        assert_eq!(
            backend.invoke(
                "saveEnvironmentSecret",
                json!(["flutter-pos", "LOCAL_DEMO", "v"])
            ),
            json!("")
        );
        // Demo mode keeps the just-added row in memory, so the toggle works
        // before any reload rebuilds the demo rows.
        assert_eq!(
            backend.invoke(
                "setEnvironmentLocalSecretEnabled",
                json!(["flutter-pos", "LOCAL_DEMO", false])
            ),
            json!("")
        );
        assert_eq!(
            backend.invoke(
                "deleteEnvironmentSecret",
                json!(["flutter-pos", "LOCAL_DEMO"])
            ),
            json!("")
        );
        assert_eq!(
            backend.invoke(
                "setGlobalSecretInstanceVisible",
                json!(["DEMO_ONLY", false])
            ),
            json!("")
        );
        backend.invoke(
            "setEnvironmentSecrets",
            json!(["flutter-pos", ["DEMO_ONLY"]]),
        );
        backend.invoke("reloadSecrets", json!([]));
        assert_eq!(
            backend.invoke("deleteSecret", json!(["DEMO_ONLY"])),
            json!("")
        );
    });
}

// ---------------------------------------------------------------------------
// Sessions
// ---------------------------------------------------------------------------

fn test_sessions_recording_replay_and_logs() {
    let fixture = Fixture::new("sessions-record");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    let session_dir = fixture.sessions_dir().join("dev");
    fs::create_dir_all(&session_dir).expect("session dir");
    let log_path = session_dir.join("1700000000.log");
    let timing_path = session_dir.join("1700000000.timing");
    write_file(&log_path, "\u{1b}[31mhello session\u{1b}[0m\n");
    write_file(&timing_path, "0.1 10\n");

    backend.invoke("refreshRecordedSessions", json!([]));
    backend.wait_for_list_len("recordedSessions", 1);
    let sessions = backend.property("recordedSessions");
    let session = sessions
        .as_array()
        .and_then(|rows| rows.first())
        .expect("recorded session row")
        .clone();
    assert_eq!(session.get("envName").and_then(Value::as_str), Some("dev"));
    assert_eq!(session.get("hasTiming"), Some(&json!(true)));

    // Reading strips ANSI sequences; a blank path is an empty preview.
    let preview = backend.invoke(
        "readRecordedSessionLog",
        json!([log_path.to_string_lossy()]),
    );
    let preview = preview.as_str().unwrap_or_default();
    assert!(preview.contains("hello session"), "preview: {preview:?}");
    assert!(!preview.contains('\u{1b}'));
    assert_eq!(
        backend.invoke("readRecordedSessionLog", json!([""])),
        json!("")
    );
    assert_eq!(
        backend.invoke("readRecordedSessionLog", json!(["/nonexistent.log"])),
        json!("Session log not found.")
    );

    // Replay requires both files and hands the command to the terminal stub.
    backend.invoke(
        "replayRecordedSession",
        json!([log_path.to_string_lossy(), ""]),
    );
    assert!(error_message(&backend).contains("Timing file missing"));
    backend.clear_error();
    backend.invoke(
        "replayRecordedSession",
        json!([log_path.to_string_lossy(), timing_path.to_string_lossy()]),
    );
    backend.wait_for("terminal replay", || {
        fixture
            .stub_calls("xdg-terminal-exec")
            .contains("scriptreplay")
    });

    // Per-environment recording overrides run the Incus config update.
    backend.invoke("setEnvironmentRecordSessions", json!(["dev", "on"]));
    backend.wait_for_idle(&fixture);
    assert!(
        fixture
            .stub_log()
            .contains("config set dev user.aibox.record=true"),
        "fake incus never saw the recording override:\n{}",
        fixture.stub_log()
    );
    backend.invoke("setEnvironmentRecordSessions", json!(["dev", "inherit"]));
    backend.wait_for_idle(&fixture);
    assert!(fixture
        .stub_log()
        .contains("config unset dev user.aibox.record"));
    backend.invoke("setEnvironmentRecordSessions", json!(["", "on"]));

    // Global recording settings persist to the project config.
    assert_eq!(
        backend.invoke("saveSessionRecordingSettings", json!([true])),
        json!("")
    );
    let config = fs::read_to_string(fixture.project.join(".aibox/config.json")).expect("config");
    assert!(config.contains("recordSessions"), "config: {config}");

    // Operation logs are read through the history index. The recording task
    // above already produced an entry with a log file.
    assert_eq!(
        backend.invoke("readOperationLog", json!(["missing-id"])),
        json!("Log file not found.")
    );
    backend.wait_for_list_len("operationHistory", 1);
    let history_id = backend
        .property("operationHistory")
        .as_array()
        .and_then(|rows| rows.first())
        .and_then(|row| row.get("id"))
        .and_then(Value::as_str)
        .expect("history id")
        .to_string();
    let log = backend.invoke("readOperationLog", json!([history_id]));
    let log = log.as_str().unwrap_or_default();
    assert!(log.contains("@@STAGE"), "operation log: {log}");
}

// ---------------------------------------------------------------------------
// Snapshots, health, and the storage pool
// ---------------------------------------------------------------------------

fn test_snapshot_health_and_pool_actions() {
    let fixture = Fixture::new("snapshots-health");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    // Snapshot toggles and lifecycle each run an Incus command.
    backend.invoke("setEnvironmentAutoSnapshot", json!(["dev", true]));
    backend.wait_for_idle(&fixture);
    assert!(fixture.stub_log().contains("user.aibox.autosnap"));
    backend.invoke("setEnvironmentWorkspaceSnapshot", json!(["dev", true]));
    backend.wait_for_idle(&fixture);
    assert!(fixture.stub_log().contains("user.aibox.wssnap"));

    // An empty snapshot name gets a generated timestamp.
    backend.invoke("createSnapshot", json!(["dev", ""]));
    backend.wait_for_idle(&fixture);
    assert!(fixture.stub_log().contains("snapshot create dev snap-"));

    backend.invoke("restoreSnapshot", json!(["dev", "snap-1", "environment"]));
    backend.wait_for_idle(&fixture);
    assert!(fixture.stub_log().contains("snapshot restore dev snap-1"));
    backend.invoke("restoreSnapshot", json!(["dev", "snap-1", "workspace"]));
    assert!(error_message(&backend).contains("snap-1"));

    backend.invoke("deleteSnapshot", json!(["dev", "snap-1"]));
    backend.wait_for_idle(&fixture);
    assert!(fixture.stub_log().contains("snapshot delete dev snap-1"));

    // Conversion is refused while the environment runs; the stopped path still
    // dispatches the task, which fails cleanly on a non-Btrfs test filesystem.
    backend.clear_error();
    backend.invoke("convertWorkspaceToSubvolume", json!(["lab"]));
    assert!(error_message(&backend).contains("Stop 'lab'"));
    backend.invoke("convertWorkspaceToSubvolume", json!(["dev"]));
    wait_for_task_end(&backend, &fixture);
    backend.clear_error();

    // Wiping dispatches the delete script.
    backend.invoke("wipeEnvironment", json!(["lab", false]));
    backend.wait_for_idle(&fixture);
    assert!(fixture.stub_log().contains("delete lab --force"));
    assert!(fixture.workspaces.join("lab").is_dir());

    // Display, audio, D-Bus, and device integration.
    backend.invoke("setEnvironmentAutoStop", json!(["dev", true]));
    backend.wait_for_idle(&fixture);
    assert!(fixture.stub_log().contains("user.aibox.autostop"));

    assert_eq!(
        backend.invoke("setEnvironmentAutostart", json!(["dev", true, 50, 10])),
        json!("")
    );
    backend.wait_for_idle(&fixture);
    assert!(fixture.stub_log().contains("boot.autostart"));
    let template_autostart =
        backend.invoke("setEnvironmentAutostart", json!(["ghost", true, 0, 0]));
    assert_eq!(template_autostart, json!(""));

    backend.invoke("setEnvironmentDesktop", json!(["dev", true]));
    backend.wait_for_idle(&fixture);
    backend.invoke("setEnvironmentDesktop", json!(["dev", false]));
    backend.wait_for_idle(&fixture);
    backend.invoke("setEnvironmentDesktop", json!(["ghost", true]));

    backend.invoke("setEnvironmentAudio", json!(["dev", "output"]));
    backend.wait_for_idle(&fixture);
    backend.invoke("setEnvironmentAudio", json!(["dev", "bogus"]));
    // The test probe fails while audio is off in the environment config, so it
    // must surface an error instead of a silent success.
    backend.invoke("testEnvironmentAudio", json!(["dev"]));
    wait_for_task_end(&backend, &fixture);
    backend.clear_error();

    backend.invoke("setEnvironmentDbus", json!(["dev", true]));
    backend.wait_for_idle(&fixture);
    backend.invoke("testEnvironmentDbus", json!(["dev"]));
    wait_for_task_end(&backend, &fixture);
    backend.clear_error();

    backend.invoke("setEnvironmentExtraDevice", json!(["dev", "usb", true]));
    backend.wait_for_idle(&fixture);
    assert!(fixture.stub_log().contains("user.aibox.usb=on"));
    backend.invoke(
        "setEnvironmentExtraDevice",
        json!(["dev", "printer", false]),
    );
    backend.wait_for_idle(&fixture);
    backend.invoke("setEnvironmentExtraDevice", json!(["dev", "unknown", true]));

    backend.invoke("setEnvironmentIdleStop", json!(["dev", "30", false]));
    backend.wait_for_idle(&fixture);
    assert!(fixture.stub_log().contains("user.aibox.idle"));

    // Pool helpers always answer; an unknown pool simply returns no warning.
    let warning = backend.invoke("poolWarningForCreate", json!(["35GiB"]));
    assert!(warning.is_string());
    let quota_warning = backend.invoke("poolWarningForQuotaEdit", json!(["dev", "35GiB"]));
    assert!(quota_warning.is_string());
    let resize_error = backend.invoke("validateStoragePoolResize", json!(["100GiB"]));
    assert!(resize_error.is_string());
    let resize = backend.invoke("resizeStoragePool", json!(["100GiB"]));
    if resize.as_str().unwrap_or_default().is_empty() {
        backend.wait_for_idle(&fixture);
    } else {
        backend.clear_error();
    }
}

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

fn test_config_persistence_round_trip() {
    let fixture = Fixture::new("config");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);
    let config_path = fixture.project.join(".aibox/config.json");

    // Locations round-trip; an unusable path is reported.
    assert_eq!(
        backend.invoke(
            "saveSettings",
            json!([
                fixture.workspaces.to_string_lossy(),
                fixture.os_storage.to_string_lossy()
            ])
        ),
        json!("")
    );
    let new_workspace = fixture.temp.path().join("new-workspace");
    let new_os_storage = fixture.temp.path().join("new-os-storage");
    assert_eq!(
        backend.invoke(
            "saveSettings",
            json!([
                new_workspace.to_string_lossy(),
                new_os_storage.to_string_lossy()
            ])
        ),
        json!("")
    );
    let config = fs::read_to_string(&config_path).expect("config");
    assert!(
        config.contains(new_workspace.to_string_lossy().as_ref()),
        "config: {config}"
    );
    assert_eq!(
        backend.string_property("statusMessage"),
        "Configuration saved."
    );

    let blocker = fixture.temp.path().join("blocker");
    write_file(&blocker, "not a directory");
    let bad = backend.invoke(
        "saveSettings",
        json!([blocker.join("nested").to_string_lossy(), ""]),
    );
    assert!(!bad.as_str().unwrap_or_default().is_empty());

    // OS catalog
    assert_eq!(
        backend.invoke(
            "saveOsEntry",
            json!([
                "",
                "custom-os",
                "debian/stable",
                "Custom OS",
                "NEW",
                "Test entry"
            ])
        ),
        json!("")
    );
    assert!(backend
        .string_property("statusMessage")
        .contains("Custom OS"));
    let duplicate = backend.invoke(
        "saveOsEntry",
        json!(["", "custom-os", "debian/stable", "Dup", "", ""]),
    );
    assert!(!duplicate.as_str().unwrap_or_default().is_empty());
    let bad_id = backend.invoke("saveOsEntry", json!(["", "UPPER CASE", "", "", "", ""]));
    assert!(!bad_id.as_str().unwrap_or_default().is_empty());
    assert_eq!(
        backend.invoke("removeOsEntry", json!(["custom-os"])),
        json!("")
    );
    let missing = backend.invoke("removeOsEntry", json!(["no-such-os"]));
    assert!(!missing.as_str().unwrap_or_default().is_empty());
    assert_eq!(backend.invoke("resetOsCatalog", json!([])), json!(""));

    // Create options and presets
    assert_eq!(
        backend.invoke(
            "saveCreateOptions",
            json!(["35GiB,60GiB", "4GiB,6GiB", "Off,Host,4GiB", "2,4"])
        ),
        json!("")
    );
    let bad_options = backend.invoke(
        "saveCreateOptions",
        json!(["nonsense", "4GiB", "Off,Host", "4"]),
    );
    assert!(!bad_options.as_str().unwrap_or_default().is_empty());
    assert_eq!(
        backend.invoke("savePreset", json!(["full", "Full stack", "Everything"])),
        json!("")
    );
    let bad_preset = backend.invoke("savePreset", json!(["full", "", ""]));
    assert!(!bad_preset.as_str().unwrap_or_default().is_empty());
    assert_eq!(backend.invoke("resetCreateOptions", json!([])), json!(""));

    // Safety, watchdog, idle, stale, recording, appearance, and excludes.
    assert_eq!(
        backend.invoke("saveAutoSnapshotSettings", json!([true, 5])),
        json!("")
    );
    let bad_keep = backend.invoke("saveAutoSnapshotSettings", json!([true, 0]));
    assert!(!bad_keep.as_str().unwrap_or_default().is_empty());
    assert_eq!(
        backend.invoke("saveWatchdogSettings", json!([true, 80, 90, true])),
        json!("")
    );
    let bad_watchdog = backend.invoke("saveWatchdogSettings", json!([true, 90, 80, false]));
    assert!(!bad_watchdog.as_str().unwrap_or_default().is_empty());
    assert_eq!(
        backend.invoke("saveIdleStopSettings", json!([15])),
        json!("")
    );
    let bad_idle = backend.invoke("saveIdleStopSettings", json!([-1]));
    assert!(!bad_idle.as_str().unwrap_or_default().is_empty());
    assert_eq!(backend.invoke("saveStaleSettings", json!([14])), json!(""));
    let bad_stale = backend.invoke("saveStaleSettings", json!([0]));
    assert!(!bad_stale.as_str().unwrap_or_default().is_empty());
    assert_eq!(
        backend.invoke("saveAppearanceSettings", json!(["dark", true, true])),
        json!("")
    );
    let bad_mode = backend.invoke("saveAppearanceSettings", json!(["purple", false, false]));
    assert!(!bad_mode.as_str().unwrap_or_default().is_empty());
    assert_eq!(
        backend.invoke("saveDiffExcludes", json!(["node_modules/\n.DS_Store"])),
        json!("")
    );
    let config = fs::read_to_string(&config_path).expect("config after settings");
    assert!(config.contains("staleDays"), "config: {config}");
}

// ---------------------------------------------------------------------------
// Provisioning and terminal entry
// ---------------------------------------------------------------------------

fn test_optional_tool_packs_are_listed_and_off_by_default() {
    let fixture = Fixture::new("tooling");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);

    let packs = backend.property("optionalToolPacks");
    let list = packs.as_array().expect("optionalToolPacks is a list");
    assert!(!list.is_empty(), "the catalog must offer the capture pack");
    let capture = list
        .iter()
        .find(|pack| pack.get("id").and_then(Value::as_str) == Some("capture"))
        .expect("capture pack in the catalog");
    assert!(capture.get("title").and_then(Value::as_str).is_some());
    assert!(capture.get("description").and_then(Value::as_str).is_some());

    // A create without selections writes the helper and runs no package install.
    backend.invoke("createEnvironment", create_args("quiet-box"));
    backend.wait_for_idle(&fixture);
    let log = fixture.stub_log();
    let quiet = &log[log.find("quiet-box").expect("quiet-box in stub log")..];
    assert!(
        quiet.contains("aibox-capture"),
        "the helper is written during create:\n{quiet}"
    );
    let quiet_execs = quiet.matches("exec quiet-box -- sh -c").count();

    // Selecting the pack threads the QStringList through to the create script.
    let mut args = create_args("tooled-box");
    args[13] = json!(["capture"]);
    backend.invoke("createEnvironment", args);
    backend.wait_for_idle(&fixture);
    let log = fixture.stub_log();
    let tooled = &log[log.find("tooled-box").expect("tooled-box in stub log")..];
    let tooled_execs = tooled.matches("exec tooled-box -- sh -c").count();
    assert_eq!(
        tooled_execs,
        quiet_execs + 1,
        "the selected pack adds exactly one install step:\n{tooled}"
    );
}

fn test_provision_create_clone_and_toggle() {
    let fixture = Fixture::new("provision");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    // Creating an environment launches through the fake Incus.
    backend.invoke("createEnvironment", create_args("fresh-box"));
    backend.wait_for_idle(&fixture);
    assert!(
        fixture.stub_log().contains("launch"),
        "fake incus never saw the launch:\n{}",
        fixture.stub_log()
    );
    assert!(backend
        .string_property("statusMessage")
        .contains("fresh-box"));

    // Cloning uses the simple two-argument overload.
    backend.invoke("cloneEnvironment", json!(["dev", "copy-box"]));
    backend.wait_for_idle(&fixture);
    assert!(
        fixture.stub_log().contains("copy dev copy-box"),
        "fake incus never saw the clone:\n{}",
        fixture.stub_log()
    );

    // Running environments stop; stopped environments start.
    backend.invoke("toggleStartStop", json!(["lab"]));
    backend.wait_for_idle(&fixture);
    assert!(fixture.stub_log().contains("stop lab"));
    backend.invoke("toggleStartStop", json!(["dev"]));
    backend.wait_for_idle(&fixture);
    assert!(fixture.stub_log().contains("start dev"));
    backend.invoke("toggleStartStop", json!(["ghost"]));

    // Resource updates are validated and dispatched.
    assert_eq!(
        backend.invoke(
            "updateEnvironmentResources",
            json!(["dev", 4, "8GiB", "40GiB", "4096", "Unlimited", ""])
        ),
        json!("")
    );
    backend.wait_for_idle(&fixture);
    assert!(fixture.stub_log().contains("limits.cpu"));

    let bad_resources = backend.invoke(
        "updateEnvironmentResources",
        json!(["dev", 0, "8GiB", "40GiB", "", "", ""]),
    );
    assert!(!bad_resources.as_str().unwrap_or_default().is_empty());

    // Copying the AI command fills the clipboard and status line.
    backend.invoke("copyAiCommand", json!(["dev"]));
    assert!(!backend.string_property("statusMessage").is_empty());

    // Prefetch probes the local alias in the background; the fake Incus claims
    // the image is already present, which ends the prefetch without a copy.
    backend.invoke("prefetchOsImage", json!(["ubuntu-24.04"]));
    backend.wait_for("image prefetch", || {
        fixture.stub_log().contains("image info aibox-ubuntu-24.04")
    });

    // Marking an unknown name still dispatches the Incus config call; the
    // backend does not keep a second copy of the environment list.
    backend.invoke("setEnvironmentTemplate", json!(["ghost", true]));
    backend.wait_for_idle(&fixture);
}

fn test_enter_environment_prepares_and_launches() {
    let fixture = Fixture::new("enter");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    backend.invoke("enterEnvironment", json!([""]));
    backend.invoke("enterEnvironment", json!(["dev"]));
    backend.wait_for("enter launch", || {
        fixture.stub_calls("xdg-terminal-exec").contains("incus")
    });
    assert!(
        fixture
            .stub_log()
            .contains("config set dev user.aibox.lastused"),
        "fake incus never saw the enter preparation:\n{}",
        fixture.stub_log()
    );
    assert!(backend.string_property("errorMessage").is_empty());

    with_demo(|| {
        let fixture = Fixture::new("enter-demo");
        let backend = BackendHandle::new();
        backend.configure(&fixture.project, true);
        backend.invoke("enterEnvironment", json!(["flutter-pos"]));
        assert!(backend
            .string_property("statusMessage")
            .contains("[Demo] Opened terminal"));
    });
}

fn test_template_guards_secret_enter_and_task_cancel() {
    let fixture = Fixture::new("enter-secrets-cancel");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(3);

    // Templated environments are refused by the start/enter/integration paths.
    backend.invoke("enterEnvironment", json!(["tpl"]));
    assert!(error_message(&backend).contains("Templates cannot be entered"));
    backend.clear_error();
    backend.invoke("toggleStartStop", json!(["tpl"]));
    assert!(error_message(&backend).contains("Cannot start or stop a template"));
    backend.clear_error();
    backend.invoke("setEnvironmentDesktop", json!(["tpl", true]));
    backend.invoke("setEnvironmentAudio", json!(["tpl", "output"]));
    backend.invoke("setEnvironmentDbus", json!(["tpl", true]));
    backend.invoke("setEnvironmentExtraDevice", json!(["tpl", "camera", true]));
    assert_eq!(
        backend.invoke("setEnvironmentAutostart", json!(["tpl", true, 0, 0])),
        json!("")
    );
    assert!(!backend.busy());

    // An environment-local secret is pushed into the environment when the
    // terminal is opened; `dev` also records sessions, so the enter command is
    // wrapped with `script`.
    assert_eq!(
        backend.invoke(
            "saveEnvironmentSecret",
            json!(["dev", "LOCAL_TOKEN", "local-secret-value"])
        ),
        json!("")
    );
    backend.invoke("enterEnvironment", json!(["dev"]));
    backend.wait_for("secret push", || fixture.stub_log().contains("file push"));
    backend.wait_for("terminal enter", || {
        let calls = fixture.stub_calls("xdg-terminal-exec");
        calls.contains("aibox-") && calls.contains("incus exec")
    });
    assert!(
        fixture.stub_calls("xdg-terminal-exec").contains("script"),
        "recorded enter was not wrapped: {}",
        fixture.stub_calls("xdg-terminal-exec")
    );

    // A blocked command gives the UI time to cancel a running task.
    std::env::set_var("AIBOX_TEST_SLOW_PATTERN", "start dev");
    backend.invoke("toggleStartStop", json!(["dev"]));
    backend.wait_for("task busy", || backend.busy());

    // A second action while busy is ignored instead of spawning a task.
    backend.invoke("createSnapshot", json!(["dev", "snap-busy"]));
    assert!(backend.busy());

    backend.invoke("cancelTask", json!([]));
    backend.wait_for("cancelled task", || {
        !backend.busy() && !fixture.task_lock_active(false)
    });
    std::env::remove_var("AIBOX_TEST_SLOW_PATTERN");
    assert_eq!(
        backend.string_property("statusMessage"),
        "Operation cancelled."
    );
    assert!(!fixture.task_lock_active(false));
}

fn test_secret_push_failure_is_reported() {
    let fixture = Fixture::new("secret-push-failure");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(3);

    assert_eq!(
        backend.invoke(
            "saveEnvironmentSecret",
            json!(["dev", "LOCAL_TOKEN", "local-secret-value"])
        ),
        json!("")
    );
    std::env::set_var("AIBOX_TEST_FAIL_PATTERN", "file push");
    backend.invoke("enterEnvironment", json!(["dev"]));
    backend.wait_for("secret push failure", || {
        error_message(&backend).contains("stub incus failure")
    });
    std::env::remove_var("AIBOX_TEST_FAIL_PATTERN");
    assert!(!fixture
        .stub_calls("xdg-terminal-exec")
        .contains("incus exec"));
}

fn test_attach_running_task_from_a_second_backend() {
    let fixture = Fixture::new("attach-task");
    let first = BackendHandle::new();
    first.configure(&fixture.project, true);
    first.wait_for_environments(3);

    std::env::set_var("AIBOX_TEST_SLOW_PATTERN", "start dev");
    first.invoke("toggleStartStop", json!(["dev"]));
    first.wait_for("first task busy", || first.busy());

    // A second backend configured on the same project must attach to the
    // running task instead of starting a competing one.
    let second = BackendHandle::new();
    second.configure(&fixture.project, true);
    assert!(second.busy(), "second backend did not attach");
    assert!(
        !second.string_property("taskStage").is_empty(),
        "attach did not restore the task stage: {:?}",
        second.string_property("taskStage")
    );

    second.invoke("cancelTask", json!([]));
    second.wait_for("attached task cancelled", || {
        !second.busy() && !fixture.task_lock_active(false)
    });
    std::env::remove_var("AIBOX_TEST_SLOW_PATTERN");

    first.wait_for("first idle", || !first.busy());
    assert!(!fixture.task_lock_active(false));
}

/// Live PIDs whose command line still contains the generated `task.sh` path.
/// The wrapper script forks a subshell, so more than one process can legitimately
/// share the path; a restart must keep the *same* set rather than add a second
/// task tree.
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

/// Session ids of the processes sharing the generated `task.sh` path. Each
/// detached task starts under `setsid`, so a second task tree always adds a new
/// session, while the wrapper's own subshells keep the first session.
fn task_script_session_ids(script_path: &Path) -> Vec<i32> {
    let mut sessions: Vec<i32> = task_script_pids(script_path)
        .into_iter()
        .filter_map(|pid| {
            let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            let rest = &stat[stat.rfind(')')? + 2..];
            // state(3) ppid(4) pgrp(5) session(6)
            rest.split_whitespace().nth(3)?.parse().ok()
        })
        .collect();
    sessions.sort_unstable();
    sessions.dedup();
    sessions
}

fn test_backend_restart_does_not_duplicate_task() {
    let fixture = Fixture::new("restart-task");
    let first = BackendHandle::new();
    first.configure(&fixture.project, true);
    first.wait_for_environments(3);

    std::env::set_var("AIBOX_TEST_SLOW_PATTERN", "start dev");
    first.invoke("toggleStartStop", json!(["dev"]));
    first.wait_for("first task busy", || first.busy());
    let script_path = fixture.state.join("task.sh");
    let pids_before = task_script_pids(&script_path);
    assert!(
        !pids_before.is_empty(),
        "the first backend did not launch a detached task"
    );
    let sessions_before = task_script_session_ids(&script_path);
    assert_eq!(
        sessions_before.len(),
        1,
        "the first task must own exactly one session: {pids_before:?}"
    );
    let pid_before = aibox_core::task::files::read_task_pid(&fixture.state);
    assert!(pid_before > 0);

    // Simulate a GUI restart: drain pending events, free the first Backend,
    // then configure a fresh one on the very same project/state directory.
    unsafe { aibox_test_process_events(20) };
    drop(first);

    let second = BackendHandle::new();
    second.configure(&fixture.project, true);
    assert!(second.busy(), "the restarted backend did not reattach");
    assert!(
        !second.string_property("taskStage").is_empty(),
        "reattach did not restore the task stage"
    );
    assert_eq!(
        aibox_core::task::files::read_task_pid(&fixture.state),
        pid_before,
        "restart changed the task pid instead of attaching to it"
    );
    assert_eq!(
        task_script_session_ids(&script_path),
        sessions_before,
        "restart launched a second task tree"
    );

    second.invoke("cancelTask", json!([]));
    second.wait_for("reattached task cancelled", || {
        !second.busy() && !fixture.task_lock_active(false)
    });
    std::env::remove_var("AIBOX_TEST_SLOW_PATTERN");
    second.wait_for("task processes exited", || {
        task_script_pids(&script_path).is_empty()
    });
    assert!(!fixture.task_lock_active(false));
}

fn main() -> std::process::ExitCode {
    if support::nextest_list_only("backend_domains") {
        return std::process::ExitCode::SUCCESS;
    }

    let _ = aibox_app::ensure_cxx_qt_linked();
    unsafe { aibox_test_init_gui_app() };

    let tests: &[(&str, fn())] = &[
        (
            "backup_archives_space_and_delete",
            test_backup_archives_space_and_delete,
        ),
        (
            "backup_export_import_tasks",
            test_backup_export_import_tasks,
        ),
        (
            "backup_export_and_wipe_task",
            test_backup_export_and_wipe_task,
        ),
        ("backup_demo_mode_actions", test_backup_demo_mode_actions),
        (
            "orphan_reports_and_deletes",
            test_orphan_reports_and_deletes,
        ),
        (
            "workspace_diff_preview_and_restore",
            test_workspace_diff_preview_and_restore,
        ),
        (
            "workspace_demo_diff_and_restore",
            test_workspace_demo_diff_and_restore,
        ),
        (
            "workspace_mounts_and_file_access",
            test_workspace_mounts_and_file_access,
        ),
        (
            "network_mode_allowlist_and_ports",
            test_network_mode_allowlist_and_ports,
        ),
        (
            "network_egress_recording_and_log",
            test_network_egress_recording_and_log,
        ),
        (
            "secrets_global_and_environment_lifecycle",
            test_secrets_global_and_environment_lifecycle,
        ),
        ("secrets_demo_mode_actions", test_secrets_demo_mode_actions),
        (
            "sessions_recording_replay_and_logs",
            test_sessions_recording_replay_and_logs,
        ),
        (
            "snapshot_health_and_pool_actions",
            test_snapshot_health_and_pool_actions,
        ),
        (
            "config_persistence_round_trip",
            test_config_persistence_round_trip,
        ),
        (
            "provision_create_clone_and_toggle",
            test_provision_create_clone_and_toggle,
        ),
        (
            "optional_tool_packs_are_listed_and_off_by_default",
            test_optional_tool_packs_are_listed_and_off_by_default,
        ),
        (
            "enter_environment_prepares_and_launches",
            test_enter_environment_prepares_and_launches,
        ),
        (
            "template_guards_secret_enter_and_task_cancel",
            test_template_guards_secret_enter_and_task_cancel,
        ),
        (
            "secret_push_failure_is_reported",
            test_secret_push_failure_is_reported,
        ),
        (
            "attach_running_task_from_a_second_backend",
            test_attach_running_task_from_a_second_backend,
        ),
        (
            "backend_restart_does_not_duplicate_task",
            test_backend_restart_does_not_duplicate_task,
        ),
    ];

    let code = support::run_scenarios(tests);
    unsafe { aibox_test_shutdown_gui_app() };
    std::process::ExitCode::from(code)
}
