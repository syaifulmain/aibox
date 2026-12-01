//! Network guard scenarios that share the `backend_small_domains` harness.
//!
//! These cases exercise DNS preflight, mode validation, offline cleanup, egress
//! refresh generations, and port-forward confirmation. Every query is served
//! by the fixture's fake `incus` and stub `journalctl`; the DNS-preflight case
//! alone asks the host resolver for the reserved `.invalid` name.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::harness::{aibox_test_process_events, write_executable};
use super::*;

const NEW_DESTINATION: &str = "104.16.25.34";
const STALE_DESTINATION: &str = "140.82.121.4";

fn egress_row_destinations(backend: &BackendHandle) -> Vec<String> {
    backend
        .property("egressLogs")
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row.get("dstIp").and_then(Value::as_str).map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// Replaces the fixture's journalctl stub with a two-variant source: a slow
/// reply carrying an old destination and a fast reply carrying a new one.
/// The slow variant only runs while `AIBOX_JOURNAL_SLOW=1` is set before the
/// worker spawns, so the test controls which result is deliberately stale.
fn fixture_write_egress_journal(fixture: &Fixture) -> PathBuf {
    let log = fixture.temp.path().join("journalctl.log");
    let slow_done = fixture.temp.path().join("journal-slow-done");
    let old_line = format!(
        "2026-11-13T13:10:01+0700 host kernel: eth0-egress-0 IN=veth-lab OUT=incusbr0 SRC=10.143.44.18 DST={STALE_DESTINATION} LEN=60 PROTO=TCP SPT=50001 DPT=443"
    );
    let new_line = format!(
        "2026-11-13T13:10:02+0700 host kernel: eth0-egress-0 IN=veth-lab OUT=incusbr0 SRC=10.143.44.18 DST={NEW_DESTINATION} LEN=60 PROTO=TCP SPT=50002 DPT=443"
    );
    let script = format!(
        r#"#!/bin/sh
printf '%s\n' "$*" >> "{log}"
if [ "${{AIBOX_JOURNAL_SLOW:-}}" = "1" ]; then
    sleep 2
    printf '%s\n' '{old_line}'
    printf 'done\n' > "{slow_done}"
else
    printf '%s\n' '{new_line}'
fi
"#,
        log = log.display(),
        old_line = old_line,
        new_line = new_line,
        slow_done = slow_done.display()
    );
    write_executable(&fixture.bin.join("journalctl"), &script);
    slow_done
}

/// Keeps the Qt event loop running after a worker marker appears so queued
/// callbacks have a bounded, observable chance to land before an assertion.
fn pump_events_for(duration: Duration) {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        unsafe { aibox_test_process_events(20) };
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub fn test_network_allowlist_hostname_preflight_reports_unresolvable_host() {
    let fixture = Fixture::new("small-network-dns-preflight");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);
    backend.clear_error();

    let before = incus_call_count(&fixture);
    backend.invoke(
        "setNetworkMode",
        json!(["lab", "allowlist", "nonexistent.invalid"]),
    );
    // The queued preflight callback cannot run until the Qt event loop is
    // pumped, so the busy transition is observable even for a fast resolver.
    assert!(backend.busy(), "allowlist DNS preflight did not set busy");
    backend.wait_for("DNS preflight to finish", || !backend.busy());
    assert_eq!(
        error_message(&backend),
        "No public IPv4 addresses resolved for 'nonexistent.invalid'."
    );
    assert_no_new_incus_calls(&fixture, before);
    assert!(!backend.busy());
}

pub fn test_network_mode_rejects_unsupported_mode_and_empty_allowlist() {
    let fixture = Fixture::new("small-network-mode-guards");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);
    backend.clear_error();

    let before = incus_call_count(&fixture);
    backend.invoke("setNetworkMode", json!(["lab", "bridge", ""]));
    assert_eq!(error_message(&backend), "Unsupported network mode: bridge");
    assert!(!backend.busy());

    backend.clear_error();
    backend.invoke(
        "setNetworkMode",
        json!(["lab", "allowlist", "# no destinations\n# still none"]),
    );
    assert_eq!(
        error_message(&backend),
        "Enter at least one domain, IP, or CIDR for allowlist mode."
    );
    assert_no_new_incus_calls(&fixture, before);
    assert!(!backend.busy());
}

pub fn test_network_offline_mode_drops_egress_logging_but_keeps_allowlist() {
    let fixture = Fixture::new("small-network-offline-logging");
    fixture_set_config_value(&fixture, "lab", "user.aibox.netmode", "allowlist");
    fixture_set_config_value(&fixture, "lab", "user.aibox.netallow", "203.0.113.10");
    fixture_set_config_value(&fixture, "lab", "user.aibox.egresslog", "true");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);
    backend.clear_error();

    backend.invoke("setNetworkMode", json!(["lab", "offline", "203.0.113.10"]));
    backend.wait_for_idle(&fixture);
    let log = fixture.stub_log();
    assert!(
        log.contains("config set lab user.aibox.netmode=offline"),
        "log: {log}"
    );
    assert!(
        log.contains("config unset lab user.aibox.egresslog"),
        "log: {log}"
    );
    assert!(
        log.contains("config device add lab eth0 none"),
        "log: {log}"
    );
    assert!(
        log.contains("network acl delete aibox-log-lab"),
        "log: {log}"
    );
    assert!(
        !log.contains("config unset lab user.aibox.netallow"),
        "offline mode dropped the allowlist: {log}"
    );
    assert!(!backend.busy());
}

pub fn test_egress_log_refresh_switches_environment_and_resets_rows() {
    let fixture = Fixture::new("small-egress-refresh-generation");
    fixture_set_config_value(&fixture, "lab", "volatile.eth0.host_name", "veth-lab");
    let slow_done = fixture_write_egress_journal(&fixture);
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    backend.invoke("refreshEgressLog", json!(["lab"]));
    assert_eq!(backend.string_property("egressLogsEnvName"), "lab");
    backend.wait_for("initial egress rows", || {
        egress_row_destinations(&backend).contains(&NEW_DESTINATION.to_string())
    });

    // Switching environments resets rows synchronously, before any worker
    // from the previous environment can queue a late reply.
    backend.invoke("refreshEgressLog", json!(["dev"]));
    assert_eq!(backend.string_property("egressLogsEnvName"), "dev");
    assert!(
        egress_row_destinations(&backend).is_empty(),
        "rows survived the environment switch"
    );
    backend.wait_for("dev journalctl call", || {
        fixture.stub_calls("journalctl").lines().count() >= 2
    });
    pump_events_for(Duration::from_millis(100));
    assert_eq!(backend.string_property("egressLogsEnvName"), "dev");
    assert!(
        egress_row_destinations(&backend).is_empty(),
        "a lab result leaked into dev"
    );

    // Both refreshes now target `lab`, so only the generation guard can drop
    // the older reply carrying STALE_DESTINATION.
    let slow = ScopedEnv::set("AIBOX_JOURNAL_SLOW", "1");
    backend.invoke("refreshEgressLog", json!(["lab"]));
    backend.wait_for("slow journalctl call", || {
        fixture.stub_calls("journalctl").lines().count() >= 3
    });
    drop(slow);
    backend.invoke("refreshEgressLog", json!(["lab"]));
    backend.wait_for("fresh journalctl call", || {
        fixture.stub_calls("journalctl").lines().count() >= 4
    });
    backend.wait_for("fresh egress rows", || {
        egress_row_destinations(&backend).contains(&NEW_DESTINATION.to_string())
    });
    backend.wait_for("slow journalctl result", || slow_done.exists());
    let guard_deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < guard_deadline {
        pump_events_for(Duration::from_millis(50));
        let rows = egress_row_destinations(&backend);
        assert!(
            rows.contains(&NEW_DESTINATION.to_string()),
            "fresh rows lost after a stale reply: {rows:?}"
        );
        assert!(
            !rows.contains(&STALE_DESTINATION.to_string()),
            "older refresh generation overwrote newer rows: {rows:?}"
        );
    }
    assert_eq!(backend.string_property("egressLogsEnvName"), "lab");
}

pub fn test_network_mutations_reject_missing_environment() {
    let fixture = Fixture::new("small-network-missing-env");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);
    backend.clear_error();

    let before = incus_call_count(&fixture);
    for (method, args) in [
        ("setNetworkMode", json!(["ghost", "online", ""])),
        (
            "setNetworkMode",
            json!(["ghost", "allowlist", "203.0.113.10"]),
        ),
        (
            "addEgressDestinationToAllowlist",
            json!(["ghost", "203.0.113.10"]),
        ),
    ] {
        backend.invoke(method, args);
        assert_eq!(
            error_message(&backend),
            "Environment 'ghost' was not found.",
            "{method} accepted a missing environment"
        );
        assert!(!backend.busy());
    }
    assert_no_new_incus_calls(&fixture, before);
}

pub fn test_egress_destination_updates_skipped_when_busy_or_blank() {
    let fixture = Fixture::new("small-egress-destination-guards");
    fixture_set_config_value(&fixture, "lab", "user.aibox.netmode", "allowlist");
    fixture_set_config_value(&fixture, "lab", "user.aibox.netallow", "# unresolved");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);
    backend.clear_error();

    let before = incus_call_count(&fixture);
    backend.invoke("addEgressDestinationToAllowlist", json!(["lab", "   "]));
    assert_no_new_incus_calls(&fixture, before);
    assert!(error_message(&backend).is_empty());

    let list_path = fixture_list_path(&fixture);
    let list_before = fs::read_to_string(&list_path).expect("read fixture list");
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
            let busy_error = error_message(&backend);
            backend.invoke(
                "addEgressDestinationToAllowlist",
                json!(["lab", "198.51.100.7"]),
            );
            assert!(backend.busy(), "the slow task ended before the checks ran");
            assert_eq!(error_message(&backend), busy_error);
            assert_eq!(
                incus_call_count(&fixture),
                calls,
                "busy destination update started a task:\n{}",
                fixture.stub_log()
            );
            assert_eq!(
                fs::read_to_string(&list_path).expect("read fixture list"),
                list_before,
                "user.aibox.netallow changed while busy"
            );
        },
    );

    backend.clear_error();
    let before = incus_call_count(&fixture);
    backend.invoke("setEgressRecording", json!(["lab", true]));
    assert_eq!(
        error_message(&backend),
        "Allowlist entries could not be resolved. Update the allowlist first."
    );
    assert_no_new_incus_calls(&fixture, before);
    assert!(!backend.busy());
}

pub fn test_port_forward_with_bind_rejects_missing_env_and_lan_confirmation() {
    let duplicate_port = free_port("127.0.0.1", &[]);
    let fixture = Fixture::new("small-port-bind-guards");
    fixture_add_proxy_forward(&fixture, "lab", duplicate_port);
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);
    backend.clear_error();

    let before = incus_call_count(&fixture);
    assert_error_contains(
        &backend.invoke(
            "addPortForwardWithBind",
            json!(["ghost", 41111, 80, false, false]),
        ),
        "Environment 'ghost' was not found.",
    );
    assert_error_contains(
        &backend.invoke(
            "addPortForwardWithBind",
            json!(["lab", duplicate_port, 80, false, false]),
        ),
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
    assert!(
        !fixture.stub_log().contains("config device add"),
        "a rejected forward reached Incus:\n{}",
        fixture.stub_log()
    );
    assert!(!backend.busy());
}
