//! Focused `Backend` scenarios for the small network and config domains.
//!
//! A separate binary keeps these cases reviewable without growing
//! `backend_domains.rs`. They use the same project-mode `Fixture`: fake Incus,
//! stubbed desktop helpers, and a private secrets store. No daemon or desktop
//! session is contacted; the network preflight case uses the host resolver for
//! `.invalid` only.

#[path = "support/backend_small_network.rs"]
mod backend_small_network;
#[path = "support/backend_harness.rs"]
mod harness;
mod support;

use std::cell::Cell;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::net::TcpListener;
use std::os::raw::c_void;
use std::path::{Path, PathBuf};

use aibox_app as _;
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

/// Starts a task whose fake Incus call blocks, runs checks while `busy` is set,
/// then releases the fake call and waits for the task to finish.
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

/// Counts task commands only. The backend's background workers keep polling
/// `list`, `image`, and `storage`, which must not look like a started task.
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

fn assert_no_new_incus_calls(fixture: &Fixture, before: usize) {
    assert_eq!(
        incus_call_count(fixture),
        before,
        "a rejected call started a task:\n{}",
        fixture.stub_log()
    );
}

fn config_json(fixture: &Fixture) -> Value {
    let path = fixture.project.join(".aibox/config.json");
    let text = fs::read_to_string(&path).expect("read config.json");
    serde_json::from_str(&text).expect("parse config.json")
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

/// Adds a proxy device to the fake Incus list so the parsed environment
/// already owns `host_port` before the backend starts.
fn fixture_add_proxy_forward(fixture: &Fixture, environment_name: &str, host_port: i32) {
    mutate_fixture_list(fixture, |list| {
        let environment = fixture_environment_mut(list, environment_name);
        let device_name = format!("fwd-{host_port}");
        let object = environment.as_object_mut().expect("environment object");
        let devices = object.entry("devices").or_insert_with(|| json!({}));
        devices[device_name.as_str()] = json!({
            "type": "proxy",
            "listen": format!("tcp:127.0.0.1:{host_port}"),
            "connect": "tcp:127.0.0.1:80"
        });
    });
}

fn fixture_set_config_value(fixture: &Fixture, environment_name: &str, key: &str, value: &str) {
    mutate_fixture_list(fixture, |list| {
        let environment = fixture_environment_mut(list, environment_name);
        let object = environment.as_object_mut().expect("environment object");
        object.entry("config").or_insert_with(|| json!({}))[key] = json!(value);
    });
}

/// Returns a currently free port so the host bind check in port validation
/// never decides the outcome of a scenario.
fn free_port(bind_address: &str, excluded: &[i32]) -> i32 {
    loop {
        let listener = TcpListener::bind((bind_address, 0)).expect("bind ephemeral port");
        let port = listener.local_addr().expect("listener address").port() as i32;
        drop(listener);
        if !excluded.contains(&port) {
            return port;
        }
    }
}

/// Adds a forward on a port picked at runtime. A port can be claimed by
/// another process between the probe and the validation bind, so retry only
/// that specific race and fail on any other validation error.
fn add_forward(
    backend: &BackendHandle,
    method: &str,
    bind_address: &str,
    excluded: &[i32],
    args: impl Fn(i32) -> Value,
) -> i32 {
    let mut excluded = excluded.to_vec();
    for _ in 0..5 {
        let port = free_port(bind_address, &excluded);
        let result = backend.invoke(method, args(port));
        if result == json!("") {
            return port;
        }
        assert!(
            result
                .as_str()
                .unwrap_or_default()
                .contains("already in use"),
            "unexpected port forward error: {result}"
        );
        excluded.push(port);
    }
    panic!("could not find a free host port after 5 attempts");
}

// ---------------------------------------------------------------------------
// Network guards
// ---------------------------------------------------------------------------

fn test_network_rejects_empty_missing_and_busy_inputs() {
    let fixture = Fixture::new("small-network-guards");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    let before = incus_call_count(&fixture);
    backend.invoke("setNetworkMode", json!(["", "online", ""]));
    assert_no_new_incus_calls(&fixture, before);

    backend.invoke("setNetworkMode", json!(["lab", "bogus", ""]));
    assert!(error_message(&backend).contains("Unsupported network mode"));
    assert_no_new_incus_calls(&fixture, before);
    assert!(!backend.busy());

    backend.clear_error();
    backend.invoke("setNetworkMode", json!(["lab", "allowlist", ""]));
    assert!(error_message(&backend).contains("at least one"));
    assert_no_new_incus_calls(&fixture, before);

    backend.clear_error();
    backend.invoke("setNetworkMode", json!(["lab", "allowlist", "bad_host!"]));
    assert!(
        error_message(&backend).contains("Invalid allowlist entry"),
        "actual error: {}",
        error_message(&backend)
    );
    assert_no_new_incus_calls(&fixture, before);
    assert!(!backend.busy());

    backend.clear_error();
    backend.invoke("refreshNetworkAllowlist", json!(["ghost"]));
    backend.invoke("refreshNetworkAllowlist", json!([""]));
    backend.invoke("setEgressRecording", json!(["ghost", true]));
    backend.invoke("setEgressRecording", json!(["", true]));
    backend.invoke(
        "addEgressDestinationToAllowlist",
        json!(["", "203.0.113.10"]),
    );
    assert_no_new_incus_calls(&fixture, before);
    assert!(error_message(&backend).is_empty());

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
            let busy_error = error_message(&backend);
            let calls = incus_call_count(&fixture);
            backend.invoke("setNetworkMode", json!(["lab", "online", ""]));
            backend.invoke("refreshNetworkAllowlist", json!(["lab"]));
            backend.invoke("setEgressRecording", json!(["lab", true]));
            backend.invoke("setEgressRecording", json!(["ghost", true]));
            assert!(backend.busy(), "the slow task ended before the checks ran");
            assert_eq!(error_message(&backend), busy_error);
            assert_eq!(
                incus_call_count(&fixture),
                calls,
                "a busy network call launched another task:\n{}",
                fixture.stub_log()
            );
        },
    );
}

fn test_network_port_forward_validation_matrix() {
    let duplicate_port = free_port("127.0.0.1", &[]);
    let fixture = Fixture::new("small-network-ports");
    fixture_add_proxy_forward(&fixture, "lab", duplicate_port);
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    let before = incus_call_count(&fixture);
    assert_error_contains(
        &backend.invoke("addPortForward", json!(["", 41111, 80])),
        "Select an environment first.",
    );
    assert_error_contains(
        &backend.invoke("addPortForward", json!(["ghost", 41111, 80])),
        "Environment 'ghost' was not found.",
    );
    assert_error_contains(
        &backend.invoke("addPortForward", json!(["lab", 0, 80])),
        "Host port must be between 1024 and 65535",
    );
    assert_error_contains(
        &backend.invoke("addPortForward", json!(["lab", 70000, 80])),
        "Host port must be between 1024 and 65535",
    );
    assert_error_contains(
        &backend.invoke("addPortForward", json!(["lab", 41111, 0])),
        "Container port must be between 1 and 65535.",
    );
    assert_error_contains(
        &backend.invoke("addPortForward", json!(["lab", 41111, 70000])),
        "Container port must be between 1 and 65535.",
    );
    assert_error_contains(
        &backend.invoke("addPortForward", json!(["lab", duplicate_port, 80])),
        &format!("Host port {duplicate_port} is already forwarded on 'lab'."),
    );
    assert_error_contains(
        &backend.invoke(
            "addPortForwardWithBind",
            json!(["lab", 41111, 80, true, false]),
        ),
        "Confirm LAN exposure",
    );
    assert_no_new_incus_calls(&fixture, before);
    assert!(!backend.busy());

    // A localhost bind is the default, and an explicit LAN bind needs the
    // confirmation flag. Both addresses must reach the generated task log.
    let mut used = vec![duplicate_port];
    let local_port = add_forward(
        &backend,
        "addPortForwardWithBind",
        "127.0.0.1",
        &used,
        |port| json!(["lab", port, 80, false, false]),
    );
    used.push(local_port);
    backend.wait_for_idle(&fixture);
    assert!(
        fixture
            .stub_log()
            .contains(&format!("listen=tcp:127.0.0.1:{local_port}")),
        "localhost bind missing:\n{}",
        fixture.stub_log()
    );

    let lan_port = add_forward(
        &backend,
        "addPortForwardWithBind",
        "0.0.0.0",
        &used,
        |port| json!(["lab", port, 443, true, true]),
    );
    used.push(lan_port);
    backend.wait_for_idle(&fixture);
    assert!(
        fixture
            .stub_log()
            .contains(&format!("listen=tcp:0.0.0.0:{lan_port}")),
        "LAN bind missing:\n{}",
        fixture.stub_log()
    );

    // `addPortForward` keeps the same localhost default as the explicit call.
    let plain_port = add_forward(&backend, "addPortForward", "127.0.0.1", &used, |port| {
        json!(["lab", port, 8080])
    });
    used.push(plain_port);
    backend.wait_for_idle(&fixture);
    assert!(fixture
        .stub_log()
        .contains(&format!("listen=tcp:127.0.0.1:{plain_port}")));

    backend.clear_error();
    let busy_port = Cell::new(0);
    with_slow_task(
        &fixture,
        &backend,
        "config device add lab fwd-",
        || {
            busy_port.set(add_forward(
                &backend,
                "addPortForwardWithBind",
                "127.0.0.1",
                &used,
                |port| json!(["lab", port, 8080, false, false]),
            ));
        },
        || {
            fixture.wait_for_stub_idle();
            let calls = incus_call_count(&fixture);
            let busy_error = error_message(&backend);
            backend.invoke("removePortForward", json!(["", "fwd-1"]));
            backend.invoke("removePortForward", json!(["lab", ""]));
            backend.invoke(
                "removePortForward",
                json!(["lab", format!("fwd-{}", busy_port.get())]),
            );
            assert!(backend.busy());
            assert_eq!(error_message(&backend), busy_error);
            assert_eq!(
                incus_call_count(&fixture),
                calls,
                "extra call while busy:\n{}",
                fixture.stub_log()
            );
        },
    );
    assert!(!fixture
        .stub_log()
        .contains(&format!("device remove lab fwd-{}", busy_port.get())));

    backend.clear_error();
    let before = incus_call_count(&fixture);
    backend.invoke("removePortForward", json!(["", "fwd-1"]));
    backend.invoke("removePortForward", json!(["lab", ""]));
    assert_no_new_incus_calls(&fixture, before);
    backend.invoke(
        "removePortForward",
        json!(["lab", format!("fwd-{local_port}")]),
    );
    backend.wait_for_idle(&fixture);
    assert!(fixture
        .stub_log()
        .contains(&format!("device remove lab fwd-{local_port}")));

    let before_open = fixture.stub_calls("xdg-open").len();
    backend.invoke("openForwardedPort", json!([0]));
    backend.invoke("openForwardedPort", json!([70000]));
    assert_eq!(fixture.stub_calls("xdg-open").len(), before_open);
    backend.invoke("openForwardedPort", json!([plain_port]));
    backend.wait_for("xdg-open forwarded URL", || {
        fixture
            .stub_calls("xdg-open")
            .contains(&format!("http://127.0.0.1:{plain_port}"))
    });
}

fn test_network_allowlist_destination_and_recording_edges() {
    let fixture = Fixture::new("small-network-allowlist");
    fixture_set_config_value(&fixture, "lab", "user.aibox.netmode", "allowlist");
    fixture_set_config_value(&fixture, "lab", "user.aibox.netallow", "203.0.113.10");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);
    backend.clear_error();

    let before = incus_call_count(&fixture);
    backend.invoke("addEgressDestinationToAllowlist", json!(["lab", ""]));
    assert_no_new_incus_calls(&fixture, before);

    backend.invoke(
        "addEgressDestinationToAllowlist",
        json!(["lab", "bad_host!"]),
    );
    assert!(error_message(&backend).contains("Invalid allowlist entry"));
    assert_no_new_incus_calls(&fixture, before);
    assert!(!backend.busy());

    // A destination that is already allowed is a no-op: no ACL rewrite, no task.
    backend.clear_error();
    let already_allowed = incus_call_count(&fixture);
    for destination in ["203.0.113.10", " 203.0.113.10 "] {
        backend.invoke(
            "addEgressDestinationToAllowlist",
            json!(["lab", destination]),
        );
        assert!(
            error_message(&backend).is_empty(),
            "unexpected error for '{destination}'"
        );
        assert_no_new_incus_calls(&fixture, already_allowed);
    }
    assert!(!backend.busy());

    backend.clear_error();
    backend.invoke(
        "addEgressDestinationToAllowlist",
        json!(["lab", "198.51.100.7"]),
    );
    backend.wait_for_idle(&fixture);
    let log = fixture.stub_log();
    assert!(log.contains("destination=203.0.113.10/32"), "log: {log}");
    assert!(log.contains("destination=198.51.100.7/32"), "log: {log}");

    backend.clear_error();
    backend.invoke("setEgressRecording", json!(["lab", true]));
    backend.wait_for_idle(&fixture);
    assert!(fixture.stub_log().contains("aibox-log-lab"));

    backend.clear_error();
    backend.invoke("setEgressRecording", json!(["lab", false]));
    backend.wait_for_idle(&fixture);
    assert!(fixture
        .stub_log()
        .contains("config unset lab user.aibox.egresslog"));

    // Demo mode serves canned rows synchronously; it must not spawn a log
    // worker or touch the stubbed journalctl helper.
    with_demo(|| {
        let demo_fixture = Fixture::new("small-network-demo-log");
        let demo_backend = BackendHandle::new();
        demo_backend.configure(&demo_fixture.project, true);
        demo_backend.invoke("refreshEgressLog", json!(["ghost"]));
        let before = incus_call_count(&demo_fixture);
        demo_backend.invoke("refreshEgressLog", json!(["flutter-pos"]));
        assert_eq!(
            demo_backend.string_property("egressLogsEnvName"),
            "flutter-pos"
        );
        assert!(demo_backend
            .property("egressLogs")
            .as_array()
            .is_some_and(|rows| !rows.is_empty()));
        assert_eq!(incus_call_count(&demo_fixture), before);
        assert!(demo_fixture.stub_calls("journalctl").is_empty());
    });
}

// ---------------------------------------------------------------------------
// Config validation
// ---------------------------------------------------------------------------

fn test_config_rejects_out_of_range_and_corrupt_state() {
    let fixture = Fixture::new("small-config-corrupt");
    let config_path = fixture.project.join(".aibox/config.json");
    write_file(&config_path, "{ this is not JSON");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);

    // A corrupt file falls back to defaults instead of aborting configure.
    assert_eq!(backend.property("firstRun"), json!(true));
    assert_eq!(backend.string_property("defaultDisk"), "35GiB");
    assert_eq!(backend.property("defaultCpu"), json!(4));
    assert_eq!(backend.property("staleDays"), json!(30));
    assert!(error_message(&backend).is_empty());

    // Locations still save after the fallback.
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

    // Create options own disk, RAM, swap, and CPU validation.
    assert_error_contains(
        &backend.invoke(
            "saveCreateOptions",
            json!(["-5GiB", "4GiB", "Off,Host", "4"]),
        ),
        "disk quota value",
    );
    assert_error_contains(
        &backend.invoke(
            "saveCreateOptions",
            json!(["35GiB", "not-a-size", "Off,Host", "4"]),
        ),
        "RAM limit value",
    );
    assert_error_contains(
        &backend.invoke(
            "saveCreateOptions",
            json!(["35GiB", "4GiB", "Off,Host", "0"]),
        ),
        "CPU core values must be whole numbers between 1 and 1024.",
    );
    assert_error_contains(
        &backend.invoke(
            "saveCreateOptions",
            json!(["35GiB", "4GiB", "Off,Host", "1025"]),
        ),
        "CPU core values must be whole numbers between 1 and 1024.",
    );
    // A reversed CPU list is accepted verbatim; no reordering is performed.
    assert_eq!(
        backend.invoke(
            "saveCreateOptions",
            json!(["35GiB", "4GiB", "Off,Host", "8,4"])
        ),
        json!("")
    );
    assert_eq!(
        config_json(&fixture).get("cpuOptions"),
        Some(&json!([8, 4]))
    );

    assert_error_contains(
        &backend.invoke("saveIdleStopSettings", json!([-1])),
        "Idle auto-stop timeout must be between 0 (off) and 1440 minutes.",
    );
    assert_error_contains(
        &backend.invoke("saveIdleStopSettings", json!([1441])),
        "Idle auto-stop timeout must be between 0 (off) and 1440 minutes.",
    );
    assert_error_contains(
        &backend.invoke("saveStaleSettings", json!([-1])),
        "Stale threshold must be between 1 and 3650 days.",
    );
    assert_error_contains(
        &backend.invoke("saveStaleSettings", json!([3651])),
        "Stale threshold must be between 1 and 3650 days.",
    );
    assert_error_contains(
        &backend.invoke("saveWatchdogSettings", json!([true, 90, 80, false])),
        "Disk critical threshold must be higher than the warning threshold",
    );
    assert_error_contains(
        &backend.invoke("saveWatchdogSettings", json!([true, 49, 95, false])),
        "Disk warning threshold must be between 50% and 98%.",
    );
    assert_error_contains(
        &backend.invoke("saveAutoSnapshotSettings", json!([true, 0])),
        "Auto-snapshot retention must be between 1 and 50.",
    );
    assert_error_contains(
        &backend.invoke("saveAutoSnapshotSettings", json!([true, 51])),
        "Auto-snapshot retention must be between 1 and 50.",
    );

    assert_eq!(
        backend.invoke("saveSessionRecordingSettings", json!([true])),
        json!("")
    );
    assert_eq!(backend.property("recordSessions"), json!(true));
    assert_eq!(
        config_json(&fixture).get("recordSessions"),
        Some(&json!(true))
    );
    assert_eq!(
        backend.invoke("saveSessionRecordingSettings", json!([false])),
        json!("")
    );
    assert_eq!(backend.property("recordSessions"), json!(false));
    assert_eq!(
        config_json(&fixture).get("recordSessions"),
        Some(&json!(false))
    );
}

fn test_config_os_catalog_and_presets_validate() {
    let fixture = Fixture::new("small-config-catalog");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    let initial_catalog_len = backend.property("osCatalog").as_array().map_or(0, Vec::len);
    assert!(initial_catalog_len > 0, "default OS catalog is empty");

    assert_error_contains(
        &backend.invoke("saveOsEntry", json!(["", "", "alias", "Name", "", ""])),
        "OS ID must use lowercase letters",
    );
    assert_error_contains(
        &backend.invoke("saveOsEntry", json!(["", "UPPER CASE", "", "", "", ""])),
        "OS ID must use lowercase letters",
    );
    assert_error_contains(
        &backend.invoke("saveOsEntry", json!(["", "ubuntu-24.04", "", "", "", ""])),
        "already exists",
    );
    assert_error_contains(
        &backend.invoke(
            "saveOsEntry",
            json!(["", "custom-os", "bad alias!", "", "", ""]),
        ),
        "Image alias must use letters",
    );
    assert_error_contains(
        &backend.invoke(
            "saveOsEntry",
            json!(["missing", "custom-os", "", "", "", ""]),
        ),
        "no longer exists",
    );

    assert_eq!(
        backend.invoke(
            "saveOsEntry",
            json!([
                "",
                "custom-os",
                "debian/stable",
                "Custom OS",
                "Dev",
                "Test entry"
            ])
        ),
        json!("")
    );
    assert!(backend
        .string_property("statusMessage")
        .contains("Custom OS"));
    let catalog = config_json(&fixture);
    let saved = catalog
        .get("osCatalog")
        .and_then(Value::as_array)
        .and_then(|entries| {
            entries
                .iter()
                .find(|entry| entry.get("id").and_then(Value::as_str) == Some("custom-os"))
        })
        .expect("saved custom OS entry");
    assert_eq!(saved.get("alias"), Some(&json!("debian/stable")));

    assert_error_contains(
        &backend.invoke("setOsHidden", json!(["no-such-os", true])),
        "was not found",
    );
    assert_eq!(
        backend.invoke("setOsHidden", json!(["debian-12", true])),
        json!("")
    );
    let hidden_entries = backend.property("osCatalog");
    let hidden_debian = hidden_entries
        .as_array()
        .and_then(|entries| {
            entries
                .iter()
                .find(|entry| entry.get("id").and_then(Value::as_str) == Some("debian-12"))
        })
        .expect("debian entry after hiding");
    assert_eq!(hidden_debian.get("hidden"), Some(&json!(true)));
    let hidden_config = config_json(&fixture);
    assert_eq!(
        hidden_config
            .get("osCatalog")
            .and_then(Value::as_array)
            .and_then(|entries| {
                entries
                    .iter()
                    .find(|entry| entry.get("id").and_then(Value::as_str) == Some("debian-12"))
            })
            .and_then(|entry| entry.get("hidden")),
        Some(&json!(true))
    );
    assert_eq!(
        backend.invoke("setOsHidden", json!(["debian-12", false])),
        json!("")
    );

    assert_error_contains(
        &backend.invoke("removeOsEntry", json!(["no-such-os"])),
        "was not found",
    );
    assert_eq!(
        backend.invoke("removeOsEntry", json!(["custom-os"])),
        json!("")
    );
    assert_eq!(backend.invoke("resetOsCatalog", json!([])), json!(""));
    let restored = config_json(&fixture);
    assert_eq!(
        restored
            .get("osCatalog")
            .and_then(Value::as_array)
            .map_or(0, Vec::len),
        initial_catalog_len
    );
    assert_eq!(restored.get("defaultOsId"), Some(&json!("ubuntu-24.04")));

    assert_error_contains(
        &backend.invoke("savePreset", json!(["no-such-preset", "Title", "Sub"])),
        "no longer exists",
    );
    assert_error_contains(
        &backend.invoke("savePreset", json!(["full", "", ""])),
        "preset title cannot be empty",
    );
    assert_eq!(
        backend.invoke("savePreset", json!(["full", "Full stack", "Everything"])),
        json!("")
    );
    assert_eq!(
        backend.invoke("savePreset", json!(["full", "Full profile", "Updated"])),
        json!("")
    );
    let presets = config_json(&fixture);
    let full = presets
        .get("presets")
        .and_then(Value::as_array)
        .and_then(|entries| {
            entries
                .iter()
                .find(|entry| entry.get("id").and_then(Value::as_str) == Some("full"))
        })
        .expect("full preset");
    assert_eq!(full.get("title"), Some(&json!("Full profile")));

    assert_eq!(
        backend.invoke(
            "saveCreateOptions",
            json!(["35GiB,60GiB", "4GiB,6GiB", "Off,Host,4GiB", "2,4"])
        ),
        json!("")
    );
    assert_eq!(
        config_json(&fixture).get("defaultDisk"),
        Some(&json!("35GiB"))
    );
    assert_eq!(backend.invoke("resetCreateOptions", json!([])), json!(""));
    let defaults = config_json(&fixture);
    assert_eq!(defaults.get("defaultPresetId"), Some(&json!("full")));
    assert_eq!(defaults.get("defaultCpu"), Some(&json!(4)));

    assert_eq!(backend.invoke("saveDiffExcludes", json!([""])), json!(""));
    assert_eq!(config_json(&fixture).get("diffExcludes"), Some(&json!([])));
    assert_eq!(
        backend.invoke("saveDiffExcludes", json!(["node_modules/\n.DS_Store"])),
        json!("")
    );
    assert_eq!(
        config_json(&fixture).get("diffExcludes"),
        Some(&json!(["node_modules/", ".DS_Store"]))
    );

    // Unsafe exclude patterns are reported, not silently dropped.
    assert_error_contains(
        &backend.invoke("saveDiffExcludes", json!(["/etc/passwd"])),
        "must be relative to the workspace",
    );
    assert_error_contains(
        &backend.invoke("saveDiffExcludes", json!(["node_modules/, ../outside"])),
        "must not leave the workspace",
    );
    assert_eq!(
        config_json(&fixture).get("diffExcludes"),
        Some(&json!(["node_modules/", ".DS_Store"]))
    );

    // The same size rule guards the settings path, so an oversized quota is
    // rejected there too.
    assert_error_contains(
        &backend.invoke(
            "saveCreateOptions",
            json!(["35GiB,999999TiB", "4GiB,6GiB", "Off,Host,4GiB", "2,4"]),
        ),
        "Disk quota values must look like",
    );
    assert_error_contains(
        &backend.invoke(
            "saveCreateOptions",
            json!(["35GiB", "4GiB", "Off,Host", "2048"]),
        ),
        "between 1 and 1024",
    );
    assert_eq!(
        config_json(&fixture).get("defaultDisk"),
        Some(&json!("35GiB"))
    );

    assert_eq!(
        backend.invoke("saveAppearanceSettings", json!([" dark ", true, true])),
        json!("")
    );
    assert_eq!(backend.string_property("themeModeOverride"), "dark");
    assert_eq!(backend.property("highContrast"), json!(true));
    assert_eq!(backend.property("reduceMotion"), json!(true));
    assert_eq!(
        config_json(&fixture).get("themeModeOverride"),
        Some(&json!("dark"))
    );
    assert_error_contains(
        &backend.invoke("saveAppearanceSettings", json!(["purple", false, false])),
        "Theme mode override must be auto, light, or dark.",
    );
}

fn test_config_first_run_and_paths() {
    let fixture = Fixture::new("small-config-first-run");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);
    let config_path = fixture.project.join(".aibox/config.json");
    let original_config = fs::read_to_string(&config_path).expect("read config.json");

    let blocker = fixture.temp.path().join("blocker");
    write_file(&blocker, "not a directory");
    let invalid = blocker.join("nested");
    assert_error_contains(
        &backend.invoke("completeFirstRun", json!([invalid.to_string_lossy()])),
        "Could not create the system directory",
    );
    assert_eq!(backend.property("firstRun"), json!(false));
    assert_eq!(
        fs::read_to_string(&config_path).expect("config after failed first run"),
        original_config
    );

    let workspace = fixture.temp.path().join("reloaded-workspaces");
    let os_storage = fixture.temp.path().join("reloaded-os-images");
    assert_eq!(
        backend.invoke(
            "saveSettings",
            json!([workspace.to_string_lossy(), os_storage.to_string_lossy()])
        ),
        json!("")
    );
    let saved = config_json(&fixture);
    assert_eq!(
        saved.get("workspaceBase"),
        Some(&json!(workspace.to_string_lossy().as_ref()))
    );
    assert_eq!(
        saved.get("osStoragePath"),
        Some(&json!(os_storage.to_string_lossy().as_ref()))
    );

    let reloaded = BackendHandle::new();
    reloaded.configure(&fixture.project, true);
    assert_eq!(
        reloaded.string_property("workspaceBase"),
        workspace.to_string_lossy().as_ref()
    );
    assert_eq!(
        reloaded.string_property("osStoragePath"),
        os_storage.to_string_lossy().as_ref()
    );
    assert_eq!(reloaded.property("firstRun"), json!(false));

    let system_root = fixture.temp.path().join("system-root");
    assert_eq!(
        backend.invoke("completeFirstRun", json!([system_root.to_string_lossy()])),
        json!("")
    );
    let first_run_config = read_json(&system_root.join("config.json"));
    assert_eq!(
        first_run_config.get("firstRunCompleted"),
        Some(&json!(true))
    );
    assert_eq!(
        backend.string_property("systemPath"),
        system_root.to_string_lossy().as_ref()
    );
    assert_eq!(
        backend.string_property("workspaceBase"),
        format!("{}/workspaces", system_root.display())
    );
    assert_eq!(backend.property("firstRun"), json!(false));
}

extern "C" {
    fn aibox_test_backend_selected_index_spy_new(ptr: *mut c_void) -> *mut c_void;
    fn aibox_test_backend_selected_index_spy_count(spy: *mut c_void) -> i32;
    fn aibox_test_backend_selected_index_spy_free(spy: *mut c_void);
}

fn test_sessions_replay_delete_and_log_guards() {
    let fixture = Fixture::new("small-sessions-edges");
    let backend = BackendHandle::new();
    let session_dir = fixture.sessions_dir().join("dev");
    let log_path = session_dir.join("1700000100.log");
    let timing_path = session_dir.join("1700000100.timing");
    write_file(&log_path, "replay body\n");
    write_file(&timing_path, "0.1 10\n");
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);
    backend.invoke("refreshRecordedSessions", json!([]));
    backend.wait_for_list_len("recordedSessions", 1);

    // Only the fixture bin is on PATH, so a host `scriptreplay` cannot
    // satisfy the presence check before the stub is installed.
    let _path = ScopedEnv::set("PATH", fixture.bin.to_string_lossy().as_ref());
    let log = log_path.to_string_lossy().to_string();
    let timing = timing_path.to_string_lossy().to_string();
    for args in [
        json!(["", ""]),
        json!([log, ""]),
        json!(["/nonexistent.log", timing]),
    ] {
        backend.clear_error();
        backend.invoke("replayRecordedSession", args);
        assert!(error_message(&backend).contains("Timing file missing"));
    }
    backend.clear_error();
    backend.invoke("replayRecordedSession", json!([log, timing]));
    assert!(error_message(&backend).contains("'scriptreplay' is not installed"));
    assert!(
        !fs::read_to_string(fixture.temp.path().join("xdg-terminal-exec.log"))
            .unwrap_or_default()
            .contains("scriptreplay")
    );

    // The stub only satisfies the presence check: the terminal helper logs
    // the generated replay command instead of opening a real terminal.
    harness::write_executable(&fixture.bin.join("scriptreplay"), "#!/bin/sh\nexit 0\n");
    backend.clear_error();
    backend.invoke("replayRecordedSession", json!([log_path, timing_path]));
    let terminal_log = fixture.temp.path().join("xdg-terminal-exec.log");
    backend.wait_for("replay command in terminal stub", || {
        fs::read_to_string(&terminal_log)
            .unwrap_or_default()
            .contains("scriptreplay")
    });
    let terminal_calls = fs::read_to_string(&terminal_log).unwrap_or_default();
    assert!(terminal_calls.contains("-t") && terminal_calls.contains("-O"));
    assert!(error_message(&backend).is_empty());
    drop(_path);

    let outside = fixture.temp.path().join("outside.log");
    write_file(&outside, "keep\n");
    for args in [json!(["", ""]), json!([outside.to_string_lossy(), ""])] {
        let refused = backend.invoke("deleteRecordedSession", args);
        assert!(refused
            .as_str()
            .unwrap_or_default()
            .contains("Refused to delete path outside"));
    }
    assert!(outside.exists(), "an outside path was deleted");
    assert!(log_path.exists() && timing_path.exists());

    assert_eq!(
        backend.invoke(
            "deleteRecordedSession",
            json!([log_path.to_string_lossy(), timing_path.to_string_lossy()])
        ),
        json!("")
    );
    assert!(!log_path.exists(), "session log was not deleted");
    assert!(!timing_path.exists(), "session timing was not deleted");
    backend.wait_for("recorded sessions refresh", || {
        backend
            .property("recordedSessions")
            .as_array()
            .is_some_and(|rows| rows.is_empty())
    });

    assert_eq!(
        backend.invoke("readRecordedSessionLog", json!(["/missing.log"])),
        json!("Session log not found.")
    );
    assert_eq!(
        backend.invoke("readOperationLog", json!(["missing-id"])),
        json!("Log file not found.")
    );
}

fn test_sessions_record_override_and_history_edges() {
    let fixture = Fixture::new("small-session-record-edges");
    aibox_core::history::record_operation_history(&aibox_core::history::RecordOperationParams {
        state_dir: fixture.state.to_str().expect("state dir"),
        max_entries: 100,
        description: "History edge",
        env_name: "dev",
        status: "failed",
        exit_code: 1,
        started_at_iso: "",
        log_bytes: b"boom\n",
        reason: "",
        secret_values: &[],
    })
    .expect("record history edge");

    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    let before = incus_call_count(&fixture);
    backend.invoke("setEnvironmentRecordSessions", json!(["", "on"]));
    assert_no_new_incus_calls(&fixture, before);
    for (mode, expected) in [
        ("inherit", "config unset dev user.aibox.record"),
        ("true", "config set dev user.aibox.record=true"),
        ("false", "config set dev user.aibox.record=false"),
        ("bogus", "config unset dev user.aibox.record"),
    ] {
        backend.invoke("setEnvironmentRecordSessions", json!(["dev", mode]));
        backend.wait_for_idle(&fixture);
        assert!(
            fixture.stub_log().contains(expected),
            "missing '{expected}' for mode '{mode}':\n{}",
            fixture.stub_log()
        );
    }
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
            backend.invoke("setEnvironmentRecordSessions", json!(["dev", "on"]));
            assert!(backend.busy());
            assert_eq!(incus_call_count(&fixture), calls);
        },
    );

    let marker = fixture.state.join("history-seen");
    backend.invoke("acknowledgeOperationHistory", json!([]));
    backend.invoke("acknowledgeOperationHistory", json!([]));
    assert!(marker.exists(), "acknowledge did not write the marker");
    backend.invoke("clearOperationHistory", json!([]));
    backend.invoke("clearOperationHistory", json!([]));
    assert_eq!(backend.property("operationHistory"), json!([]));
    assert!(!marker.exists(), "clear left the history marker behind");

    with_demo(|| {
        let demo_fixture = Fixture::new("small-session-record-demo");
        let demo = BackendHandle::new();
        demo.configure(&demo_fixture.project, true);
        let global_enabled = demo.property("recordSessions");
        for (mode, expected_override, expected_enabled) in [
            ("inherit", "inherit", global_enabled.clone()),
            ("true", "true", json!(true)),
            ("false", "false", json!(false)),
            ("invalid", "inherit", global_enabled),
        ] {
            demo.invoke("setEnvironmentRecordSessions", json!(["flutter-pos", mode]));
            let selected = demo.selected_env_json();
            assert_eq!(
                selected.get("recordOverride"),
                Some(&json!(expected_override))
            );
            assert_eq!(selected.get("recordEnabled"), Some(&expected_enabled));
        }
        demo.invoke("setEnvironmentRecordSessions", json!(["ghost", "on"]));
        demo.invoke("acknowledgeOperationHistory", json!([]));
        demo.invoke("acknowledgeOperationHistory", json!([]));
        demo.invoke("clearOperationHistory", json!([]));
        demo.invoke("clearOperationHistory", json!([]));
        assert_eq!(demo.property("operationHistory"), json!([]));
    });
}

fn test_secrets_validation_and_assignment_edges() {
    let fixture = Fixture::new("small-secrets-edges");
    fixture_set_config_value(&fixture, "dev", "user.aibox.secrets", "API_KEY");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    for (name, valid) in [
        ("VALID_KEY", true),
        ("_PRIVATE9", true),
        (" VALID_KEY ", true),
        ("lower", false),
        ("1LEAD", false),
        ("BAD-NAME", false),
        ("BAD NAME", false),
        ("", false),
    ] {
        assert_eq!(
            backend.invoke("isValidSecretName", json!([name])),
            json!(valid),
            "unexpected validity for '{name}'"
        );
    }
    for args in [json!(["", "value"]), json!(["bad name", "value"])] {
        let invalid = backend.invoke("saveSecret", args);
        assert!(!invalid.as_str().unwrap_or_default().is_empty());
    }
    // Empty values are stored verbatim; only names are validated.
    assert_eq!(
        backend.invoke("saveSecret", json!(["EMPTY_VALUE", ""])),
        json!("")
    );
    let rows = backend.property("secretsList");
    let row = rows
        .as_array()
        .and_then(|rows| {
            rows.iter()
                .find(|row| row.get("name").and_then(Value::as_str) == Some("EMPTY_VALUE"))
        })
        .expect("empty-value secret row");
    assert_eq!(row.get("value"), Some(&json!("")));

    assert_eq!(backend.invoke("deleteSecret", json!([""])), json!(""));
    assert_eq!(
        backend.invoke("copySecret", json!(["MISSING_SECRET"])),
        json!(false)
    );
    for (method, args) in [
        ("saveEnvironmentSecret", json!(["", "LOCAL_KEY", "v"])),
        ("saveEnvironmentSecret", json!(["dev", "bad name", "v"])),
        ("deleteEnvironmentSecret", json!(["", "LOCAL_KEY"])),
        ("deleteEnvironmentSecret", json!(["dev", "bad name"])),
        (
            "setEnvironmentLocalSecretEnabled",
            json!(["", "LOCAL_KEY", false]),
        ),
        (
            "setEnvironmentLocalSecretEnabled",
            json!(["dev", "bad name", false]),
        ),
    ] {
        let result = backend.invoke(method, args);
        assert!(
            !result.as_str().unwrap_or_default().is_empty(),
            "{method} accepted an invalid target"
        );
    }

    backend.invoke("setEnvironmentSecrets", json!(["dev", []]));
    backend.wait_for_idle(&fixture);
    assert!(fixture
        .stub_log()
        .contains("config unset dev user.aibox.secrets"));
    backend.invoke(
        "setEnvironmentSecrets",
        json!(["dev", ["API_KEY", "API_KEY", "bad name", "SECOND_KEY"]]),
    );
    backend.wait_for_idle(&fixture);
    assert!(fixture
        .stub_log()
        .contains("user.aibox.secrets=API_KEY,SECOND_KEY"));

    // A foreign name must not gain a binding, a task, or a per-environment store.
    let ghost_store = backend.invoke("environmentSecretsStorePath", json!(["ghost"]));
    let ghost_store = PathBuf::from(ghost_store.as_str().unwrap_or_default());
    let before = incus_call_count(&fixture);
    backend.clear_error();
    backend.invoke("setEnvironmentSecrets", json!(["ghost", ["API_KEY"]]));
    assert_eq!(
        error_message(&backend),
        "Environment 'ghost' was not found."
    );
    assert_no_new_incus_calls(&fixture, before);
    for (method, args) in [
        ("saveEnvironmentSecret", json!(["ghost", "LOCAL_KEY", "v"])),
        ("deleteEnvironmentSecret", json!(["ghost", "LOCAL_KEY"])),
        (
            "setEnvironmentLocalSecretEnabled",
            json!(["ghost", "LOCAL_KEY", false]),
        ),
    ] {
        assert_eq!(
            backend.invoke(method, args),
            json!("Environment 'ghost' was not found."),
            "{method} accepted a missing environment"
        );
        assert!(
            !ghost_store.exists(),
            "{method} created {}",
            ghost_store.display()
        );
    }

    assert_eq!(
        backend.invoke("saveSecret", json!(["API_KEY", "global"])),
        json!("")
    );
    assert_eq!(
        backend.invoke("saveSecret", json!(["UNUSED_KEY", "unused"])),
        json!("")
    );
    let wait_message =
        "Wait for the current operation to finish before hiding a secret from environments.";
    with_slow_task(
        &fixture,
        &backend,
        "start dev",
        || {
            backend.invoke("toggleStartStop", json!(["dev"]));
        },
        || {
            let result =
                backend.invoke("setGlobalSecretInstanceVisible", json!(["API_KEY", false]));
            assert_eq!(result.as_str().unwrap_or_default(), wait_message);
            assert!(fixture.task_lock_active(false));
        },
    );

    let before_calls = incus_call_count(&fixture);
    assert_eq!(
        backend.invoke(
            "setGlobalSecretInstanceVisible",
            json!(["UNUSED_KEY", false])
        ),
        json!("")
    );
    assert_eq!(incus_call_count(&fixture), before_calls);
    let hidden = backend.invoke("setGlobalSecretInstanceVisible", json!(["API_KEY", false]));
    assert_eq!(hidden, json!(""), "hide failed: {hidden}");
    backend.wait_for_idle(&fixture);
    // The assignment above is already mirrored in the engine cache, so the cleanup
    // rewrites the CSV without the hidden secret instead of dropping every name.
    assert!(
        fixture
            .stub_log()
            .contains("config set dev user.aibox.secrets=SECOND_KEY"),
        "secret binding was not cleared:\n{}",
        fixture.stub_log()
    );

    assert_eq!(
        backend.invoke("copyText", json!(["", "label"])),
        json!(false)
    );
    assert_eq!(
        backend.invoke("copyText", json!(["copied", ""])),
        json!(true)
    );
    assert_eq!(
        backend.string_property("statusMessage"),
        "Copied to clipboard."
    );
}

/// Reads the QML-facing `secretNames` binding of one environment.
fn environment_secret_names(backend: &BackendHandle, environment_name: &str) -> Vec<String> {
    backend
        .property("environments")
        .as_array()
        .and_then(|rows| {
            rows.iter()
                .find(|row| row.get("name").and_then(Value::as_str) == Some(environment_name))
        })
        .and_then(|row| row.get("secretNames"))
        .and_then(Value::as_array)
        .map(|names| {
            names
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn test_secret_mutations_keep_backend_cache_consistent() {
    let fixture = Fixture::new("small-secret-cache");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);
    backend.clear_error();

    for (name, value) in [
        ("API_KEY", "canary-global-one"),
        ("SECOND_KEY", "canary-global-two"),
    ] {
        assert_eq!(
            backend.invoke("saveSecret", json!([name, value])),
            json!("")
        );
    }
    // Load the environment rows first so the assignment path has a selected environment.
    backend.invoke("reloadEnvironmentSecrets", json!(["dev"]));
    assert_eq!(backend.string_property("environmentSecretsEnvName"), "dev");

    // A successful assignment is visible in the environment list without a manual refresh.
    backend.invoke(
        "setEnvironmentSecrets",
        json!(["dev", ["API_KEY", "SECOND_KEY"]]),
    );
    assert_eq!(
        environment_secret_names(&backend, "dev"),
        vec!["API_KEY".to_string(), "SECOND_KEY".to_string()],
        "the environment binding stayed stale after the assignment"
    );
    assert!(environment_secret_names(&backend, "lab").is_empty());
    backend.wait_for_idle(&fixture);

    // Hiding a global secret clears the invalid binding, keeps the valid one, and the cleanup
    // task writes exactly the remaining names because the engine cache is current.
    assert_eq!(
        backend.invoke("setGlobalSecretInstanceVisible", json!(["API_KEY", false])),
        json!("")
    );
    assert_eq!(
        environment_secret_names(&backend, "dev"),
        vec!["SECOND_KEY".to_string()],
        "the hidden global secret kept its environment binding"
    );
    let environment_rows = backend.property("environmentSecrets");
    let environment_row_names: Vec<&str> = environment_rows
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row.get("name").and_then(Value::as_str))
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(
        environment_row_names,
        vec!["SECOND_KEY"],
        "the environment rows still carry the hidden secret"
    );
    backend.wait_for_idle(&fixture);
    assert!(
        fixture.stub_log().contains("user.aibox.secrets=SECOND_KEY"),
        "the cleanup did not write the remaining binding:\n{}",
        fixture.stub_log()
    );

    // A rejected save leaves both caches untouched and never repeats the value.
    let canary = "canary-value-must-not-leak";
    let rows_before = backend.property("environmentSecrets");
    let list_before = backend.property("secretsList");
    let environments_before = backend.property("environments");
    let rejected = backend.invoke("saveEnvironmentSecret", json!(["dev", "API_KEY", canary]));
    let rejected_message = rejected.as_str().unwrap_or_default();
    assert!(
        rejected_message.contains("global secret"),
        "unexpected rejection: {rejected_message}"
    );
    assert!(!rejected_message.contains(canary));
    assert_eq!(backend.property("environmentSecrets"), rows_before);
    assert_eq!(backend.property("secretsList"), list_before);
    assert_eq!(backend.property("environments"), environments_before);
    assert!(!error_message(&backend).contains(canary));
    assert!(!backend.string_property("statusMessage").contains(canary));

    // An unreadable environment store fails the save without clearing or rewriting the cache.
    let store_path = fixture.secrets_path.with_file_name("secrets.d/dev.json");
    write_file(&store_path, "{ this is not JSON");
    let rows_before = backend.property("environmentSecrets");
    let rejected = backend.invoke("saveEnvironmentSecret", json!(["dev", "LOCAL_KEY", canary]));
    assert!(
        !rejected.as_str().unwrap_or_default().is_empty(),
        "a corrupt store accepted a write"
    );
    assert!(!rejected.as_str().unwrap_or_default().contains(canary));
    assert_eq!(backend.property("environmentSecrets"), rows_before);
    assert_eq!(
        fs::read_to_string(&store_path).expect("read corrupt store"),
        "{ this is not JSON",
        "the failed save rewrote the store"
    );
    assert_eq!(
        environment_secret_names(&backend, "dev"),
        vec!["SECOND_KEY".to_string()]
    );
}

fn test_runtime_paths_and_selection_edges() {
    let fixture = Fixture::new("small-runtime-edges");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(3);

    let home = env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"));
    let home_url = backend.invoke("pathToUrl", json!([""]));
    let home_path = backend.invoke("localPath", json!([home_url]));
    assert_eq!(Path::new(home_path.as_str().unwrap_or_default()), home);

    let missing = fixture.temp.path().join("missing/deep/file.log");
    let missing_url = backend.invoke("pathToUrl", json!([missing.to_string_lossy()]));
    let resolved = backend.invoke("localPath", json!([missing_url]));
    assert_eq!(
        Path::new(resolved.as_str().unwrap_or_default()),
        fixture.temp.path(),
        "nearest existing parent was not used"
    );
    let existing = fixture.temp.path().join("runtime-file.txt");
    write_file(&existing, "file\n");
    let file_url = backend.invoke("pathToUrl", json!([existing.to_string_lossy()]));
    assert!(file_url.as_str().unwrap_or_default().starts_with("file:"));
    let file_path = backend.invoke("localPath", json!([file_url]));
    assert_eq!(
        Path::new(file_path.as_str().unwrap_or_default()),
        existing.canonicalize().expect("canonical fixture file")
    );
    assert_eq!(
        backend.invoke("localPath", json!(["https://example.test/file"])),
        json!("")
    );

    assert_eq!(
        backend.invoke(
            "adminFixCommand",
            json!(["Fix (admin): sudo sysctl -w demo=1"])
        ),
        json!("sudo sysctl -w demo=1")
    );
    // Unknown messages yield no command; the invokable does not echo text.
    assert_eq!(
        backend.invoke("adminFixCommand", json!(["unrelated failure"])),
        json!("")
    );

    let store = backend.invoke("environmentSecretsStorePath", json!(["dev"]));
    assert_eq!(
        store,
        backend.invoke("environmentSecretsStorePath", json!(["dev"]))
    );
    assert_eq!(
        Path::new(store.as_str().unwrap_or_default()),
        fixture
            .secrets_path
            .parent()
            .expect("secrets dir")
            .join("secrets.d/dev.json")
    );
    assert_eq!(
        backend.invoke("environmentSecretsStorePath", json!(["../escape"])),
        json!("")
    );

    backend.invoke("setSelectedIndex", json!([-1]));
    let status = backend.string_property("statusMessage");
    let before = incus_call_count(&fixture);
    backend.invoke("primaryAction", json!([]));
    assert_eq!(backend.string_property("statusMessage"), status);
    assert_eq!(backend.property("selectedIndex"), json!(-1));
    assert_no_new_incus_calls(&fixture, before);

    let environments = backend.environments_json();
    let template_index = environments
        .as_array()
        .and_then(|rows| {
            rows.iter()
                .position(|row| row.get("name").and_then(Value::as_str) == Some("tpl"))
        })
        .expect("template index") as i32;
    backend.invoke("setSelectedIndex", json!([template_index]));
    let status = backend.string_property("statusMessage");
    let before = incus_call_count(&fixture);
    backend.invoke("primaryAction", json!([]));
    assert_eq!(backend.string_property("statusMessage"), status);
    assert_no_new_incus_calls(&fixture, before);

    let selected = backend.selected_env_json();
    let spy = unsafe { aibox_test_backend_selected_index_spy_new(backend.0) };
    backend.invoke("setSelectedIndex", json!([template_index]));
    assert_eq!(
        unsafe { aibox_test_backend_selected_index_spy_count(spy) },
        0
    );
    assert_eq!(backend.property("selectedIndex"), json!(template_index));
    assert_eq!(backend.selected_env_json(), selected);
    backend.invoke("setSelectedIndex", json!([template_index + 1]));
    assert_eq!(
        unsafe { aibox_test_backend_selected_index_spy_count(spy) },
        1
    );
    unsafe { aibox_test_backend_selected_index_spy_free(spy) };

    backend.invoke("replayRecordedSession", json!(["", ""]));
    assert!(!error_message(&backend).is_empty());
    backend.invoke("clearError", json!([]));
    backend.invoke("clearError", json!([]));
    assert!(error_message(&backend).is_empty());

    let corrupt_location = fixture.temp.path().join("corrupt-location.json");
    write_file(&corrupt_location, "{ not JSON");
    let _location = ScopedEnv::set(
        "AIBOX_LOCATION_FILE",
        corrupt_location.to_string_lossy().as_ref(),
    );
    let _home = ScopedEnv::set("HOME", fixture.temp.path().to_string_lossy().as_ref());
    let _index = ScopedEnv::set("AIBOX_SELECT_INDEX", "not-a-number");
    let reloaded = BackendHandle::new();
    reloaded.configure(Path::new(""), false);
    assert_eq!(reloaded.property("firstRun"), json!(true));
    assert_eq!(reloaded.string_property("defaultDisk"), "35GiB");
    assert_eq!(reloaded.property("selectedIndex"), json!(0));
    assert!(error_message(&reloaded).is_empty());
}

fn test_watch_window_activity_and_reconfigure_edges() {
    with_demo(|| {
        let demo_fixture = Fixture::new("small-watch-demo-activity");
        let demo = BackendHandle::new();
        demo.configure(&demo_fixture.project, true);
        let calls_before = incus_call_count(&demo_fixture);
        let count = demo.env_count();

        for active in [false, true, false, true, false] {
            demo.invoke("setWindowActive", json!([active]));
            assert!(error_message(&demo).is_empty());
            assert_eq!(demo.env_count(), count);
        }
        assert_eq!(incus_call_count(&demo_fixture), calls_before);
    });

    let fixture = Fixture::new("small-watch-window-activity");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);
    let count = backend.env_count();

    // An activation can queue a background refresh. Its `busy` state is timing
    // dependent, so only no-panic behaviour and a readable property are pinned.
    for _ in 0..3 {
        backend.invoke("setWindowActive", json!([false]));
        backend.invoke("setWindowActive", json!([true]));
    }
    for _ in 0..5 {
        unsafe { harness::aibox_test_process_events(20) };
    }
    assert!(backend.env_count() >= count);
}

fn test_environment_groups_are_display_only_config_state() {
    let fixture = Fixture::new("small-environment-groups");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(3);
    let calls_before = incus_call_count(&fixture);

    assert_eq!(backend.property("environmentGroups"), json!([]));
    assert_error_contains(
        &backend.invoke("createEnvironmentGroup", json!(["   "])),
        "required",
    );
    assert_error_contains(
        &backend.invoke("createEnvironmentGroup", json!(["ungrouped"])),
        "reserved",
    );
    assert_eq!(
        backend.invoke("createEnvironmentGroup", json!(["  Tugas Akhir  "])),
        json!("")
    );
    assert_error_contains(
        &backend.invoke("createEnvironmentGroup", json!(["tugas akhir"])),
        "already exists",
    );
    assert_eq!(
        backend.invoke("createEnvironmentGroup", json!(["Templates"])),
        json!("")
    );

    let groups = backend.property("environmentGroups");
    assert_eq!(groups[0]["name"], json!("Tugas Akhir"));
    assert_eq!(groups[1]["name"], json!("Templates"));
    // Empty membership is omitted to keep config files compact.
    assert!(groups[0].get("environments").is_none());

    assert_error_contains(
        &backend.invoke("assignEnvironmentToGroup", json!(["dev", "Missing"])),
        "does not exist",
    );
    assert_eq!(
        backend.invoke("assignEnvironmentToGroup", json!(["dev", "Tugas Akhir"])),
        json!("")
    );
    let groups = backend.property("environmentGroups");
    assert_eq!(groups[0]["environments"], json!(["dev"]));

    assert_eq!(
        backend.invoke("assignEnvironmentToGroup", json!(["dev", "Templates"])),
        json!("")
    );
    let groups = backend.property("environmentGroups");
    assert!(groups[0].get("environments").is_none());
    assert_eq!(groups[1]["environments"], json!(["dev"]));

    assert_eq!(
        backend.invoke("assignEnvironmentToGroup", json!(["dev", ""])),
        json!("")
    );
    let groups = backend.property("environmentGroups");
    assert!(groups
        .as_array()
        .expect("groups array")
        .iter()
        .all(|group| group.get("environments").is_none()));

    assert_eq!(
        backend.invoke("deleteEnvironmentGroup", json!(["Templates"])),
        json!("")
    );
    assert_error_contains(
        &backend.invoke("deleteEnvironmentGroup", json!(["Templates"])),
        "does not exist",
    );

    let saved = config_json(&fixture);
    assert_eq!(saved["environmentGroups"][0]["name"], json!("Tugas Akhir"));
    // Grouping is display state only: the environment list is unchanged and
    // no Incus command was started by any of these calls.
    assert_eq!(backend.env_count(), 3);
    assert_no_new_incus_calls(&fixture, calls_before);

    // A fresh Backend reads the groups back from config.json.
    drop(backend);
    let reopened = BackendHandle::new();
    reopened.configure(&fixture.project, true);
    reopened.wait_for_environments(3);
    let groups = reopened.property("environmentGroups");
    assert_eq!(groups[0]["name"], json!("Tugas Akhir"));
    assert!(groups[0].get("environments").is_none());
}

fn main() -> std::process::ExitCode {
    if support::nextest_list_only("backend_small_domains") {
        return std::process::ExitCode::SUCCESS;
    }

    let _ = aibox_app::ensure_cxx_qt_linked();
    unsafe { aibox_test_init_gui_app() };

    let tests: &[(&str, fn())] = &[
        (
            "network_rejects_empty_missing_and_busy_inputs",
            test_network_rejects_empty_missing_and_busy_inputs,
        ),
        (
            "network_port_forward_validation_matrix",
            test_network_port_forward_validation_matrix,
        ),
        (
            "network_allowlist_destination_and_recording_edges",
            test_network_allowlist_destination_and_recording_edges,
        ),
        (
            "network_allowlist_hostname_preflight_reports_unresolvable_host",
            backend_small_network::test_network_allowlist_hostname_preflight_reports_unresolvable_host,
        ),
        (
            "network_mode_rejects_unsupported_mode_and_empty_allowlist",
            backend_small_network::test_network_mode_rejects_unsupported_mode_and_empty_allowlist,
        ),
        (
            "network_offline_mode_drops_egress_logging_but_keeps_allowlist",
            backend_small_network::test_network_offline_mode_drops_egress_logging_but_keeps_allowlist,
        ),
        (
            "egress_log_refresh_switches_environment_and_resets_rows",
            backend_small_network::test_egress_log_refresh_switches_environment_and_resets_rows,
        ),
        (
            "egress_destination_updates_skipped_when_busy_or_blank",
            backend_small_network::test_egress_destination_updates_skipped_when_busy_or_blank,
        ),
        (
            "network_mutations_reject_missing_environment",
            backend_small_network::test_network_mutations_reject_missing_environment,
        ),
        (
            "port_forward_with_bind_rejects_missing_duplicate_and_lan_confirmation",
            backend_small_network::test_port_forward_with_bind_rejects_missing_env_and_lan_confirmation,
        ),
        (
            "config_rejects_out_of_range_and_corrupt_state",
            test_config_rejects_out_of_range_and_corrupt_state,
        ),
        (
            "environment_groups_are_display_only_config_state",
            test_environment_groups_are_display_only_config_state,
        ),
        (
            "config_os_catalog_and_presets_validate",
            test_config_os_catalog_and_presets_validate,
        ),
        (
            "config_first_run_and_paths",
            test_config_first_run_and_paths,
        ),
        (
            "sessions_replay_delete_and_log_guards",
            test_sessions_replay_delete_and_log_guards,
        ),
        (
            "sessions_record_override_and_history_edges",
            test_sessions_record_override_and_history_edges,
        ),
        (
            "secrets_validation_and_assignment_edges",
            test_secrets_validation_and_assignment_edges,
        ),
        (
            "secret_mutations_keep_backend_cache_consistent",
            test_secret_mutations_keep_backend_cache_consistent,
        ),
        (
            "runtime_paths_and_selection_edges",
            test_runtime_paths_and_selection_edges,
        ),
        (
            "watch_window_activity_and_reconfigure_edges",
            test_watch_window_activity_and_reconfigure_edges,
        ),
    ];

    let code = support::run_scenarios(tests);
    unsafe { aibox_test_shutdown_gui_app() };
    std::process::ExitCode::from(code)
}
