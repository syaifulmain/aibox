//! Service list parsers, unit validation, action/log script quoting, and system
//! state capture/diff/format behaviour.
//!
//! Real `systemctl`/OpenRC output is used as inline fixtures; no service manager
//! is ever invoked.

use aibox_core::services::system_diff::{
    capture_system_state_script, diff_system_state, format_system_change_summary,
    parse_system_state, SystemChangeSummary, SystemStateSnapshot,
};
use aibox_core::services::{
    is_valid_unit_name, list_services_script, parse_openrc_units, parse_service_list,
    parse_systemd_units, service_action_script, service_logs_script,
};

// ---------------------------------------------------------------------------
// Parsers
// ---------------------------------------------------------------------------

#[test]
fn systemd_parser_skips_markers_blank_and_short_lines() {
    let raw = "\
__MGR:systemd

nginx.service loaded active running A high performance web server
broken.service loaded active
   \t
tabs.service\tloaded\tactive\trunning\tTabbed\tunit
failed.service loaded failed failed Failed unit
";
    let entries = parse_systemd_units(raw);
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].unit, "nginx.service");
    assert_eq!(entries[0].load, "loaded");
    assert_eq!(entries[0].active, "active");
    assert_eq!(entries[0].sub, "running");
    assert_eq!(entries[0].description, "A high performance web server");
    assert_eq!(entries[0].manager, "systemd");
    assert_eq!(entries[1].unit, "tabs.service");
    assert_eq!(entries[1].description, "Tabbed unit");
    // Unknown states stay verbatim; the parser does not invent a status.
    assert_eq!(entries[2].active, "failed");
    assert_eq!(entries[2].sub, "failed");
    assert_eq!(entries[2].description, "Failed unit");
    assert_eq!(entries[2].manager, "systemd");
}

#[test]
fn systemd_parser_accepts_empty_output_and_marker_only_input() {
    assert!(parse_systemd_units("").is_empty());
    assert!(parse_systemd_units("\n \n__MGR:systemd\n").is_empty());
}

#[test]
fn openrc_parser_handles_runlevels_states_and_malformed_lines() {
    let raw = "\
__MGR:openrc
 Runlevel: default
 sshd                                                             [  started  ]
 cron                                                             [  stopped  ]
 net.eth0                                                         [  crashed  ]
 malformed [ started
 ] backslash [
[lonely]
Runlevel: boot
 local                                                            [  started  ]
";
    let entries = parse_openrc_units(raw);
    assert_eq!(entries.len(), 4);
    assert_eq!(entries[0].unit, "sshd");
    assert_eq!(entries[0].active, "active");
    assert_eq!(entries[0].sub, "started");
    assert_eq!(entries[0].description, "runlevel default");
    assert_eq!(entries[0].manager, "openrc");
    assert_eq!(entries[1].unit, "cron");
    assert_eq!(entries[1].active, "inactive");
    assert_eq!(entries[1].description, "runlevel default");
    // Unknown run states are inactive but keep the raw state name.
    assert_eq!(entries[2].unit, "net.eth0");
    assert_eq!(entries[2].active, "inactive");
    assert_eq!(entries[2].sub, "crashed");
    assert_eq!(entries[2].description, "runlevel default");
    assert_eq!(entries[3].unit, "local");
    assert_eq!(entries[3].active, "active");
    assert_eq!(entries[3].description, "runlevel boot");
}

#[test]
fn openrc_parser_without_runlevel_leaves_description_empty() {
    let entries = parse_openrc_units(" sshd [ started ]\n");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].unit, "sshd");
    assert_eq!(entries[0].description, "");
    assert_eq!(entries[0].load, "loaded");
}

#[test]
fn service_list_dispatch_only_trusts_an_exact_openrc_marker() {
    let openrc = parse_service_list("__MGR:openrc\nRunlevel: default\n sshd [ started ]\n");
    assert_eq!(openrc[0].manager, "openrc");

    // Without the marker, rc-status-like lines fall through to systemd parsing.
    let systemd = parse_service_list("sshd [ started ]\n");
    assert_eq!(systemd.len(), 1);
    assert_eq!(systemd[0].manager, "systemd");
    assert_eq!(systemd[0].unit, "sshd");
    assert_eq!(systemd[0].load, "[");

    // A marker embedded in a description is not a manager marker.
    let embedded = parse_service_list("nginx.service loaded active running __MGR:openrc flavor\n");
    assert_eq!(embedded.len(), 1);
    assert_eq!(embedded[0].manager, "systemd");
    assert_eq!(embedded[0].description, "__MGR:openrc flavor");
}

#[test]
fn list_services_script_quotes_the_environment_and_offers_both_managers() {
    let script = list_services_script("lit'; reboot");
    assert!(script.starts_with("incus exec 'lit'\\''; reboot' -- sh -c '"));
    assert!(script.contains("__MGR:systemd"));
    assert!(script.contains("__MGR:openrc"));
    assert!(script.contains("systemctl list-units --type=service"));
    assert!(script.contains("rc-status -a"));
    assert!(script.contains("Neither systemctl nor rc-status found"));
}

// ---------------------------------------------------------------------------
// Unit validation and scripts
// ---------------------------------------------------------------------------

#[test]
fn unit_names_accept_safe_tokens_and_reject_shell_metacharacters() {
    let max_len = "a".repeat(128);
    let too_long = "a".repeat(129);
    for valid in [
        "nginx.service",
        "postgresql@16-main.service",
        "sshd",
        "a.b-c_d@e:f",
        " nginx ",
        "1",
        max_len.as_str(),
    ] {
        assert!(is_valid_unit_name(valid), "expected valid: {valid:?}");
    }
    for invalid in [
        "",
        "   ",
        "-all",
        "--boot",
        "nginx; rm -rf /",
        "nginx;reboot",
        "$(id)",
        "`id`",
        "nginx service",
        "foo/bar",
        "/etc/passwd",
        "nginx\nservice",
        "nginx|cat",
        "nginx&",
        "nginx>out",
        "nginx'quote",
        "nginx\"quote",
        "nginx*",
        too_long.as_str(),
    ] {
        assert!(
            !is_valid_unit_name(invalid),
            "expected invalid: {invalid:?}"
        );
    }
}

#[test]
fn action_scripts_quote_environment_and_unit_and_reject_unsafe_input() {
    let restart = service_action_script("srv 1'; touch /tmp/pwn", "RESTART", "nginx.service")
        .expect("restart script");
    assert!(restart.starts_with("incus exec 'srv 1'\\''; touch /tmp/pwn' -- sh -c '"));
    // The nested `sh -c` body is single-quoted, so its own quotes are escaped.
    assert!(restart.contains("systemctl restart -- '\\''nginx.service'\\''"));
    assert!(restart.contains("rc-service '\\''nginx.service'\\'' restart"));
    assert!(restart.contains("Neither systemctl nor rc-service found"));

    let enable = service_action_script("srv", "enable", "nginx.service").expect("enable script");
    assert!(enable.contains("systemctl enable -- '\\''nginx.service'\\''"));
    assert!(enable.contains("rc-update add '\\''nginx.service'\\'' default"));

    let disable = service_action_script("srv", "disable", "nginx.service").expect("disable script");
    assert!(disable.contains("systemctl disable -- '\\''nginx.service'\\''"));
    assert!(disable.contains("rc-update del '\\''nginx.service'\\'' default"));

    let unsupported =
        service_action_script("srv", "reload", "nginx.service").expect_err("reload is not allowed");
    assert_eq!(unsupported, "Unsupported service action: 'reload'.");

    for unsafe_unit in ["nginx; reboot", "--boot", "nginx service", "$(id)"] {
        let err = service_action_script("srv", "start", unsafe_unit)
            .expect_err("unsafe unit must be rejected");
        assert!(err.starts_with("Invalid unit name: '"), "{err}");
    }
    assert!(service_action_script("srv", "start", "").is_err());
}

#[test]
fn log_scripts_clamp_line_counts_and_quote_paths() {
    let zero = service_logs_script("srv 2", "nginx.service", 0).expect("logs");
    assert!(zero.contains("journalctl -u '\\''nginx.service'\\'' -n 1 --no-pager"));
    assert!(zero.contains("tail -n 1 '\\''/var/log/nginx.service.log'\\''"));

    let capped = service_logs_script("srv 2", "nginx.service", 5_000).expect("logs");
    assert!(capped.contains("-n 2000"));
    assert!(capped.contains("tail -n 2000"));
    assert!(!capped.contains("-n 5000"));
    assert!(capped.starts_with("incus exec 'srv 2' -- sh -c '"));

    let unsafe_unit = service_logs_script("srv", "bad unit", 50).expect_err("invalid unit");
    assert!(unsafe_unit.contains("Invalid unit name: 'bad unit'"));

    let metacharacters = service_logs_script("srv", "nginx;reboot", 50).expect_err("invalid unit");
    assert!(metacharacters.contains("Invalid unit name"));
}

// ---------------------------------------------------------------------------
// System state capture, parsing, diff, and formatting
// ---------------------------------------------------------------------------

#[test]
fn capture_script_marks_every_section_and_quotes_the_environment() {
    let script = capture_system_state_script("env 'name");
    assert!(script.starts_with("incus exec 'env '\\''name' -- sh -c '"));
    for marker in ["__PKGS__", "__SVCS__", "__PORTS__"] {
        assert_eq!(script.matches(marker).count(), 1, "{marker}");
    }
    assert!(script.contains("pacman -Q"));
    assert!(script.contains("dpkg-query -W"));
    assert!(script.contains("apk info -v"));
    assert!(script.contains("systemctl list-unit-files --state=enabled"));
    assert!(script.contains("rc-update show"));
    assert!(script.contains("ss -tulpnH"));
}

#[test]
fn state_parser_routes_lines_by_section_and_deduplicates() {
    let raw = "\
stray line before any marker
__PKGS__
bash 5.2

bash 5.2
curl 8.0
__SVCS__
sshd.service
__PORTS__
tcp 0.0.0.0:22
udp 0.0.0.0:68
__PKGS__
later 1.0
";
    let snapshot = parse_system_state(raw);
    assert!(snapshot.packages.contains("bash 5.2"));
    assert!(snapshot.packages.contains("curl 8.0"));
    assert!(snapshot.packages.contains("later 1.0"));
    assert_eq!(snapshot.packages.len(), 3);
    assert!(!snapshot.packages.contains("stray line before any marker"));
    assert_eq!(
        snapshot.services.iter().cloned().collect::<Vec<_>>(),
        vec!["sshd.service"]
    );
    assert_eq!(snapshot.listening_ports.len(), 2);
    assert!(snapshot.listening_ports.contains("tcp 0.0.0.0:22"));
    assert!(snapshot.listening_ports.contains("udp 0.0.0.0:68"));
}

#[test]
fn state_parser_ignores_unknown_and_empty_sections() {
    assert_eq!(parse_system_state("").packages.len(), 0);
    let marker_only = parse_system_state("__PKGS__\n\n__SVCS__\n   \n__PORTS__\n");
    assert!(marker_only.packages.is_empty());
    assert!(marker_only.services.is_empty());
    assert!(marker_only.listening_ports.is_empty());

    let unknown = parse_system_state("__OTHER__\nvalue\n");
    assert!(unknown.packages.is_empty());
    assert!(unknown.services.is_empty());
    assert!(unknown.listening_ports.is_empty());
}

#[test]
fn diff_detects_additions_and_removals_in_every_group() {
    let before = SystemStateSnapshot {
        packages: ["bash 5.2", "curl 8.0"]
            .into_iter()
            .map(str::to_string)
            .collect(),
        services: ["sshd.service", "cron"]
            .into_iter()
            .map(str::to_string)
            .collect(),
        listening_ports: ["tcp 127.0.0.1:22"]
            .into_iter()
            .map(str::to_string)
            .collect(),
    };
    let after = SystemStateSnapshot {
        packages: ["bash 5.2", "nginx 1.26"]
            .into_iter()
            .map(str::to_string)
            .collect(),
        services: ["sshd.service", "nginx.service"]
            .into_iter()
            .map(str::to_string)
            .collect(),
        listening_ports: ["tcp 127.0.0.1:22", "udp 0.0.0.0:68"]
            .into_iter()
            .map(str::to_string)
            .collect(),
    };

    let summary = diff_system_state(&before, &after, "auto-20261129-120000");
    assert!(!summary.is_empty());
    assert_eq!(summary.added_packages, vec!["nginx 1.26"]);
    assert_eq!(summary.removed_packages, vec!["curl 8.0"]);
    assert_eq!(summary.added_services, vec!["nginx.service"]);
    assert_eq!(summary.removed_services, vec!["cron"]);
    assert_eq!(summary.added_ports, vec!["udp 0.0.0.0:68"]);
    assert!(summary.removed_ports.is_empty());
    assert_eq!(summary.rollback_snapshot, "auto-20261129-120000");

    let reversed = diff_system_state(&after, &before, "");
    assert_eq!(reversed.removed_packages, vec!["nginx 1.26"]);
    assert_eq!(reversed.added_packages, vec!["curl 8.0"]);
    assert_eq!(reversed.removed_services, vec!["nginx.service"]);
    assert_eq!(reversed.removed_ports, vec!["udp 0.0.0.0:68"]);
    assert!(!reversed.is_empty());
}

#[test]
fn diff_of_identical_snapshots_is_empty() {
    let snapshot = parse_system_state("__PKGS__\nbash 5.2\n__SVCS__\nsshd.service\n");
    let summary = diff_system_state(&snapshot, &snapshot, "");
    assert!(summary.is_empty());
    assert!(summary.added_packages.is_empty());
    assert!(summary.removed_services.is_empty());
    assert_eq!(
        format_system_change_summary("dev", &summary),
        "=== System Changes (dev) ===\nNo package, service, or listening port changes detected.\n"
    );
}

#[test]
fn change_summary_lists_every_group_and_the_rollback_command() {
    let summary = SystemChangeSummary {
        added_packages: vec!["nginx 1.26".to_string()],
        removed_packages: vec!["curl 8.0".to_string()],
        added_services: vec!["nginx.service".to_string()],
        removed_services: vec!["cron".to_string()],
        added_ports: vec!["tcp 0.0.0.0:80".to_string()],
        removed_ports: vec!["tcp 0.0.0.0:8080".to_string()],
        rollback_snapshot: "auto-1".to_string(),
    };

    let text = format_system_change_summary("dev", &summary);
    assert!(text.starts_with("=== System Changes (dev) ===\n"));
    assert!(text.contains("+ Packages: nginx 1.26\n"));
    assert!(text.contains("- Packages: curl 8.0\n"));
    assert!(text.contains("+ Services: nginx.service\n"));
    assert!(text.contains("- Services: cron\n"));
    assert!(text.contains("+ Ports: tcp 0.0.0.0:80\n"));
    assert!(text.contains("- Ports: tcp 0.0.0.0:8080\n"));
    assert!(text.ends_with("Rollback: aibox restore dev auto-1\n"));
    // Groups appear in package, service, port order.
    let packages = text.find("+ Packages").expect("packages");
    let services = text.find("+ Services").expect("services");
    let ports = text.find("+ Ports").expect("ports");
    assert!(packages < services && services < ports);
}

#[test]
fn change_summary_omits_empty_groups_and_keeps_rollback_for_no_changes() {
    let only_ports = SystemChangeSummary {
        added_ports: vec!["udp 0.0.0.0:68".to_string()],
        ..Default::default()
    };
    let text = format_system_change_summary("dev", &only_ports);
    assert!(text.contains("+ Ports: udp 0.0.0.0:68"));
    assert!(!text.contains("Packages"));
    assert!(!text.contains("Services"));
    assert!(!text.contains("Rollback"));

    let rollback_only = SystemChangeSummary {
        rollback_snapshot: "auto-2".to_string(),
        ..Default::default()
    };
    assert!(rollback_only.is_empty(), "rollback is not a state change");
    let text = format_system_change_summary("dev", &rollback_only);
    assert!(text.contains("No package, service, or listening port changes detected."));
    assert!(text.contains("Rollback: aibox restore dev auto-2"));

    let full = SystemChangeSummary {
        added_services: vec!["a.service".to_string(), "b.service".to_string()],
        ..Default::default()
    };
    assert!(!full.is_empty());
    assert!(format_system_change_summary("dev", &full).contains("+ Services: a.service, b.service"));
}
