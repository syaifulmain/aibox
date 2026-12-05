//! Edge cases for the backend workspace, provision, refresh, and backup domains.
//!
//! A separate custom-harness binary keeps these scenarios reviewable. Every
//! case uses the project-mode `Fixture`: fake Incus, stubbed desktop helpers,
//! and a private secrets store. No real Incus, network, btrfs, or desktop
//! session is touched.

#[path = "support/backend_backup_edges.rs"]
mod backup_edges;
#[path = "support/backend_harness.rs"]
mod harness;
mod support;
#[path = "support/backend_workspace_provision_edges.rs"]
mod workspace_provision_edges;

use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use aibox_app as _;
use aibox_core::backup::export::write_backup_manifest;
use aibox_core::backup::CompressionCodec;
use aibox_core::workspace::file_access::file_access_state_path;
use harness::{aibox_test_init_gui_app, aibox_test_shutdown_gui_app, BackendHandle, Fixture};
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

fn assert_error_contains(result: &Value, expected: &str) {
    let text = result.as_str().unwrap_or_default();
    assert!(text.contains(expected), "expected '{expected}' in '{text}'");
}

/// Polls `list` calls do not count as task commands.
fn incus_call_count(fixture: &Fixture) -> usize {
    const BACKGROUND_CALLS: &[&str] = &[
        "list --format=json",
        "storage info default",
        "storage get default size",
        "image list --format=json",
        "monitor --type=lifecycle",
        "query /1.0/instances/",
    ];
    fixture
        .stub_log()
        .lines()
        .filter(|line| !BACKGROUND_CALLS.iter().any(|call| line.contains(call)))
        .count()
}

fn assert_no_new_incus_calls(fixture: &Fixture, before: usize) {
    assert_eq!(
        incus_call_count(fixture),
        before,
        "a rejected call started a task:\n{}",
        fixture.stub_log()
    );
}

/// Starts a task blocked in the fake Incus, checks the busy state, then
/// releases the stub and waits for the task to finish.
fn with_slow_task<T>(
    fixture: &Fixture,
    backend: &BackendHandle,
    pattern: &str,
    start: impl FnOnce(),
    checks: impl FnOnce() -> T,
) -> T {
    let calls_before = incus_call_count(fixture);
    let guard = ScopedEnv::set("AIBOX_TEST_SLOW_PATTERN", pattern);
    start();
    backend.wait_for("slow task busy", || backend.busy());
    backend.wait_for("slow incus call", || {
        incus_call_count(fixture) > calls_before
    });
    let result = checks();
    drop(guard);
    backend.wait_for_idle(fixture);
    result
}

fn fixture_list_path(fixture: &Fixture) -> PathBuf {
    fixture.temp.path().join("incus-list.json")
}

fn read_json(path: &Path) -> Value {
    let text = fs::read_to_string(path).expect("read JSON fixture");
    serde_json::from_str(&text).expect("parse JSON fixture")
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

fn env_named<'a>(environments: &'a Value, name: &str) -> Option<&'a Value> {
    environments.as_array().and_then(|rows| {
        rows.iter()
            .find(|row| row.get("name").and_then(Value::as_str) == Some(name))
    })
}

fn environment_names(backend: &BackendHandle) -> Vec<String> {
    backend
        .environments_json()
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter_map(|row| row.get("name").and_then(Value::as_str).map(str::to_string))
        .collect()
}

fn write_stub(fixture: &Fixture, name: &str, body: &str) {
    harness::write_executable(&fixture.bin.join(name), body);
}

fn stub_calls(fixture: &Fixture, program: &str) -> String {
    fixture.stub_calls(program)
}

// ---------------------------------------------------------------------------
// Backups
// ---------------------------------------------------------------------------

fn test_backup_demo_export_and_wipe_edges() {
    let fixture = Fixture::new("ops-backup-export");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    for name in ["", "ghost"] {
        let result = backend.invoke("exportEnvironment", json!([name, false]));
        assert_error_contains(&result, "was not found");
        let result = backend.invoke("exportAndWipeEnvironment", json!([name, false, false]));
        assert_error_contains(&result, "was not found");
    }
    assert!(!backend.busy());

    with_slow_task(
        &fixture,
        &backend,
        "export dev ",
        || {
            assert_eq!(
                backend.invoke("exportEnvironment", json!(["dev", false])),
                json!("")
            );
        },
        || {
            fixture.wait_for_stub_idle();
            let calls = incus_call_count(&fixture);
            let busy_error = error_message(&backend);
            let export = backend.invoke("exportEnvironment", json!(["dev", true]));
            let wipe = backend.invoke("exportAndWipeEnvironment", json!(["dev", false, false]));
            let import = backend.invoke("importEnvironment", json!(["/tmp/x.tar.gz", "dev2", ""]));
            for result in [&export, &wipe, &import] {
                assert_error_contains(result, "Another operation is already running.");
            }
            assert!(backend.busy());
            assert_eq!(error_message(&backend), busy_error);
            assert_eq!(
                incus_call_count(&fixture),
                calls,
                "a busy backup call launched another task:\n{}",
                fixture.stub_log()
            );
        },
    );

    with_demo(|| {
        let demo_fixture = Fixture::new("ops-backup-demo");
        let demo = BackendHandle::new();
        demo.configure(&demo_fixture.project, true);
        let original_names = environment_names(&demo);
        assert!(original_names.contains(&"flutter-pos".to_string()));
        let calls_before = incus_call_count(&demo_fixture);

        for name in ["", "ghost"] {
            let result = demo.invoke("exportEnvironment", json!([name, true]));
            assert_error_contains(&result, "was not found");
            let result = demo.invoke("exportAndWipeEnvironment", json!([name, false, true]));
            assert_error_contains(&result, "was not found");
        }

        for include_workspace in [true, false] {
            assert_eq!(
                demo.invoke(
                    "exportEnvironment",
                    json!(["flutter-pos", include_workspace])
                ),
                json!("")
            );
            assert!(demo
                .string_property("statusMessage")
                .contains("[Demo] Exported backup"));
            assert!(!demo.busy());
        }

        // The first wipe omits the workspace archive; the second includes it.
        assert_eq!(
            demo.invoke(
                "exportAndWipeEnvironment",
                json!(["desktop-studio", false, false])
            ),
            json!("")
        );
        assert!(demo
            .string_property("statusMessage")
            .contains("[Demo] Exported backup"));
        assert!(demo.string_property("statusMessage").contains("wiped"));
        assert!(!environment_names(&demo).contains(&"desktop-studio".to_string()));

        assert_eq!(
            demo.invoke(
                "exportAndWipeEnvironment",
                json!(["flutter-pos", true, true])
            ),
            json!("")
        );
        assert!(demo.string_property("statusMessage").contains("wiped"));
        let remaining = environment_names(&demo);
        assert!(!remaining.contains(&"flutter-pos".to_string()));
        assert_eq!(remaining.len() + 2, original_names.len());
        demo.invoke("refreshBackups", json!([]));
        assert_eq!(incus_call_count(&demo_fixture), calls_before);
        assert!(!demo.busy());
    });
}

fn test_backup_import_and_orphan_edges() {
    let fixture = Fixture::new("ops-backup-import");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    let backups = fixture.backups_dir();
    let calls_before = incus_call_count(&fixture);
    assert_error_contains(
        &backend.invoke("importEnvironment", json!(["archive.tar.gz", "", ""])),
        "New environment name is invalid.",
    );
    assert_error_contains(
        &backend.invoke("importEnvironment", json!(["", "restored", ""])),
        "Backup archive path is required.",
    );
    assert_error_contains(
        &backend.invoke(
            "importEnvironment",
            json!(["missing.tar.gz", "restored", ""]),
        ),
        "Backup archive not found",
    );
    assert_error_contains(
        &backend.invoke("importEnvironment", json!(["archive.tar.gz", "dev", ""])),
        "already exists",
    );
    assert_no_new_incus_calls(&fixture, calls_before);

    // A corrupt manifest is reported by the verification preflight.
    let corrupt_archive = backups.join("corrupt.tar.gz");
    write_file(&corrupt_archive, "payload");
    write_file(
        &PathBuf::from(format!("{}.manifest.json", corrupt_archive.display())),
        "{ not json",
    );
    assert_eq!(
        backend.invoke(
            "importEnvironment",
            json!([corrupt_archive.to_string_lossy(), "restored", ""])
        ),
        json!("")
    );
    backend.wait_for("corrupt manifest rejection", || {
        error_message(&backend).contains("manifest is corrupt")
    });
    assert!(!backend.busy());
    backend.clear_error();

    // A valid manifest with a missing workspace companion is refused before
    // any import task starts.
    let paired_archive = backups.join("paired.tar.gz");
    let paired_workspace = backups.join("paired-workspace.tar.gz");
    write_file(&paired_archive, "payload");
    write_file(&paired_workspace, "workspace payload");
    write_backup_manifest(
        "dev",
        paired_archive.to_string_lossy().as_ref(),
        Some(paired_workspace.to_string_lossy().as_ref()),
        CompressionCodec::Gzip,
        1_700_000_000,
    )
    .expect("write paired manifest");
    let missing_workspace = fixture.temp.path().join("missing-workspace.tar.gz");
    assert_eq!(
        backend.invoke(
            "importEnvironment",
            json!([
                paired_archive.to_string_lossy(),
                "restored",
                missing_workspace.to_string_lossy()
            ])
        ),
        json!("")
    );
    backend.wait_for("missing workspace rejection", || {
        error_message(&backend).contains("Backup archive not found")
    });
    assert!(!backend.busy());
    backend.clear_error();

    // A legacy archive without a manifest must have the gzip magic bytes.
    let invalid_archive = backups.join("invalid.tar.gz");
    write_file(&invalid_archive, "not gzip bytes");
    assert_eq!(
        backend.invoke(
            "importEnvironment",
            json!([invalid_archive.to_string_lossy(), "restored", ""])
        ),
        json!("")
    );
    backend.wait_for("invalid archive rejection", || {
        error_message(&backend).contains("invalid gzip archive header")
    });
    assert!(!backend.busy());
    assert!(!fixture.task_lock_active(false));
    backend.clear_error();

    // Deleting a missing backup is a silent no-op with the normal status.
    backend.invoke("deleteBackup", json!([backups.join("gone.tar.gz"), ""]));
    assert_eq!(
        backend.string_property("statusMessage"),
        "Backup archive deleted."
    );
    backend.invoke("refreshBackups", json!([]));
    backend.wait_for("missing delete refresh", || {
        backend
            .property("backupArchives")
            .as_array()
            .is_some_and(|rows| {
                rows.iter().any(|row| {
                    row.get("filePath").and_then(Value::as_str)
                        == Some(corrupt_archive.to_string_lossy().as_ref())
                }) && !rows.iter().any(|row| {
                    row.get("filePath").and_then(Value::as_str)
                        == Some(backups.join("gone.tar.gz").to_string_lossy().as_ref())
                })
            })
    });

    // A real archive, its manifest, and its workspace companion are removed.
    backend.invoke(
        "deleteBackup",
        json!([
            paired_archive.to_string_lossy(),
            paired_workspace.to_string_lossy()
        ]),
    );
    assert!(!paired_archive.exists());
    assert!(!paired_workspace.exists());
    assert!(!PathBuf::from(format!("{}.manifest.json", paired_archive.display())).exists());
    assert_eq!(
        backend.string_property("statusMessage"),
        "Backup archive deleted."
    );

    // Orphan requests are validated before any deletion is started.
    let outside = fixture.temp.path().join("outside-orphan");
    write_file(&outside.join("keep.txt"), "keep\n");
    for (kind, path, expected) in [
        ("workspace", "", "Orphan path is empty."),
        (
            "unknown-kind",
            outside.to_string_lossy().as_ref(),
            "Unknown orphan kind",
        ),
        (
            "workspace",
            outside.to_string_lossy().as_ref(),
            "Refusing to delete path outside",
        ),
    ] {
        let result = backend.invoke("deleteOrphan", json!([kind, path]));
        assert_error_contains(&result, expected);
    }
    assert!(outside.join("keep.txt").exists());
    assert_error_contains(
        &backend.invoke("deleteOrphanAsAdmin", json!(["unknown-kind", ""])),
        "Orphan path is empty.",
    );

    // Root-owned snapshot leftovers are removed through a task with the stubbed
    // `sudo` and `rm` helpers rather than touching real system paths.
    write_stub(&fixture, "btrfs", "#!/bin/sh\nexit 1\n");
    write_stub(
        &fixture,
        "rm",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"{}\"\nexec /usr/bin/rm \"$@\"\n",
            fixture.temp.path().join("rm.log").display()
        ),
    );
    let orphan_dir = fixture.workspaces.join("edge-orphan");
    write_file(&orphan_dir.join("stale.bin"), "orphan\n");
    assert_eq!(
        backend.invoke(
            "deleteOrphan",
            json!(["workspace", orphan_dir.to_string_lossy()])
        ),
        json!("")
    );
    backend.wait_for_idle(&fixture);
    assert!(!orphan_dir.exists(), "orphan workspace survived");
    assert!(stub_calls(&fixture, "rm").contains("edge-orphan"));

    // An admin deletion only writes a helper script and opens the terminal.
    let admin_target = fixture.workspaces.join("admin-orphan");
    fs::create_dir_all(&admin_target).expect("admin orphan dir");
    assert_eq!(
        backend.invoke(
            "deleteOrphanAsAdmin",
            json!(["workspace", admin_target.to_string_lossy()])
        ),
        json!("")
    );
    assert!(fixture.state.join("admin-delete.sh").exists());
    backend.wait_for("admin orphan terminal", || {
        stub_calls(&fixture, "xdg-terminal-exec").contains("admin-delete.sh")
    });

    let xdg_before = stub_calls(&fixture, "xdg-open").len();
    backend.invoke("openOrphanFolder", json!([""]));
    backend.wait_for("orphan folder no-op", || {
        stub_calls(&fixture, "xdg-open").len() == xdg_before
    });
    assert_eq!(stub_calls(&fixture, "xdg-open").len(), xdg_before);
}

// ---------------------------------------------------------------------------
// Provisioning
// ---------------------------------------------------------------------------

fn add_vm_fixture(fixture: &Fixture) {
    mutate_fixture_list(fixture, |list| {
        for (name, status) in [("vm1", "Running"), ("vm2", "Stopped")] {
            let entry = json!({
                "name": name,
                "status": status,
                "type": "virtual-machine",
                "profiles": ["default"],
                "config": {"limits.cpu": "2", "limits.memory": "4GiB"},
                "expanded_devices": {
                    "workspace": {
                        "type": "disk",
                        "source": format!("{}/{name}", fixture.workspaces.display()),
                        "path": "/home/workspace"
                    }
                },
                "snapshots": []
            });
            list.as_array_mut()
                .expect("incus list is an array")
                .push(entry);
        }
    });
    for name in ["vm1", "vm2"] {
        fs::create_dir_all(fixture.workspaces.join(name)).expect("vm workspace");
    }
}

fn test_provision_toggle_clone_and_resources_edges() {
    let fixture = Fixture::new("ops-provision");
    add_vm_fixture(&fixture);
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(3);

    let calls_before = incus_call_count(&fixture);
    backend.invoke("toggleStartStop", json!([""]));
    backend.invoke("toggleStartStop", json!(["ghost"]));
    assert_no_new_incus_calls(&fixture, calls_before);
    assert!(error_message(&backend).is_empty());

    backend.invoke("toggleStartStop", json!(["tpl"]));
    assert!(error_message(&backend)
        .contains("Cannot start or stop a template. Clone it to a new environment first."));
    assert!(!backend.busy());
    assert_no_new_incus_calls(&fixture, calls_before);
    backend.clear_error();

    backend.invoke("toggleStartStop", json!(["dev"]));
    backend.wait_for_idle(&fixture);
    assert!(fixture.stub_log().contains("start dev"));
    backend.invoke("toggleStartStop", json!(["vm1"]));
    backend.wait_for_idle(&fixture);
    assert!(fixture.stub_log().contains("stop vm1"));
    backend.invoke("toggleStartStop", json!(["vm2"]));
    backend.wait_for_idle(&fixture);
    assert!(
        fixture.stub_log().contains("start vm2"),
        "missing VM start:\n{}",
        fixture.stub_log()
    );

    with_slow_task(
        &fixture,
        &backend,
        "start dev",
        || {
            backend.invoke("toggleStartStop", json!(["lab"]));
        },
        || {
            fixture.wait_for_stub_idle();
            let calls = incus_call_count(&fixture);
            backend.invoke("toggleStartStop", json!(["dev"]));
            assert!(backend.busy());
            assert_eq!(incus_call_count(&fixture), calls);
        },
    );

    let calls_before = incus_call_count(&fixture);
    for (source, new_name, expected) in [
        ("dev", "", "valid environment name"),
        ("dev", "!!!", "valid environment name"),
        ("dev", "lab", "already exists"),
        (
            "ghost",
            "fresh-clone",
            "Source environment 'ghost' was not found.",
        ),
    ] {
        backend.invoke("cloneEnvironment", json!([source, new_name]));
        assert!(
            error_message(&backend).contains(expected),
            "case {source} -> {new_name}"
        );
        backend.clear_error();
    }
    assert_no_new_incus_calls(&fixture, calls_before);

    for (cpu, ram, disk, expected) in [
        (0, "8GiB", "40GiB", "CPU cores must be between 1 and 1024."),
        (
            1025,
            "8GiB",
            "40GiB",
            "CPU cores must be between 1 and 1024.",
        ),
        (4, "not-a-size", "40GiB", "The RAM limit is invalid."),
        (
            4,
            "8GiB",
            "999999999999999999999GiB",
            "The disk quota is invalid.",
        ),
    ] {
        let result = backend.invoke(
            "updateEnvironmentResources",
            json!(["dev", cpu, ram, disk, "4096", "Unlimited", ""]),
        );
        assert_error_contains(&result, expected);
    }
    assert_error_contains(
        &backend.invoke(
            "updateEnvironmentResources",
            json!(["ghost", 4, "8GiB", "40GiB", "", "", ""]),
        ),
        "Environment 'ghost' was not found.",
    );
    assert!(!backend.busy());
    assert_eq!(
        backend.invoke(
            "updateEnvironmentResources",
            json!(["vm1", 2, "8GiB", "40GiB", "4096", "Unlimited", ""])
        ),
        json!("")
    );
    backend.wait_for_idle(&fixture);
    assert!(fixture.stub_log().contains("config set vm1 limits.cpu=2"));
    assert!(fixture
        .stub_log()
        .contains("config device set vm1 root size=40GiB"));

    backend.invoke("downloadOsImage", json!([""]));
    backend.invoke("downloadOsImage", json!(["ghost-os"]));
    assert!(error_message(&backend).contains("Unknown OS catalog entry: ghost-os"));
    backend.clear_error();
    let calls_before = incus_call_count(&fixture);
    backend.invoke("downloadOsImage", json!(["ubuntu-24.04"]));
    backend.wait_for_idle(&fixture);
    assert!(incus_call_count(&fixture) > calls_before);
    assert!(fixture.stub_log().contains("image info aibox-ubuntu-24.04"));

    backend.invoke("removeOsImage", json!([""]));
    let calls_before = incus_call_count(&fixture);
    backend.invoke("removeOsImage", json!(["ghost-os"]));
    backend.wait_for_idle(&fixture);
    assert!(incus_call_count(&fixture) > calls_before);
    assert!(fixture.stub_log().contains("image delete aibox-ghost-os"));

    backend.invoke("prefetchOsImage", json!([""]));
    backend.invoke("prefetchOsImage", json!(["ghost-os"]));
    backend.invoke("prefetchOsImage", json!(["ubuntu-24.04"]));
    backend.wait_for("image prefetch probe", || {
        fixture.stub_log().contains("image info aibox-ubuntu-24.04")
    });

    with_slow_task(
        &fixture,
        &backend,
        "start dev",
        || {
            backend.invoke("downloadOsImage", json!(["ubuntu-24.04"]));
            backend.invoke("removeOsImage", json!(["ubuntu-24.04"]));
            backend.invoke("prefetchOsImage", json!(["ubuntu-24.04"]));
        },
        || {
            fixture.wait_for_stub_idle();
            let calls = incus_call_count(&fixture);
            backend.invoke("downloadOsImage", json!(["debian-12"]));
            assert!(backend.busy());
            assert_eq!(incus_call_count(&fixture), calls);
        },
    );

    let status_before = backend.string_property("statusMessage");
    backend.invoke("copyAiCommand", json!([""]));
    assert_eq!(backend.string_property("statusMessage"), status_before);

    with_demo(|| {
        let demo_fixture = Fixture::new("ops-provision-demo");
        let demo = BackendHandle::new();
        demo.configure(&demo_fixture.project, true);
        let calls_before = incus_call_count(&demo_fixture);

        // Demo lifecycle actions read the demo data instead of the empty engine
        // list, so they report a result without spawning an Incus task.
        demo.invoke("toggleStartStop", json!(["flutter-pos"]));
        assert!(!demo.busy());
        assert!(error_message(&demo).is_empty());
        assert_eq!(
            demo.string_property("statusMessage"),
            "[Demo] Stopped environment 'flutter-pos'."
        );
        assert_eq!(
            demo_environment_field(&demo, "flutter-pos", "running"),
            json!(false)
        );
        assert_eq!(
            demo_environment_field(&demo, "flutter-pos", "status"),
            json!("STOPPED")
        );

        demo.invoke("toggleStartStop", json!(["flutter-pos"]));
        assert_eq!(
            demo.string_property("statusMessage"),
            "[Demo] Started environment 'flutter-pos'."
        );
        assert_eq!(
            demo_environment_field(&demo, "flutter-pos", "running"),
            json!(true)
        );

        demo.invoke("cloneEnvironment", json!(["flutter-pos", "demo-clone"]));
        assert!(error_message(&demo).is_empty());
        assert_eq!(
            demo.string_property("statusMessage"),
            "[Demo] Cloned 'flutter-pos' to 'demo-clone'."
        );
        assert_eq!(
            demo_environment_field(&demo, "demo-clone", "name"),
            json!("demo-clone")
        );

        demo.clear_error();
        demo.invoke("downloadOsImage", json!(["ubuntu-24.04"]));
        demo.invoke("removeOsImage", json!(["ubuntu-24.04"]));
        demo.invoke("prefetchOsImage", json!(["ubuntu-24.04"]));
        assert_no_new_incus_calls(&demo_fixture, calls_before);

        demo.invoke("copyAiCommand", json!(["flutter-pos"]));
        assert!(demo
            .string_property("statusMessage")
            .contains("Copied command:"));
        demo.invoke("copyAiCommand", json!([""]));
        assert!(demo
            .string_property("statusMessage")
            .contains("Copied command:"));
    });
}

/// Reads one field of a demo environment from the QML-facing environment list.
fn demo_environment_field(backend: &BackendHandle, name: &str, key: &str) -> Value {
    backend
        .property("environments")
        .as_array()
        .and_then(|environments| {
            environments
                .iter()
                .find(|environment| environment.get("name").and_then(Value::as_str) == Some(name))
        })
        .map(|environment| environment.get(key).cloned().unwrap_or(Value::Null))
        .unwrap_or_else(|| panic!("demo environment '{name}' is missing"))
}

// ---------------------------------------------------------------------------
// Refresh
// ---------------------------------------------------------------------------

fn test_refresh_snapshot_size_worker_populates_workspace_sizes() {
    let fixture = Fixture::new("ops-refresh-sizes");
    mutate_fixture_list(&fixture, |list| {
        let dev = fixture_environment_mut(list, "dev");
        let object = dev.as_object_mut().expect("environment object");
        object["snapshots"] = json!([{"name": "snap-1", "size": 1048576}]);
    });
    write_file(
        &fixture.workspaces.join(".snapshots/dev/snap-1/payload.txt"),
        "snapshot payload\n",
    );
    write_stub(&fixture, "btrfs", "#!/bin/sh\nexit 1\n");
    write_stub(
        &fixture,
        "du",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"{}\"\nexec /usr/bin/du \"$@\"\n",
            fixture.temp.path().join("du.log").display()
        ),
    );

    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);
    backend.invoke("refresh", json!([]));

    backend.wait_for("workspace snapshot sizes", || {
        env_named(&backend.environments_json(), "dev")
            .and_then(|env| env.get("workspaceSnapshotSizes"))
            .and_then(Value::as_object)
            .is_some_and(|sizes| !sizes.is_empty())
    });
    let environments = backend.environments_json();
    let dev = env_named(&environments, "dev").expect("dev row");
    assert!(
        dev.get("workspaceSnapshotSizes")
            .and_then(Value::as_object)
            .is_some_and(|sizes| sizes.contains_key("snap-1")),
        "workspace snapshot size missing: {dev}"
    );
    assert!(
        dev.get("snapshotSizes")
            .and_then(Value::as_object)
            .is_some_and(|sizes| sizes.contains_key("snap-1")),
        "incus snapshot size missing: {dev}"
    );
    assert!(!stub_calls(&fixture, "du").is_empty());

    // Refreshing sessions with no logs leaves an empty list; an explicitly
    // created empty directory behaves identically.
    backend.invoke("refreshRecordedSessions", json!([]));
    backend.wait_for("empty recorded sessions", || {
        backend
            .property("recordedSessions")
            .as_array()
            .is_some_and(|rows| rows.is_empty())
    });
    fs::create_dir_all(fixture.sessions_dir()).expect("empty sessions dir");
    backend.invoke("refreshRecordedSessions", json!([]));
    backend.wait_for("empty sessions directory", || {
        backend
            .property("recordedSessions")
            .as_array()
            .is_some_and(|rows| rows.is_empty())
    });

    backend.invoke("refreshStaleReport", json!([]));
    backend.wait_for("stale report without stale environments", || {
        backend
            .property("staleReport")
            .get("staleCount")
            .and_then(Value::as_i64)
            == Some(0)
    });
    assert_eq!(
        backend.property("staleReport").get("orphanCount"),
        Some(&json!(0))
    );
    assert!(error_message(&backend).is_empty());
}

// ---------------------------------------------------------------------------
// Workspace
// ---------------------------------------------------------------------------

/// Spawns a harmless process whose `/proc` command line looks like the SFTP
/// listener, so the backend's PID-reuse guard accepts a synthetic state file.
fn spawn_listener_stub(name: &str) -> std::process::Child {
    Command::new("/bin/bash")
        .args(["-c", &format!("exec -a 'incus file mount {name}' sleep 30")])
        .spawn()
        .expect("spawn listener stub")
}

fn wait_for_listener_stub(pid: u32, name: &str) {
    let needle = format!("incus file mount {name}");
    for _ in 0..100 {
        if let Ok(bytes) = fs::read(format!("/proc/{pid}/cmdline")) {
            if String::from_utf8_lossy(&bytes).contains(&needle) {
                return;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("listener stub '{name}' ({pid}) did not start");
}

fn test_workspace_file_access_guards_and_demo() {
    let fixture = Fixture::new("ops-workspace-file-access");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    let calls_before = incus_call_count(&fixture);
    assert_error_contains(
        &backend.invoke("enableFileAccess", json!([""])),
        "Select an environment first.",
    );
    assert_error_contains(
        &backend.invoke("enableFileAccess", json!(["ghost"])),
        "Environment 'ghost' was not found.",
    );
    assert_error_contains(
        &backend.invoke("enableFileAccess", json!(["tpl"])),
        "Templates cannot expose root files.",
    );
    assert_error_contains(
        &backend.invoke("enableFileAccess", json!(["dev"])),
        "Start 'dev' before enabling root file access.",
    );
    assert!(error_message(&backend).contains("Start 'dev'"));
    assert_no_new_incus_calls(&fixture, calls_before);
    backend.clear_error();

    with_slow_task(
        &fixture,
        &backend,
        "start dev",
        || {
            backend.invoke("toggleStartStop", json!(["dev"]));
        },
        || {
            fixture.wait_for_stub_idle();
            let calls = incus_call_count(&fixture);
            let result = backend.invoke("enableFileAccess", json!(["lab"]));
            assert_error_contains(
                &result,
                "Wait for the current operation to finish before changing root file access.",
            );
            assert!(backend.busy());
            assert_eq!(incus_call_count(&fixture), calls);
            backend.clear_error();
        },
    );

    let state_dir = fixture.state.to_string_lossy();
    let state_path = PathBuf::from(file_access_state_path(&state_dir, "lab"));
    let mut listener = spawn_listener_stub("lab");
    wait_for_listener_stub(listener.id(), "lab");
    write_file(
        &state_path,
        &json!({
            "name": "lab",
            "pid": listener.id(),
            "port": 2233,
            "startedAt": "2026-11-29T00:00:00Z"
        })
        .to_string(),
    );
    let calls_before = incus_call_count(&fixture);
    assert_eq!(
        backend.invoke("enableFileAccess", json!(["lab"])),
        json!("")
    );
    assert!(error_message(&backend).is_empty());
    assert!(!backend
        .string_property("statusMessage")
        .contains("Starting root"));
    assert!(state_path.exists(), "live state was discarded");
    assert_no_new_incus_calls(&fixture, calls_before);
    backend.wait_for("live state resync", || {
        env_named(&backend.environments_json(), "lab")
            .and_then(|env| env.get("fileAccessActive"))
            .and_then(Value::as_bool)
            == Some(true)
    });
    let _ = listener.kill();
    let _ = listener.wait();

    // A stale state file has no listener behind it: opening is a silent no-op,
    // and disabling removes both its state and log.
    write_file(
        &state_path,
        &json!({
            "name": "lab",
            "pid": 999999,
            "port": 2233,
            "startedAt": "2026-11-29T00:00:00Z"
        })
        .to_string(),
    );
    let log_path = fixture.state.join("file-access/lab.log");
    write_file(&log_path, "listener failed\n");
    let xdg_before = stub_calls(&fixture, "xdg-open").len();
    backend.invoke("openFileAccess", json!([""]));
    backend.invoke("openFileAccess", json!(["lab"]));
    assert_eq!(stub_calls(&fixture, "xdg-open").len(), xdg_before);

    backend.invoke("disableFileAccess", json!(["lab"]));
    assert!(!state_path.exists(), "dead state survived disable");
    assert!(!log_path.exists(), "dead listener log survived disable");
    assert!(backend
        .string_property("statusMessage")
        .contains("Root file access disabled for 'lab'."));
    let status = backend.string_property("statusMessage");
    backend.invoke("disableFileAccess", json!([""]));
    assert_eq!(backend.string_property("statusMessage"), status);

    with_demo(|| {
        let demo_fixture = Fixture::new("ops-workspace-file-access-demo");
        let demo = BackendHandle::new();
        demo.configure(&demo_fixture.project, true);
        let calls_before = incus_call_count(&demo_fixture);
        let demo_state_dir = demo_fixture.state.to_string_lossy().to_string();
        let state_path = PathBuf::from(file_access_state_path(&demo_state_dir, "flutter-pos"));
        assert_eq!(
            demo.invoke("enableFileAccess", json!(["flutter-pos"]))
                .as_str()
                .unwrap_or_default(),
            ""
        );
        assert!(error_message(&demo).is_empty());
        assert_eq!(
            demo.string_property("statusMessage"),
            "[Demo] Root file access enabled for 'flutter-pos'."
        );
        assert!(!state_path.exists(), "demo mode wrote a file access state");
        demo.invoke("disableFileAccess", json!(["flutter-pos"]));
        assert_eq!(
            demo.string_property("statusMessage"),
            "Root file access disabled for 'flutter-pos'."
        );
        assert!(!state_path.exists(), "demo mode wrote a file access state");
        assert_eq!(incus_call_count(&demo_fixture), calls_before);
    });
}

/// A live listener behind an `lab` state file, so `openFileAccess` reaches the
/// desktop opener instead of the stale-state no-op.
/// `home`-layout environments bind-mount their `/` instead of starting a
/// localhost SFTP listener, so the same card needs no network at all.
fn test_file_access_binds_the_root_folder_for_home_layout() {
    let fixture = Fixture::new("ops-file-access-home-layout");
    let workspace = fixture.workspaces.join("lab");
    let home = workspace.join("home");
    fs::create_dir_all(&home).expect("create home folder");
    let home_text = home.to_string_lossy().to_string();
    mutate_fixture_list(&fixture, |list| {
        let lab = fixture_environment_mut(list, "lab");
        lab["config"]["user.aibox.layout"] = json!("home");
        lab["expanded_devices"]["workspace"]["source"] = json!(home_text);
        lab["expanded_devices"]["workspace"]["path"] = json!("/home/user");
    });
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    let url = backend
        .environments_json()
        .as_array()
        .and_then(|envs| envs.iter().find(|env| env["name"] == "lab").cloned())
        .and_then(|env| env["fileAccessUrl"].as_str().map(str::to_string))
        .unwrap_or_default();
    assert_eq!(url, format!("{}/root", workspace.to_string_lossy()));
    assert!(stub_calls(&fixture, "xdg-terminal-exec").is_empty());

    backend.invoke("enableFileAccess", json!(["lab"]));
    backend.wait_for("sudo prompt for root access", || {
        !stub_calls(&fixture, "xdg-terminal-exec").is_empty() || !error_message(&backend).is_empty()
    });
    assert!(
        error_message(&backend).is_empty(),
        "unexpected error: {}",
        error_message(&backend)
    );
    assert!(stub_calls(&fixture, "xdg-terminal-exec").contains("sudo -- sh"));
    let terminal = stub_calls(&fixture, "xdg-terminal-exec");
    assert!(terminal.contains("root-access.sh"), "terminal: {terminal}");
    let script = fs::read_to_string(fixture.state.join("root-access.sh")).expect("script");
    assert!(script.contains("mount --bind"));
    assert!(script.contains("containers/lab/rootfs"));
    assert!(
        !fixture.state.join("file-access").exists(),
        "home layout must not write SFTP listener state"
    );

    backend.invoke("disableFileAccess", json!(["lab"]));
    backend.wait_for("sudo prompt to unmount root access", || {
        stub_calls(&fixture, "xdg-terminal-exec")
            .matches("sudo -- sh")
            .count()
            >= 2
    });
    let script = fs::read_to_string(fixture.state.join("root-access.sh")).expect("script");
    assert!(script.contains("umount"));
}

fn write_live_file_access_state(fixture: &Fixture, name: &str, port: i32) -> std::process::Child {
    let listener = spawn_listener_stub(name);
    wait_for_listener_stub(listener.id(), name);
    let state_dir = fixture.state.to_string_lossy().to_string();
    write_file(
        &PathBuf::from(file_access_state_path(&state_dir, name)),
        &json!({
            "name": name,
            "pid": listener.id(),
            "port": port,
            "startedAt": "2026-11-29T00:00:00Z"
        })
        .to_string(),
    );
    listener
}

/// Folio registers `inode/directory` only, never `x-scheme-handler/sftp`.
fn stub_gio_folio(fixture: &Fixture, launch_exit: u8) {
    let log = fixture.temp.path().join("gio.log");
    write_stub(
        fixture,
        "gio",
        &format!(
            "#!/bin/sh\n\
             printf '%s\\n' \"$*\" >> \"{log}\"\n\
             if [ \"$1\" = mime ]; then\n\
             case \"$2\" in\n\
             x-scheme-handler/sftp) echo 'No default applications for sftp' ;;\n\
             inode/directory) echo 'Default application: folio.desktop' ;;\n\
             esac\n\
             exit 0\n\
             fi\n\
             if [ \"$1\" = launch ]; then exit {launch_exit}; fi\n\
             exit 0\n",
            log = log.display()
        ),
    );
}

fn write_folio_desktop_file(fixture: &Fixture) -> PathBuf {
    let data_home = fixture.temp.path().join("xdg-data");
    write_file(
        &data_home.join("applications/folio.desktop"),
        "[Desktop Entry]\nExec=folio %U\n",
    );
    data_home
}

fn test_file_access_open_hands_the_url_to_the_file_manager() {
    let fixture = Fixture::new("ops-file-access-open");
    let mut listener = write_live_file_access_state(&fixture, "lab", 2233);
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    let data_home = write_folio_desktop_file(&fixture);
    stub_gio_folio(&fixture, 0);

    let _data_home = ScopedEnv::set("XDG_DATA_HOME", data_home.to_string_lossy().as_ref());
    backend.invoke("openFileAccess", json!(["lab"]));
    backend.wait_for("desktop file manager launched", || {
        stub_calls(&fixture, "gio").contains("launch")
    });
    let calls = stub_calls(&fixture, "gio");

    assert!(
        calls.contains(&format!(
            "launch {}/applications/folio.desktop sftp://root@127.0.0.1:2233/",
            data_home.display()
        )),
        "unexpected gio calls: {calls}"
    );
    assert!(error_message(&backend).is_empty());
    assert!(!stub_calls(&fixture, "xdg-open").contains("sftp"));

    let _ = listener.kill();
    let _ = listener.wait();
}

fn test_file_access_open_reports_a_refused_url() {
    let fixture = Fixture::new("ops-file-access-open-refused");
    let mut listener = write_live_file_access_state(&fixture, "lab", 2233);
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    let data_home = write_folio_desktop_file(&fixture);
    stub_gio_folio(&fixture, 1);

    let _data_home = ScopedEnv::set("XDG_DATA_HOME", data_home.to_string_lossy().as_ref());
    backend.invoke("openFileAccess", json!(["lab"]));
    backend.wait_for("file manager refused the URL", || {
        !error_message(&backend).is_empty()
    });

    assert!(error_message(&backend).contains("No file manager accepted the SFTP URL"));
    assert_eq!(
        backend.string_property("statusMessage"),
        "Copied SFTP URL to clipboard."
    );

    let _ = listener.kill();
    let _ = listener.wait();
}

fn add_duplicate_mount_fixture(fixture: &Fixture) {
    mutate_fixture_list(fixture, |list| {
        let dev = fixture_environment_mut(list, "dev");
        let object = dev.as_object_mut().expect("environment object");
        object.insert(
            "devices".to_string(),
            json!({
                "mnt-shared": {
                    "type": "disk",
                    "source": "/tmp/aibox-shared-fixture",
                    "path": "/home/workspace/shared"
                }
            }),
        );
    });
}

fn test_workspace_paste_and_mount_edges() {
    let fixture = Fixture::new("ops-workspace-mounts");
    add_duplicate_mount_fixture(&fixture);
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    for (name, expected) in [
        ("", "Select an environment before pasting an image."),
        ("ghost", "The environment 'ghost' is not available."),
        ("dev", "The clipboard does not contain an image."),
    ] {
        assert_eq!(
            backend.invoke("pasteImageToWorkspace", json!([name])),
            json!("")
        );
        assert!(
            error_message(&backend).contains(expected),
            "unexpected clipboard error: {}",
            error_message(&backend)
        );
        backend.clear_error();
    }
    assert!(!backend.busy());
    backend.clear_error();

    let config_dir = fixture.project.join(".aibox");
    for path in [&config_dir, &fixture.state, Path::new("/etc")] {
        let result = backend.invoke(
            "validateExtraMountCandidate",
            json!([path.to_string_lossy()]),
        );
        assert!(
            !result.as_str().unwrap_or_default().is_empty(),
            "forbidden mount path was accepted: {}",
            path.display()
        );
    }
    let shared = fixture.temp.path().join("shared");
    fs::create_dir_all(&shared).expect("shared dir");
    assert_eq!(
        backend.invoke(
            "validateExtraMountCandidate",
            json!([shared.to_string_lossy()])
        ),
        json!("")
    );

    let calls_before = incus_call_count(&fixture);
    for (name, mount_name) in [("", "shared"), ("ghost", "shared"), ("dev", "shared")] {
        let result = backend.invoke(
            "addExtraMount",
            json!([name, shared.to_string_lossy(), mount_name, true, true]),
        );
        assert!(
            !result.as_str().unwrap_or_default().is_empty(),
            "invalid addExtraMount accepted: {name} -> {mount_name}"
        );
        backend.clear_error();
    }
    assert_error_contains(
        &backend.invoke(
            "addExtraMount",
            json!(["dev", shared.to_string_lossy(), "shared", true, true]),
        ),
        "already exists",
    );
    assert_no_new_incus_calls(&fixture, calls_before);

    backend.invoke("removeExtraMount", json!(["", "mnt-shared"]));
    backend.invoke("removeExtraMount", json!(["dev", ""]));
    assert_no_new_incus_calls(&fixture, calls_before);
    with_slow_task(
        &fixture,
        &backend,
        "start dev",
        || {
            backend.invoke("toggleStartStop", json!(["dev"]));
        },
        || {
            fixture.wait_for_stub_idle();
            let calls = incus_call_count(&fixture);
            backend.invoke("removeExtraMount", json!(["dev", "mnt-shared"]));
            assert!(backend.busy());
            assert_eq!(incus_call_count(&fixture), calls);
        },
    );

    let xdg_before = stub_calls(&fixture, "xdg-open").len();
    backend.invoke("openWorkspaceFolder", json!([""]));
    assert_eq!(stub_calls(&fixture, "xdg-open").len(), xdg_before);
    backend.invoke("openWorkspaceFolder", json!(["dev"]));
    backend.wait_for("workspace folder opened", || {
        stub_calls(&fixture, "xdg-open").len() > xdg_before
    });
    assert!(stub_calls(&fixture, "xdg-open").contains("workspaces/dev"));
}

fn test_workspace_diff_and_restore_guards() {
    let fixture = Fixture::new("ops-workspace-diff");
    write_stub(
        &fixture,
        "rsync",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"{}\"\nexec /usr/bin/rsync \"$@\"\n",
            fixture.temp.path().join("rsync.log").display()
        ),
    );
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    let calls_before = stub_calls(&fixture, "rsync").len();
    for (name, snapshot) in [("", "snap-a"), ("dev", ""), ("ghost", "snap-a")] {
        backend.invoke("loadWorkspaceDiff", json!([name, snapshot]));
    }
    assert_eq!(
        stub_calls(&fixture, "rsync").len(),
        calls_before,
        "a rejected diff started rsync:\n{}",
        stub_calls(&fixture, "rsync")
    );
    assert_eq!(backend.property("diffEntries"), json!([]));
    assert_eq!(backend.property("diffLoading"), json!(false));

    backend.invoke("loadWorkspaceDiff", json!(["dev", "missing-snap"]));
    let summary = backend.property("diffSummary");
    assert!(
        summary
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .contains("Workspace snapshot 'missing-snap' was not found."),
        "unexpected summary: {summary}"
    );
    assert_eq!(backend.property("diffEntries"), json!([]));
    assert_eq!(stub_calls(&fixture, "rsync").len(), calls_before);

    for args in [
        json!(["", "snap-a", "notes.txt", "modified"]),
        json!(["dev", "", "notes.txt", "modified"]),
        json!(["dev", "snap-a", "../escape", "modified"]),
        json!(["dev", "snap-a", "/etc/passwd", "modified"]),
    ] {
        backend.invoke("loadFileDiff", args);
        assert_eq!(
            backend.string_property("selectedDiffInfo"),
            "Invalid file path."
        );
        assert!(backend.string_property("selectedDiffText").is_empty());
    }

    let outside = fixture.temp.path().join("outside");
    write_file(&outside.join("sentinel.txt"), "unchanged\n");
    for args in [
        json!(["", "snap-a", "notes.txt"]),
        json!(["dev", "", "notes.txt"]),
        json!(["dev", "snap-a", "../escape"]),
        json!(["dev", "snap-a", "/etc/passwd"]),
        json!(["ghost", "snap-a", "notes.txt"]),
    ] {
        let result = backend.invoke("restoreSingleFile", args.clone());
        assert!(
            !result.as_str().unwrap_or_default().is_empty(),
            "invalid restore accepted: {args}"
        );
        backend.clear_error();
    }
    assert_eq!(
        fs::read_to_string(outside.join("sentinel.txt")).expect("sentinel"),
        "unchanged\n"
    );
    assert!(!outside.join("escape").exists());
    assert!(!backend.busy());
}

fn main() -> std::process::ExitCode {
    if support::nextest_list_only("backend_ops_edges") {
        return std::process::ExitCode::SUCCESS;
    }

    let _ = aibox_app::ensure_cxx_qt_linked();
    unsafe { aibox_test_init_gui_app() };

    let tests: &[(&str, fn())] = &[
        (
            "backup_demo_export_and_wipe_edges",
            test_backup_demo_export_and_wipe_edges,
        ),
        (
            "backup_import_and_orphan_edges",
            test_backup_import_and_orphan_edges,
        ),
        (
            "backup_delete_path_containment_edges",
            backup_edges::test_backup_delete_path_containment_edges,
        ),
        (
            "backup_delete_busy_edges",
            backup_edges::test_backup_delete_busy_edges,
        ),
        (
            "backup_orphan_busy_ordering_edges",
            backup_edges::test_backup_orphan_busy_ordering_edges,
        ),
        (
            "backup_import_checksum_and_gzip_edges",
            backup_edges::test_backup_import_checksum_and_gzip_edges,
        ),
        (
            "backup_export_wipe_workspace_archive_edges",
            backup_edges::test_backup_export_wipe_workspace_archive_edges,
        ),
        (
            "backup_export_second_collision_keeps_old_archive",
            backup_edges::test_backup_export_second_collision_keeps_old_archive,
        ),
        (
            "provision_toggle_clone_and_resources_edges",
            test_provision_toggle_clone_and_resources_edges,
        ),
        (
            "refresh_snapshot_size_worker_populates_workspace_sizes",
            test_refresh_snapshot_size_worker_populates_workspace_sizes,
        ),
        (
            "workspace_file_access_guards_and_demo",
            test_workspace_file_access_guards_and_demo,
        ),
        (
            "workspace_file_access_open_uses_the_file_manager",
            test_file_access_open_hands_the_url_to_the_file_manager,
        ),
        (
            "workspace_file_access_open_reports_a_refused_url",
            test_file_access_open_reports_a_refused_url,
        ),
        (
            "workspace_file_access_binds_the_root_folder",
            test_file_access_binds_the_root_folder_for_home_layout,
        ),
        (
            "workspace_paste_and_mount_edges",
            test_workspace_paste_and_mount_edges,
        ),
        (
            "workspace_diff_and_restore_guards",
            test_workspace_diff_and_restore_guards,
        ),
        (
            "workspace_file_access_enable_failure",
            workspace_provision_edges::test_workspace_file_access_enable_failure,
        ),
        (
            "workspace_diff_error_and_stale_generation",
            workspace_provision_edges::test_workspace_diff_error_and_stale_generation,
        ),
        (
            "provision_validation_and_resource_bounds",
            workspace_provision_edges::test_provision_validation_and_resource_bounds,
        ),
        (
            "demo_mode_workspace_and_provision_isolation",
            workspace_provision_edges::test_demo_mode_workspace_and_provision_isolation,
        ),
    ];

    let code = support::run_scenarios(tests);
    unsafe { aibox_test_shutdown_gui_app() };
    std::process::ExitCode::from(code)
}
