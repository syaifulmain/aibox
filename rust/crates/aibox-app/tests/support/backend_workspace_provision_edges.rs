//! Workspace/provision failure, generation, validation, and demo isolation scenarios.
//!
//! These cases share the `backend_ops_edges` fixture: fake Incus, stubbed desktop
//! helpers, and a private temp-dir project. No live Incus, network, or desktop
//! session is used.

use super::*;
use aibox_core::workspace::file_access::is_host_port_available;

// ---------------------------------------------------------------------------
// Workspace/provision cleanup
// ---------------------------------------------------------------------------

/// Overrides only the harness `incus` stub; refresh keeps its normal answers.
fn write_failing_file_mount_stub(fixture: &Fixture) {
    let original = fs::read_to_string(fixture.bin.join("incus")).expect("incus stub");
    let marker = "# A test can make one command block";
    assert!(original.contains(marker), "harness stub marker changed");
    let failing = original.replacen(
        marker,
        &format!("case \"$*\" in\n    *\"file mount\"*) echo 'stub file mount failure' >&2; exit 1 ;;\nesac\n{marker}"),
        1,
    );
    write_stub(fixture, "incus", &failing);
}

/// Repaired stub that keeps the listener process alive and binds the requested
/// port without starting a real Incus or SFTP service.
fn write_listening_file_mount_stub(fixture: &Fixture, name: &str) {
    let body = format!(
        r#"#!/bin/bash
printf '%s\n' "$*" >> "{log}"
if [ "$1" = "file" ] && [ "$2" = "mount" ]; then
    listen=""
    while [ "$#" -gt 0 ]; do
        if [ "$1" = "--listen" ]; then
            shift
            listen="$1"
        fi
        shift
    done
    port="${{listen##*:}}"
    exec -a incus /usr/bin/python3 -c 'import socket, sys, time
sock = socket.socket()
sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
sock.bind(("127.0.0.1", int(sys.argv[4])))
sock.listen(1)
time.sleep(30)
' file mount {name} "$port"
fi
if [ "$1" = "list" ]; then
    cat "{list}"
    exit 0
fi
if [ "$1" = "image" ]; then echo '[]'; exit 0; fi
if [ "$1" = "info" ]; then echo 'Status: STOPPED'; exit 0; fi
if [ "$1" = "storage" ] && [ "$2" = "info" ]; then echo 'info: {{name: default, driver: dir}}'; exit 0; fi
exit 0
"#,
        log = fixture.stub_log.display(),
        list = fixture.temp.path().join("incus-list.json").display(),
    );
    write_stub(fixture, "incus", &body);
}

fn file_access_call_port(fixture: &Fixture, occurrence: usize) -> i32 {
    let line = fixture
        .stub_log()
        .lines()
        .filter(|line| line.contains("file mount"))
        .nth(occurrence)
        .expect("file mount call")
        .to_string();
    let address = line
        .split_whitespace()
        .find(|part| part.starts_with("127.0.0.1:"))
        .expect("listen address");
    address
        .rsplit(':')
        .next()
        .expect("listen port")
        .parse()
        .expect("numeric port")
}

pub fn test_workspace_file_access_enable_failure() {
    let fixture = Fixture::new("ops-workspace-file-access-failure");
    mutate_fixture_list(&fixture, |list| {
        fixture_environment_mut(list, "lab")["status"] = json!("Running");
    });
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    write_failing_file_mount_stub(&fixture);
    assert_eq!(
        backend.invoke("enableFileAccess", json!(["lab"])),
        json!("")
    );
    backend.wait_for("file access failure", || {
        error_message(&backend).contains("Root file access failed to start")
    });
    let state_dir = fixture.state.to_string_lossy();
    let state_path = PathBuf::from(file_access_state_path(&state_dir, "lab"));
    let log_path = fixture.state.join("file-access/lab.log");
    assert!(!state_path.exists(), "failed listener left a state file");
    assert!(!log_path.exists(), "failed listener left a log");
    let lab = env_named(&backend.environments_json(), "lab")
        .expect("lab row")
        .clone();
    assert_eq!(lab.get("fileAccessActive"), Some(&json!(false)));
    assert_eq!(lab.get("fileAccessPort"), Some(&json!(0)));
    assert!(
        error_message(&backend).contains("stub file mount failure"),
        "listener failure detail was lost: {}",
        error_message(&backend)
    );
    let port = file_access_call_port(&fixture, 0);
    assert!(
        is_host_port_available(port),
        "failed listener kept port {port}"
    );

    write_listening_file_mount_stub(&fixture, "lab");
    backend.clear_error();
    assert_eq!(
        backend.invoke("enableFileAccess", json!(["lab"])),
        json!("")
    );
    backend.wait_for("listener retry", || {
        env_named(&backend.environments_json(), "lab")
            .and_then(|row| row.get("fileAccessActive"))
            .and_then(Value::as_bool)
            == Some(true)
    });
    let state = read_json(&state_path);
    assert_eq!(
        state.get("port"),
        Some(&json!(port)),
        "retry did not reuse the released port"
    );
    assert_eq!(file_access_call_port(&fixture, 1), port);
    assert!(backend
        .string_property("statusMessage")
        .contains(&format!("127.0.0.1:{port}")));

    backend.invoke("disableFileAccess", json!(["lab"]));
    backend.wait_for("listener cleanup", || {
        !state_path.exists()
            && env_named(&backend.environments_json(), "lab")
                .and_then(|row| row.get("fileAccessActive"))
                .and_then(Value::as_bool)
                == Some(false)
    });
    backend.wait_for("port released", || is_host_port_available(port));
}

pub fn test_workspace_diff_error_and_stale_generation() {
    let fixture = Fixture::new("ops-workspace-diff-errors");
    for snapshot in ["snap-error", "snap-slow", "snap-fresh"] {
        write_file(
            &fixture
                .workspaces
                .join(format!(".snapshots/dev/{snapshot}/base.txt")),
            "base\n",
        );
    }
    let rsync_log = fixture.temp.path().join("rsync.log");
    write_stub(
        &fixture,
        "rsync",
        &format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> "{log}"
echo 'rsync fixture failure' >&2
exit 1
"#,
            log = rsync_log.display()
        ),
    );
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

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
    assert_eq!(backend.property("diffLoading"), json!(false));

    backend.invoke("loadWorkspaceDiff", json!(["dev", "snap-error"]));
    assert_eq!(backend.property("diffLoading"), json!(true));
    backend.wait_for("rsync failure summary", || {
        backend
            .property("diffSummary")
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .contains("rsync fixture failure")
    });
    assert_eq!(backend.property("diffLoading"), json!(false));
    assert_eq!(backend.property("diffEntries"), json!([]));
    assert!(stub_calls(&fixture, "rsync").contains("snap-error"));

    let slow_pid_path = fixture.temp.path().join("slow-rsync.pid");
    write_stub(
        &fixture,
        "rsync",
        &format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> "{log}"
case "$*" in
    *snap-slow*) echo $$ > "{pid}"; exec /bin/sleep 60 ;;
esac
exit 0
"#,
            log = rsync_log.display(),
            pid = slow_pid_path.display()
        ),
    );
    backend.invoke("loadWorkspaceDiff", json!(["dev", "snap-slow"]));
    backend.wait_for("slow rsync start", || {
        stub_calls(&fixture, "rsync").contains("snap-slow")
    });
    assert_eq!(backend.property("diffLoading"), json!(true));
    let slow_pid: i32 = fs::read_to_string(&slow_pid_path)
        .expect("slow rsync pid")
        .trim()
        .parse()
        .expect("numeric pid");

    backend.invoke("loadWorkspaceDiff", json!(["dev", "snap-fresh"]));
    backend.wait_for("latest diff applied", || {
        let latest = backend.property("diffSummary");
        latest.get("snapshotName") == Some(&json!("snap-fresh"))
            && latest.get("error") == Some(&json!(""))
            && backend.property("diffLoading") == json!(false)
    });
    assert!(stub_calls(&fixture, "rsync").contains("snap-fresh"));
    backend.wait_for("stale rsync killed", || {
        !Path::new(&format!("/proc/{slow_pid}")).exists()
    });
    assert_eq!(
        backend.property("diffSummary").get("snapshotName"),
        Some(&json!("snap-fresh")),
        "stale worker overwrote the latest diff"
    );
}

fn provision_create_args(name: &str, disk: &str, ram: &str, cpu: i32) -> Value {
    let mut args = harness::create_args(name);
    let values = args.as_array_mut().expect("create args array");
    values[3] = json!(disk);
    values[4] = json!(ram);
    values[5] = json!(cpu);
    args
}

pub fn test_provision_validation_and_resource_bounds() {
    let fixture = Fixture::new("ops-provision-validation");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);
    let calls_before = incus_call_count(&fixture);

    for (name, expected) in [
        ("", "Please enter a valid environment name"),
        ("!!!", "Please enter a valid environment name"),
        ("dev", "already exists"),
    ] {
        backend.invoke("createEnvironment", harness::create_args(name));
        assert!(
            error_message(&backend).contains(expected),
            "name {name:?}: {}",
            error_message(&backend)
        );
        backend.clear_error();
    }
    for (disk, ram, cpu, expected) in [
        ("40GiB", "8GiB", 0, "CPU cores must be between 1 and 1024."),
        ("40GiB", "8GiB", -1, "CPU cores must be between 1 and 1024."),
        (
            "40GiB",
            "8GiB",
            1025,
            "CPU cores must be between 1 and 1024.",
        ),
        ("40GiB", "0GiB", 4, "The RAM limit is invalid."),
        ("40GiB", "-1GiB", 4, "The RAM limit is invalid."),
        (
            "40GiB",
            "999999999999999999999GiB",
            4,
            "The RAM limit is invalid.",
        ),
        ("0GiB", "8GiB", 4, "The disk quota is invalid."),
        ("-1GiB", "8GiB", 4, "The disk quota is invalid."),
        (
            "999999999999999999999GiB",
            "8GiB",
            4,
            "The disk quota is invalid.",
        ),
    ] {
        backend.invoke(
            "createEnvironment",
            provision_create_args("bounded", disk, ram, cpu),
        );
        assert!(
            error_message(&backend).contains(expected),
            "quota {cpu}/{ram}/{disk}: {}",
            error_message(&backend)
        );
        backend.clear_error();
    }
    let calls_before_os = incus_call_count(&fixture);
    let mut unknown_os_args = harness::create_args("fresh-os");
    unknown_os_args.as_array_mut().expect("create args array")[1] = json!("unknown-os");
    backend.invoke("createEnvironment", unknown_os_args);
    assert!(
        error_message(&backend).contains("Unknown OS catalog entry: unknown-os"),
        "{}",
        error_message(&backend)
    );
    backend.clear_error();
    assert!(!backend.busy());
    assert_eq!(incus_call_count(&fixture), calls_before_os);
    let environments = backend.environments_json();
    assert!(
        environments
            .as_array()
            .expect("environment list")
            .iter()
            .all(|entry| entry.get("name").and_then(Value::as_str) != Some("fresh-os")),
        "unknown OS must not create an environment: {environments}"
    );

    backend.invoke("downloadOsImage", json!(["unknown-os"]));
    assert!(error_message(&backend).contains("Unknown OS catalog entry: unknown-os"));
    backend.clear_error();

    for (source, new_name, expected) in [
        ("", "fresh-clone", "Source environment '' was not found."),
        (
            "ghost",
            "fresh-clone",
            "Source environment 'ghost' was not found.",
        ),
        ("dev", "lab", "already exists"),
        ("dev", "!!!", "Please enter a valid environment name"),
    ] {
        backend.invoke("cloneEnvironment", json!([source, new_name]));
        assert!(
            error_message(&backend).contains(expected),
            "clone {source} -> {new_name}: {}",
            error_message(&backend)
        );
        backend.clear_error();
    }
    assert_error_contains(
        &backend.invoke(
            "updateEnvironmentResources",
            json!(["dev", -1, "8GiB", "40GiB", "", "", ""]),
        ),
        "CPU cores must be between 1 and 1024.",
    );
    backend.invoke("toggleStartStop", json!(["tpl"]));
    assert!(error_message(&backend).contains("Cannot start or stop a template"));
    backend.clear_error();
    assert_no_new_incus_calls(&fixture, calls_before);
    assert!(!backend.busy());

    // Cloning a running environment or a template stays allowed; only direct
    // start of a template is refused.
    backend.invoke("cloneEnvironment", json!(["lab", "clone-from-running"]));
    backend.wait_for_idle(&fixture);
    assert!(fixture
        .stub_log()
        .contains("copy lab clone-from-running --instance-only --stateless"));
    backend.invoke("cloneEnvironment", json!(["tpl", "clone-from-template"]));
    backend.wait_for_idle(&fixture);
    assert!(fixture
        .stub_log()
        .contains("config unset clone-from-template user.aibox.template"));

    backend.invoke(
        "createEnvironment",
        provision_create_args("bounded-create", "45GiB", "7GiB", 3),
    );
    backend.wait_for_idle(&fixture);
    let log = fixture.stub_log();
    assert!(log.contains("bounded-create -s default -p default -p ai-gui"));
    assert!(log.contains("-c limits.cpu=3 -c limits.memory=7GiB -d root,size=45GiB"));
    assert!(log.contains("-c limits.processes=4096"));

    backend.invoke(
        "updateEnvironmentResources",
        json!(["dev", 3, "6GiB", "40GiB", "512", "Unlimited", "Off"]),
    );
    backend.wait_for_idle(&fixture);
    let log = fixture.stub_log();
    assert!(log.contains("config set dev limits.cpu=3"));
    assert!(log.contains("config set dev limits.memory=6GiB"));
    assert!(log.contains("config device set dev root size=40GiB"));
    assert!(log.contains("config set dev limits.processes=512"));
    assert!(log.contains("config set dev limits.memory.swap=false"));
}

pub fn test_demo_mode_workspace_and_provision_isolation() {
    with_demo(|| {
        let fixture = Fixture::new("ops-demo-isolation");
        let rsync_log = fixture.temp.path().join("rsync.log");
        write_stub(
            &fixture,
            "rsync",
            &format!(
                r#"#!/bin/sh
printf '%s\n' "$*" >> "{log}"
exit 0
"#,
                log = rsync_log.display()
            ),
        );
        let backend = BackendHandle::new();
        backend.configure(&fixture.project, true);
        let calls_before = incus_call_count(&fixture);
        let rsync_before = stub_calls(&fixture, "rsync").len();

        backend.invoke("loadWorkspaceDiff", json!(["flutter-pos", "snap-a"]));
        assert_eq!(backend.property("diffLoading"), json!(false));
        let entries = backend.property("diffEntries");
        assert_eq!(entries.as_array().map(Vec::len), Some(3));
        let summary = backend.property("diffSummary");
        assert_eq!(summary.get("totalCount"), Some(&json!(3)));
        assert_eq!(summary.get("error"), Some(&json!("")));
        assert_eq!(stub_calls(&fixture, "rsync").len(), rsync_before);

        backend.invoke("toggleStartStop", json!(["flutter-pos"]));
        assert_eq!(
            backend.string_property("statusMessage"),
            "[Demo] Stopped environment 'flutter-pos'."
        );
        // Root file access needs a running environment, so start it again.
        backend.invoke("toggleStartStop", json!(["flutter-pos"]));
        assert_eq!(
            backend.string_property("statusMessage"),
            "[Demo] Started environment 'flutter-pos'."
        );
        backend.invoke("prefetchOsImage", json!(["ubuntu-24.04"]));
        backend.invoke("copyAiCommand", json!(["flutter-pos"]));
        assert!(backend
            .string_property("statusMessage")
            .contains("Copied command:"));
        assert!(!backend.busy());
        assert_eq!(incus_call_count(&fixture), calls_before);
        assert_eq!(stub_calls(&fixture, "rsync").len(), rsync_before);

        let state_path = PathBuf::from(file_access_state_path(
            &fixture.state.to_string_lossy(),
            "flutter-pos",
        ));
        backend.invoke("enableFileAccess", json!(["flutter-pos"]));
        assert!(error_message(&backend).is_empty());
        assert_eq!(
            backend.string_property("statusMessage"),
            "[Demo] Root file access enabled for 'flutter-pos'."
        );
        assert!(!state_path.exists(), "demo mode wrote a file access state");

        // Snapshot actions are inert in demo mode: status only, no task, no Incus.
        backend.invoke("createSnapshot", json!(["flutter-pos", "demo-snap"]));
        assert_eq!(
            backend.string_property("statusMessage"),
            "[Demo] Saved snapshot 'demo-snap' for 'flutter-pos'."
        );
        let created_environments = backend.environments_json();
        let created = harness::find_env(&created_environments, "flutter-pos");
        assert!(
            created["snapshots"].as_array().is_some_and(|list| list
                .iter()
                .any(|value| { value.get("name").and_then(Value::as_str) == Some("demo-snap") })),
            "demo snapshot was not added: {created}"
        );

        backend.invoke(
            "restoreSnapshot",
            json!(["flutter-pos", "demo-snap", "both"]),
        );
        assert_eq!(
            backend.string_property("statusMessage"),
            "[Demo] Restored 'flutter-pos' to snapshot 'demo-snap'."
        );

        backend.invoke("deleteSnapshot", json!(["flutter-pos", "demo-snap"]));
        assert_eq!(
            backend.string_property("statusMessage"),
            "[Demo] Deleted snapshot 'demo-snap'."
        );
        let deleted_environments = backend.environments_json();
        let deleted = harness::find_env(&deleted_environments, "flutter-pos");
        assert!(
            deleted["snapshots"].as_array().is_none_or(|list| list
                .iter()
                .all(|value| value.get("name").and_then(Value::as_str) != Some("demo-snap"))),
            "demo snapshot was not deleted: {deleted}"
        );
        assert!(!backend.busy());
        assert_eq!(incus_call_count(&fixture), calls_before);
    });
}
