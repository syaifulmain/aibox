//! Adversarial coverage for network allowlists, Incus ACL scripts, kernel
//! egress logs, and localhost port validation.
//!
//! Every scenario stays offline: allowlist resolution uses an in-memory
//! resolver, Incus is a stub on `PATH`, and port probes only touch
//! `127.0.0.1:0`. Scripts are checked with `bash -n` and then executed against
//! the stub so quoting is proven from the argv the stub receives, not from a
//! substring match.

mod common;

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{nul_separated_argv, TempDir};

use aibox_core::network::acl::{
    acl_apply_shell_snippet, acl_diff_shell_snippet, add_egress_destination_allowlist,
    diff_acl_cidrs, network_control_script, parse_acl_egress_destinations,
    prepare_set_egress_recording, prepare_set_network_mode,
};
use aibox_core::network::allowlist::{
    extract_allowlist_hostnames, is_private_or_reserved_ip, parse_allowlist_entries,
    parse_allowlist_entries_with_warnings, resolve_allowlist_cidrs,
    resolve_allowlist_cidrs_with_ipv6, StaticResolver,
};
use aibox_core::network::egress::{
    parse_kernel_egress_logs, parse_kernel_egress_logs_json, EgressEnvState,
};
use aibox_core::network::ports::{
    add_port_forward_script_with_bind, is_host_port_available, open_forwarded_port_url,
    proxy_device_name, remove_port_forward_script, validate_add_port_forward,
    validate_add_port_forward_with_bind, AddPortForwardRequest,
};
use aibox_core::workspace::file_access::choose_file_access_port;

/// Byte that starts a fake-`incus` argv record. Hostile test inputs never
/// contain it, so records cannot be forged from an argument value.
const CALL_MARKER: u8 = 0x01;

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn static_resolver(records: &[(&str, &[&str])]) -> StaticResolver {
    let mut map = BTreeMap::new();
    for (host, ips) in records {
        map.insert(
            (*host).to_string(),
            ips.iter().map(|ip| (*ip).to_string()).collect(),
        );
    }
    StaticResolver::new(map)
}

fn assert_bash_syntax(script: &str) {
    let status = Command::new("/bin/bash")
        .arg("-n")
        .arg("-c")
        .arg(script)
        .status()
        .expect("run bash -n");
    assert!(status.success(), "bash -n rejected script:\n{script}");
}

/// Installs a fake `incus` that records every invocation's argv. When
/// `fail_pattern` is set, invocations whose joined argv contains it exit 1.
fn install_fake_incus(dir: &Path, fail_pattern: Option<&str>) -> (String, std::path::PathBuf) {
    let bin_dir = dir.join("fake-bin");
    fs::create_dir_all(&bin_dir).expect("create fake bin dir");
    let argv_path = dir.join("incus-argv.bin");
    let _ = fs::remove_file(&argv_path);

    let failure = match fail_pattern {
        Some(pattern) => format!(
            "case \"$*\" in\n  *{}*) exit 1 ;;\nesac\n",
            shell_single_quote(pattern)
        ),
        None => String::new(),
    };
    let fake_script = format!(
        "#!/bin/sh\n{{ printf '\\001'; for arg in \"$@\"; do printf '%s\\0' \"$arg\"; done; }} >> '{}'\n{failure}exit 0\n",
        text(&argv_path)
    );
    let fake = bin_dir.join("incus");
    fs::write(&fake, fake_script).expect("write fake incus");
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).expect("chmod fake incus");
    (format!("{}:/usr/bin:/bin", text(&bin_dir)), argv_path)
}

/// Quotes a literal for embedding in the fake stub's `case` pattern.
fn shell_single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn run_script(dir: &Path, script: &str, fail_pattern: Option<&str>) -> (Output, Vec<Vec<String>>) {
    let (path, argv_path) = install_fake_incus(dir, fail_pattern);
    let output = Command::new("/bin/bash")
        .arg("-c")
        .arg(script)
        .env("PATH", path)
        .current_dir(dir)
        .output()
        .expect("run generated script");
    let bytes = fs::read(&argv_path).unwrap_or_default();
    (
        output,
        bytes
            .split(|b| *b == CALL_MARKER)
            .skip(1)
            .map(nul_separated_argv)
            .collect(),
    )
}

// ---------------------------------------------------------------------------
// Allowlist parsing and resolution
// ---------------------------------------------------------------------------

#[test]
fn allowlist_parses_hosts_domains_ips_and_cidrs_without_duplicates() {
    let raw = "API.Example.com\n\
               1.1.1.1\t2606:4700:4700::1111\n\
               10.0.0.0/8, 2001:db8::/32 ;; api.example.com\n\
               \r\n   ";
    let expected: Vec<String> = [
        "api.example.com",
        "1.1.1.1",
        "2606:4700:4700::1111",
        "10.0.0.0/8",
        "2001:db8::/32",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    assert_eq!(parse_allowlist_entries(raw), expected);
    assert_eq!(parse_allowlist_entries_with_warnings(raw).0, expected);
    assert!(
        parse_allowlist_entries_with_warnings(raw).1.is_empty(),
        "valid input must not warn"
    );

    assert_eq!(
        extract_allowlist_hostnames(&expected),
        vec!["api.example.com"]
    );
}

#[test]
fn allowlist_strips_comments_and_reports_rejected_tokens() {
    let raw = "# pinned mirrors\n\
               GitHub.com  # daily work\n\
               \n\
               1.1.1.1; bad$host\n\
               [::1]\n\
               bad$host\n";

    let (entries, warnings) = parse_allowlist_entries_with_warnings(raw);
    assert_eq!(entries, vec!["github.com", "1.1.1.1"]);
    assert_eq!(
        warnings,
        vec![
            "Invalid allowlist entry: bad$host".to_string(),
            "Invalid allowlist entry: [::1]".to_string(),
        ],
        "rejected tokens must be reported once, in input order"
    );

    // The compat wrapper keeps the same normalized output and never keeps
    // comment text as an entry.
    assert_eq!(parse_allowlist_entries(raw), entries);

    // A `#` line with no allowed entry is empty input, not a bogus hostname.
    assert!(parse_allowlist_entries("# example.com\n# 8.8.8.8").is_empty());
}

#[test]
fn allowlist_resolution_covers_ipv4_ipv6_and_reports_every_failure() {
    let entries = parse_allowlist_entries("example.com 1.1.1.1 10.0.0.0/8 2001:db8::/32");
    let resolver = static_resolver(&[(
        "example.com",
        &["1.1.1.1", "2606:4700:4700::1001", "not-an-ip", ""],
    )]);

    let (ipv4, ipv4_warnings) = resolve_allowlist_cidrs(&entries, &resolver);
    assert_eq!(ipv4, vec!["1.1.1.1/32", "10.0.0.0/8"]);
    assert_eq!(ipv4_warnings, vec!["Invalid CIDR: 2001:db8::/32"]);

    let (ipv6, ipv6_warnings) = resolve_allowlist_cidrs_with_ipv6(&entries, &resolver);
    assert_eq!(
        ipv6,
        vec![
            "1.1.1.1/32",
            "2606:4700:4700::1001/128",
            "10.0.0.0/8",
            "2001:db8::/32",
        ]
    );
    assert!(ipv6_warnings.is_empty());

    // A resolver that returns nothing is a warning, never a panic or a silent
    // drop of the hostname.
    let empty = StaticResolver::default();
    let (cidrs, warnings) =
        resolve_allowlist_cidrs(&parse_allowlist_entries("nxdomain.test"), &empty);
    assert!(cidrs.is_empty());
    assert_eq!(
        warnings,
        vec!["No public IPv4 addresses resolved for 'nxdomain.test'."]
    );
    let (cidrs, warnings) =
        resolve_allowlist_cidrs_with_ipv6(&parse_allowlist_entries("nxdomain.test"), &empty);
    assert!(cidrs.is_empty());
    assert_eq!(
        warnings,
        vec!["No public IP addresses resolved for 'nxdomain.test'."]
    );
}

#[test]
fn allowlist_blocks_private_dns_rebinding_with_warnings() {
    let resolver = static_resolver(&[(
        "rebind.test",
        &[
            "127.0.0.1",
            "10.1.2.3",
            "169.254.169.254",
            "::1",
            "::ffff:192.168.1.1",
            "fe80::1",
            "fd12:3456::1",
        ],
    )]);
    let entries = parse_allowlist_entries("rebind.test");
    let (cidrs, warnings) = resolve_allowlist_cidrs_with_ipv6(&entries, &resolver);
    assert!(cidrs.is_empty(), "private destinations leaked: {cidrs:?}");
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("rebind.test"));

    for private in [
        "0.0.0.0",
        "127.0.0.1",
        "169.254.1.1",
        "224.0.0.1",
        "::",
        "::1",
        "fc00::1",
        "fe80::1",
        "::ffff:10.0.0.1",
    ] {
        assert!(
            is_private_or_reserved_ip(private.parse().expect("valid test IP")),
            "{private} must be treated as private or reserved"
        );
    }
}

#[test]
fn prepare_allowlist_mode_rejects_typos_and_unresolvable_hosts() {
    let empty = StaticResolver::default();
    let resolver = static_resolver(&[("github.com", &["140.82.121.4"])]);

    let error =
        prepare_set_network_mode("box", "allowlist", "github.com bad$host", false, &resolver)
            .expect_err("a rejected token must fail instead of narrowing the list");
    assert!(error.contains("bad$host"), "unexpected error: {error}");

    let error = prepare_set_network_mode("box", "allowlist", "# only comments", false, &empty)
        .expect_err("comment-only input is empty");
    assert!(error.contains("at least one"), "unexpected error: {error}");

    let error = prepare_set_network_mode("box", "allowlist", "nxdomain.test", false, &empty)
        .expect_err("unresolvable host must fail");
    assert!(
        error.contains("No public IPv4 addresses resolved"),
        "unexpected error: {error}"
    );

    let plan = prepare_set_network_mode(
        "box",
        "allowlist",
        "1.1.1.1, 8.8.8.8 # public resolvers",
        false,
        &empty,
    )
    .expect("literal IPs need no resolver");
    assert!(plan.script.contains("destination='1.1.1.1/32'"));
    assert!(plan.script.contains("destination='8.8.8.8/32'"));
    assert!(plan
        .script
        .contains("user.aibox.netallow='1.1.1.1, 8.8.8.8'"));
    assert!(
        !plan.script.contains('#'),
        "comment text must never reach the stored allowlist:\n{}",
        plan.script
    );

    let recorded =
        prepare_set_egress_recording("box", "allowlist", "1.1.1.1 # recorded", true, &empty)
            .expect("literal IP allowlist must prepare");
    assert!(recorded.script.contains("state=logged"));
    assert!(recorded.script.contains("user.aibox.netallow='1.1.1.1'"));

    let error = prepare_set_egress_recording("box", "allowlist", "8.8.8.8 bad$host", true, &empty)
        .expect_err("a typo in the stored allowlist must surface");
    assert!(error.contains("bad$host"), "unexpected error: {error}");
}

// ---------------------------------------------------------------------------
// Incus ACL scripts
// ---------------------------------------------------------------------------

#[test]
fn acl_scripts_quote_hostile_names_allowlists_and_cidrs() {
    let dir = TempDir::new("acl-quote");
    let sentinel = dir.path().join("pwned");
    let hostile_name = "agent'; touch pwned; $(touch pwned)";
    let hostile_allowlist = "github.com'; touch pwned; $(touch pwned)";
    let hostile_cidr = "1.1.1.1/32'; touch pwned; #";
    let hostile_second_cidr = "8.8.8.8/32\n$(touch pwned)";

    for script in [
        network_control_script(
            hostile_name,
            "allowlist",
            hostile_allowlist,
            &[hostile_cidr.to_string(), hostile_second_cidr.to_string()],
            true,
        ),
        acl_apply_shell_snippet(
            hostile_name,
            hostile_allowlist,
            &[hostile_cidr.to_string()],
            false,
        ),
        acl_diff_shell_snippet(
            hostile_name,
            hostile_allowlist,
            &["9.9.9.9/32".to_string()],
            &[hostile_cidr.to_string()],
            true,
        ),
        add_port_forward_script_with_bind(hostile_name, 3000, 8080, false),
        remove_port_forward_script(hostile_name, "fwd-'; touch pwned; #"),
    ] {
        assert_bash_syntax(&script);
    }
    assert!(!sentinel.exists());

    let script = network_control_script(
        hostile_name,
        "allowlist",
        hostile_allowlist,
        &[hostile_cidr.to_string(), hostile_second_cidr.to_string()],
        true,
    );
    let (output, calls) = run_script(dir.path(), &script, None);
    assert!(
        output.status.success(),
        "script failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        calls[0],
        vec!["config", "device", "remove", hostile_name, "eth0"]
    );
    assert_eq!(
        calls[1],
        vec!["network", "acl", "delete", &format!("aibox-{hostile_name}")]
    );
    assert_eq!(
        calls[4],
        vec![
            "network",
            "acl",
            "rule",
            "add",
            &format!("aibox-{hostile_name}"),
            "egress",
            "action=allow",
            &format!("destination={hostile_cidr}"),
            "state=logged",
        ]
    );
    assert_eq!(
        calls[5],
        vec![
            "network",
            "acl",
            "rule",
            "add",
            &format!("aibox-{hostile_name}"),
            "egress",
            "action=allow",
            &format!("destination={hostile_second_cidr}"),
            "state=logged",
        ]
    );
    assert_eq!(
        calls[8],
        vec![
            "config",
            "set",
            hostile_name,
            "user.aibox.netmode=allowlist",
        ]
    );
    assert_eq!(
        calls[9],
        vec![
            "config",
            "set",
            hostile_name,
            &format!("user.aibox.netallow={hostile_allowlist}"),
        ]
    );
    assert!(!sentinel.exists(), "shell injection executed");

    // The port-forward scripts keep hostile names and device names intact too.
    let forward = add_port_forward_script_with_bind(hostile_name, 3000, 8080, true);
    let (output, calls) = run_script(dir.path(), &forward, None);
    assert!(output.status.success());
    assert_eq!(
        calls[0],
        vec![
            "config",
            "device",
            "add",
            hostile_name,
            "fwd-3000",
            "proxy",
            "listen=tcp:0.0.0.0:3000",
            "connect=tcp:127.0.0.1:8080",
        ]
    );

    let remove = remove_port_forward_script(hostile_name, "fwd-'; touch pwned; #");
    let (output, calls) = run_script(dir.path(), &remove, None);
    assert!(output.status.success());
    assert_eq!(
        calls[0],
        vec![
            "config",
            "device",
            "remove",
            hostile_name,
            "fwd-'; touch pwned; #",
        ]
    );
    assert!(!sentinel.exists());
}

#[test]
fn acl_allowlist_apply_stops_before_marking_the_mode_when_a_rule_fails() {
    let dir = TempDir::new("acl-fail");
    let script = network_control_script(
        "agent-1",
        "allowlist",
        "1.1.1.1, 8.8.8.8",
        &["1.1.1.1/32".to_string(), "8.8.8.8/32".to_string()],
        false,
    );
    let (output, calls) = run_script(dir.path(), &script, Some("network acl rule add"));

    assert!(
        !output.status.success(),
        "a failed ACL rule must abort the script:\n{script}"
    );
    assert!(
        calls.iter().any(|call| call
            == &vec![
                "network".to_string(),
                "acl".to_string(),
                "rule".to_string(),
                "add".to_string(),
                "aibox-agent-1".to_string(),
                "egress".to_string(),
                "action=allow".to_string(),
                "destination=1.1.1.1/32".to_string(),
            ]),
        "expected the failing rule to run first: {calls:?}"
    );
    assert!(
        !calls.iter().any(|call| call
            == &vec![
                "config".to_string(),
                "set".to_string(),
                "agent-1".to_string(),
                "user.aibox.netmode=allowlist".to_string(),
            ]),
        "network mode was marked applied after a failed rule: {calls:?}"
    );
    assert!(
        !calls.iter().any(|call| call
            == &vec![
                "config".to_string(),
                "set".to_string(),
                "agent-1".to_string(),
                "user.aibox.netallow=1.1.1.1, 8.8.8.8".to_string(),
            ]),
        "stored allowlist changed after a failed rule: {calls:?}"
    );
}

#[test]
fn acl_offline_mode_denies_all_traffic_and_removes_both_acls() {
    let dir = TempDir::new("acl-deny");
    let script = network_control_script("agent-1", "offline", "", &[], true);
    assert_bash_syntax(&script);
    let (output, calls) = run_script(dir.path(), &script, None);
    assert!(output.status.success());
    assert_eq!(
        calls,
        vec![
            vec![
                "config".to_string(),
                "device".to_string(),
                "remove".to_string(),
                "agent-1".to_string(),
                "eth0".to_string(),
            ],
            vec![
                "config".to_string(),
                "device".to_string(),
                "add".to_string(),
                "agent-1".to_string(),
                "eth0".to_string(),
                "none".to_string(),
            ],
            vec![
                "network".to_string(),
                "acl".to_string(),
                "delete".to_string(),
                "aibox-agent-1".to_string(),
            ],
            vec![
                "network".to_string(),
                "acl".to_string(),
                "delete".to_string(),
                "aibox-log-agent-1".to_string(),
            ],
            vec![
                "config".to_string(),
                "set".to_string(),
                "agent-1".to_string(),
                "user.aibox.netmode=offline".to_string(),
            ],
            vec![
                "config".to_string(),
                "unset".to_string(),
                "agent-1".to_string(),
                "user.aibox.egresslog".to_string(),
            ],
        ]
    );

    // Online mode restores full access and removes both ACLs.
    let online = network_control_script("agent-1", "online", "", &[], false);
    let (_, calls) = run_script(dir.path(), &online, None);
    assert!(!calls.iter().any(|call| call.contains(&"none".to_string())));
    assert!(calls.iter().any(|call| call
        == &vec![
            "config".to_string(),
            "unset".to_string(),
            "agent-1".to_string(),
            "user.aibox.netmode".to_string(),
        ]));
}

#[test]
fn acl_diff_and_json_parsing_ignore_garbage_without_panicking() {
    let hostile_current = vec![
        "1.1.1.1/32'; touch pwned; #".to_string(),
        "1.1.1.1/32'; touch pwned; #".to_string(),
        "8.8.8.8/32".to_string(),
    ];
    let desired = vec!["8.8.8.8/32".to_string(), "9.9.9.9/32".to_string()];
    let diff = diff_acl_cidrs(&hostile_current, &desired);
    assert_eq!(diff.to_remove, vec!["1.1.1.1/32'; touch pwned; #"]);
    assert_eq!(diff.to_add, vec!["9.9.9.9/32"]);

    for garbage in [
        "",
        "{",
        "[]",
        "null",
        r#"{"egress": 7}"#,
        r#"{"egress": [null, 1, "x", {"destination": 5}]}"#,
        r#"{"egress": [{"action": "allow"}]}"#,
        r#"{"egress": [{"action": "drop", "destination": "0.0.0.0/0"}]}"#,
        r#"{"egress": [{"action": "allow", "destination": "1.1.1.1/32"}, {"action": "allow", "destination": "1.1.1.1/32"}]}"#,
    ] {
        let parsed = parse_acl_egress_destinations(garbage);
        assert!(
            parsed.is_empty() || parsed == vec!["1.1.1.1/32"],
            "unexpected parse for {garbage:?}: {parsed:?}"
        );
    }

    let updated =
        add_egress_destination_allowlist("1.1.1.1", "8.8.8.8'; touch pwned").expect("entry");
    let script = acl_apply_shell_snippet("agent-1", &updated, &["8.8.8.8/32".to_string()], false);
    assert_bash_syntax(&script);
    assert_eq!(
        add_egress_destination_allowlist("1.1.1.1/32", "1.1.1.1"),
        None,
        "an IP already covered by a /32 is a no-op"
    );
    let added =
        add_egress_destination_allowlist("1.1.1.1/32", "8.8.8.8").expect("a new IP is added");
    assert!(added.contains("8.8.8.8"));
    assert_eq!(add_egress_destination_allowlist("", "   "), None);
}

// ---------------------------------------------------------------------------
// Kernel egress logs
// ---------------------------------------------------------------------------

fn egress_line(prefix: &str, iface: &str, src: &str, dst: &str, proto: &str, dpt: &str) -> String {
    format!(
        "{prefix} eth0-egress-0 IN={iface} OUT=incusbr0 SRC={src} DST={dst} LEN=60 PROTO={proto} SPT=50001 DPT={dpt}"
    )
}

#[test]
fn egress_parses_iso_syslog_and_prefixed_lines() {
    let iso = format!(
        "2026-11-13T13:10:01+0700 host kernel: {}",
        egress_line("", "veth-a", "10.0.0.2", "1.1.1.1", "TCP", "443")
    );
    let syslog = format!(
        "Nov 29 13:10:02 host kernel: {}",
        egress_line("", "veth-a", "10.0.0.2", "1.1.1.1", "TCP", "443")
    );
    let prefixed = format!(
        "[12345.678901] {}",
        egress_line("", "veth-a", "10.0.0.2", "8.8.8.8", "UDP", "53")
    );
    let sample = format!("{iso}\n{syslog}\n{prefixed}\r\n");

    let rows = parse_kernel_egress_logs(&sample, "10.0.0.2", "veth-a", 100);
    assert_eq!(rows.len(), 2);
    let latest = rows
        .iter()
        .find(|row| row.dst_ip == "8.8.8.8")
        .expect("prefixed line parsed");
    assert_eq!(latest.proto, "UDP");
    assert_eq!(latest.port, "53");
    assert_eq!(latest.last_seen, "—");

    let counted = rows
        .iter()
        .find(|row| row.dst_ip == "1.1.1.1")
        .expect("ISO and syslog lines aggregated");
    assert_eq!(counted.count, 2);
    assert_eq!(counted.last_seen, "13:10:02");
}

#[test]
fn egress_handles_ipv6_port_ranges_and_broken_lines() {
    let sample = [
        String::new(),
        "garbage without any address".to_string(),
        format!(
            "2026-11-13T13:10:01+0700 host kernel: {}",
            egress_line(
                "",
                "veth-a",
                "10.0.0.2",
                "2606:4700:4700:0::0001",
                "TCP",
                "443:445"
            )
        ),
        format!(
            "2026-11-13T13:10:02+0700 host kernel: {}",
            egress_line("", "veth-a", "10.0.0.2", "2606:4700:4700::1111", "TCP", "")
        ),
        format!(
            "2026-11-13T13:10:03+0700 host kernel: {}",
            egress_line("", "veth-a", "10.0.0.2", "not-an-ip", "", "443")
        ),
        format!(
            "2026-11-13T13:10:04+0700 host kernel: {}",
            "eth0-egress-0 IN=veth-a SRC=10.0.0.2"
        ),
        format!(
            "2026-11-13T13:10:05+0700 host kernel: {}",
            "eth0-egress-0 IN=veth-a SRC=::ffff:10.0.0.2 DST=9.9.9.9 PROTO=TCP DPT=53"
        ),
    ]
    .join("\n");

    let rows = parse_kernel_egress_logs(&sample, "10.0.0.2", "", 100);
    assert_eq!(rows.len(), 3, "unexpected rows: {rows:?}");
    let range = rows
        .iter()
        .find(|row| row.dst_ip == "2606:4700:4700::1")
        .expect("IPv6 destination canonicalized");
    assert_eq!(range.port, "—", "non-numeric ports fall back to a dash");
    let missing_port = rows
        .iter()
        .find(|row| row.dst_ip == "2606:4700:4700::1111")
        .expect("missing DPT is tolerated");
    assert_eq!(missing_port.port, "—");
    assert_eq!(missing_port.proto, "TCP");
    let unparsable = rows
        .iter()
        .find(|row| row.dst_ip == "not-an-ip")
        .expect("unparsable destination kept verbatim");
    assert_eq!(unparsable.proto, "IP");
    assert_eq!(unparsable.port, "443");

    // An IPv4 filter never matches an IPv6 source and vice versa.
    assert!(parse_kernel_egress_logs(&sample, "::ffff:10.0.0.2", "", 100)[0].dst_ip == "9.9.9.9");
    assert!(parse_kernel_egress_logs(&sample, "10.0.0.9", "veth-b", 100).is_empty());
    assert!(parse_kernel_egress_logs(&sample, "—", " ", 100).is_empty());

    // Truncated journal lines at the very end cannot panic.
    let truncated = sample[..sample.len() - 12].to_string();
    let _ = parse_kernel_egress_logs(&truncated, "10.0.0.2", "veth-a", 10);
    let json = parse_kernel_egress_logs_json(&truncated, "10.0.0.2", "veth-a", 10);
    let parsed: serde_json::Value = serde_json::from_str(&json).expect("valid JSON envelope");
    assert!(parsed.is_array());
}

#[test]
fn egress_max_entries_retains_the_newest_rows_and_caps_state() {
    let mut sample = String::new();
    for i in 0..5 {
        sample.push_str(&format!(
            "2026-11-13T13:10:0{i}+0700 host kernel: {}\n",
            egress_line(
                "",
                "veth-a",
                "10.0.0.2",
                &format!("1.1.1.{}", i + 1),
                "TCP",
                "443"
            )
        ));
    }

    let rows = parse_kernel_egress_logs(&sample, "10.0.0.2", "veth-a", 2);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].dst_ip, "1.1.1.5", "newest row must come first");
    assert_eq!(rows[1].dst_ip, "1.1.1.4");

    for limit in [0, -1, -100] {
        let rows = parse_kernel_egress_logs(&sample, "10.0.0.2", "veth-a", limit);
        assert_eq!(rows.len(), 1, "limit {limit} must clamp to one row");
        assert_eq!(rows[0].dst_ip, "1.1.1.5");
    }

    // Crossing the 4096-key retention cap must drop old rows without panicking.
    let mut flood = String::new();
    for i in 0..5000 {
        flood.push_str(&format!(
            "2026-11-13T13:10:01+0700 host kernel: {}\n",
            egress_line(
                "",
                "veth-a",
                "10.0.0.2",
                &format!("10.0.{}.{}", i / 250, i % 250),
                "TCP",
                "443"
            )
        ));
    }
    let rows = parse_kernel_egress_logs(&flood, "10.0.0.2", "veth-a", 1);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].dst_ip, "10.0.19.249");
}

#[test]
fn incremental_egress_waits_for_complete_lines_and_resets_filters() {
    let dir = TempDir::new("egress-incremental");
    let path = dir.path().join("egress.log");
    let first = format!(
        "2026-11-13T13:10:01+0700 host kernel: {}\n",
        egress_line("", "veth-a", "10.0.0.2", "1.1.1.1", "TCP", "443")
    );
    let second = format!(
        "2026-11-13T13:10:02+0700 host kernel: {}\n",
        egress_line("", "veth-a", "10.0.0.2", "1.1.1.1", "TCP", "443")
    );
    let (first_part, second_part) = second.split_at(second.len() / 2);
    fs::write(&path, format!("{first}{first_part}")).expect("write partial log");

    let mut state = EgressEnvState::default();
    let rows = state
        .parse_reader(
            &mut fs::File::open(&path).expect("open log"),
            "10.0.0.2",
            "veth-a",
            10,
        )
        .expect("first parse");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].count, 1);
    let offset_after_first = state.last_offset();

    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .expect("open append");
    use std::io::Write;
    file.write_all(second_part.as_bytes()).expect("append tail");
    drop(file);

    let rows = state
        .parse_reader(
            &mut fs::File::open(&path).expect("open log"),
            "10.0.0.2",
            "veth-a",
            10,
        )
        .expect("second parse");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].count, 2);
    assert_eq!(rows[0].last_seen, "13:10:02");
    assert!(state.last_offset() > offset_after_first);

    // Clearing both filters resets the offset and drops every cached row.
    let rows = state
        .parse_reader(
            &mut fs::File::open(&path).expect("open log"),
            "—",
            "   ",
            10,
        )
        .expect("empty filter parse");
    assert!(rows.is_empty());
    assert_eq!(state.last_offset(), 0);
}

// ---------------------------------------------------------------------------
// Localhost ports
// ---------------------------------------------------------------------------

/// Binds an ephemeral loopback listener with bounded retries, returning its
/// port. No fixed sleep: the kernel hands out a fresh port on the next attempt.
fn hold_ephemeral_listener() -> (TcpListener, i32) {
    for _ in 0..128 {
        if let Ok(listener) = TcpListener::bind(("127.0.0.1", 0)) {
            if let Ok(addr) = listener.local_addr() {
                let port = i32::from(addr.port());
                if port >= 1024 {
                    return (listener, port);
                }
            }
        }
        std::thread::yield_now();
    }
    panic!("could not bind an ephemeral loopback port after 128 attempts");
}

/// Waits (bounded by a deadline) until a released port is reported free.
fn wait_until_port_is_free(port: i32) -> bool {
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if is_host_port_available(port) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    false
}

#[test]
fn busy_and_released_loopback_ports_are_reported_exactly() {
    let (listener, busy_port) = hold_ephemeral_listener();
    assert!(
        !is_host_port_available(busy_port),
        "held port reported free"
    );

    let error = validate_add_port_forward("web-box", false, busy_port, 80, true, &[])
        .expect_err("busy host port must be rejected");
    assert!(
        error.contains(&format!("127.0.0.1:{busy_port}")),
        "unexpected error: {error}"
    );
    let request = AddPortForwardRequest {
        environment_name: "web-box",
        is_busy: false,
        host_port: busy_port,
        guest_port: 80,
        should_bind_lan: false,
        has_confirmed_lan: false,
        has_existing_environment: true,
        existing_host_ports: &[],
    };
    let error = validate_add_port_forward_with_bind(&request)
        .expect_err("busy host port must be rejected with bind validation");
    assert!(
        error.contains("already in use"),
        "unexpected error: {error}"
    );

    drop(listener);
    assert!(
        wait_until_port_is_free(busy_port),
        "released port {busy_port} never became free"
    );
}

#[test]
fn port_validation_rejects_privileged_zero_and_out_of_range_values() {
    for host_port in [i32::MIN, -1, 0, 1, 80, 1023, 65_536, 70_000, i32::MAX] {
        let error = validate_add_port_forward("web-box", false, host_port, 80, true, &[])
            .expect_err("host port outside 1024..=65535 must be rejected");
        assert!(
            error.contains("Host port must be between 1024 and 65535"),
            "unexpected error for {host_port}: {error}"
        );
        assert!(!is_host_port_available(host_port));
    }
    for unusable in [i32::MIN, -1, 0, 65_536, i32::MAX] {
        assert_eq!(
            open_forwarded_port_url(unusable),
            None,
            "port {unusable} must not produce a URL"
        );
    }

    for guest_port in [i32::MIN, -1, 0, 65_536, i32::MAX] {
        let error = validate_add_port_forward("web-box", false, 3000, guest_port, true, &[])
            .expect_err("guest port outside 1..=65535 must be rejected");
        assert!(
            error.contains("Container port must be between 1 and 65535"),
            "unexpected error for {guest_port}: {error}"
        );
    }

    // The upper bounds are accepted by the range checks; an in-use or
    // unavailable probe must never be reported as a range error.
    let request = |host_port: i32| AddPortForwardRequest {
        environment_name: "web-box",
        is_busy: false,
        host_port,
        guest_port: 65_535,
        should_bind_lan: false,
        has_confirmed_lan: false,
        has_existing_environment: true,
        existing_host_ports: &[],
    };
    for host_port in [1024, 65_535] {
        if let Err(error) = validate_add_port_forward_with_bind(&request(host_port)) {
            assert!(
                !error.contains("must be between"),
                "valid boundary {host_port} rejected as out of range: {error}"
            );
        }
    }

    assert_eq!(
        open_forwarded_port_url(1),
        Some("http://127.0.0.1:1".into())
    );
    assert_eq!(
        open_forwarded_port_url(65_535),
        Some("http://127.0.0.1:65535".into())
    );
    assert_eq!(proxy_device_name(65_535), "fwd-65535");

    assert!(validate_add_port_forward("", false, 3000, 80, true, &[]).is_err());
    assert!(validate_add_port_forward("web-box", true, 3000, 80, true, &[]).is_err());
    assert!(validate_add_port_forward("web-box", false, 3000, 80, false, &[]).is_err());
    assert!(validate_add_port_forward("web-box", false, 3000, 80, true, &[3000]).is_err());

    let unconfirmed = AddPortForwardRequest {
        should_bind_lan: true,
        has_confirmed_lan: false,
        ..request(3000)
    };
    let error =
        validate_add_port_forward_with_bind(&unconfirmed).expect_err("LAN needs confirmation");
    assert!(
        error.contains("Confirm LAN exposure"),
        "unexpected: {error}"
    );
}

#[test]
fn concurrent_port_allocations_never_choose_the_same_port() {
    // Hold a base port so the allocator has to move past it, and reserve it so
    // the shared set models the GUI's per-environment reservations.
    let (base_listener, base_port) = hold_ephemeral_listener();
    let start = base_port + 1;
    let max = (base_port + 200).min(65_535);
    assert!(max - start >= 32, "not enough ports above {base_port}");

    let reserved = Arc::new(Mutex::new(HashSet::from([base_port])));
    let mut handles = Vec::new();
    for _ in 0..4 {
        let reserved = Arc::clone(&reserved);
        handles.push(std::thread::spawn(move || {
            // The lock covers choose+bind+insert so a peer cannot observe the
            // port as free between selection and reservation.
            let mut guard = reserved.lock().expect("lock reservations");
            let chosen = choose_file_access_port(&guard, Some(is_host_port_available), start, max);
            assert!(chosen > 0, "allocator exhausted {start}..={max}");
            let listener = TcpListener::bind(("127.0.0.1", chosen as u16))
                .expect("allocated port must be bindable");
            guard.insert(chosen);
            drop(guard);
            (chosen, listener)
        }));
    }

    let mut chosen = HashSet::new();
    for handle in handles {
        let (port, listener) = handle.join().expect("allocation thread");
        assert!(chosen.insert(port), "duplicate port allocation: {port}");
        assert_ne!(port, base_port);
        assert!(port >= 1024);
        drop(listener);
    }
    assert_eq!(chosen.len(), 4);
    drop(base_listener);

    // Every port the OS sees as busy is reported busy from another thread too.
    let (listener, busy_port) = hold_ephemeral_listener();
    let probes: Vec<_> = (0..8)
        .map(|_| std::thread::spawn(move || is_host_port_available(busy_port)))
        .collect();
    for probe in probes {
        assert!(
            !probe.join().expect("probe thread"),
            "held port {busy_port} reported free from a thread"
        );
    }
    drop(listener);
}

// ---------------------------------------------------------------------------
// Property tests
// ---------------------------------------------------------------------------

/// Deterministic xorshift generator so a failure is reproducible without a
/// new dependency; the release profile aborts on panic instead of shrinking.
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, upper: usize) -> usize {
        (self.next_u64() % upper as u64) as usize
    }

    fn string(&mut self, alphabet: &[char], max_len: usize) -> String {
        let len = self.below(max_len + 1);
        (0..len)
            .map(|_| alphabet[self.below(alphabet.len())])
            .collect()
    }
}

const PROPERTY_INPUT: &str = "'\"\\$`!*?[]{}();&|<>~#%=/.-_:, \t\n\raZuto09\u{e9}\u{1F600}";

#[test]
fn allowlist_and_egress_parsers_survive_random_input() {
    let alphabet: Vec<char> = PROPERTY_INPUT.chars().collect();
    let mut rng = Rng(0x20C0_FFEE_1234_5678);
    let empty = StaticResolver::default();

    for case in 0..200 {
        let raw = rng.string(&alphabet, 80);
        let context = format!("case={case} input={raw:?}");

        let (entries, warnings) = parse_allowlist_entries_with_warnings(&raw);
        let mut seen = HashSet::new();
        for entry in &entries {
            assert!(
                entry.chars().all(|c| c.is_ascii_lowercase()
                    || c.is_ascii_digit()
                    || matches!(c, '.' | ':' | '/' | '-')),
                "{context}: unsafe token {entry:?}"
            );
            assert!(seen.insert(entry.clone()), "{context}: duplicate entry");
        }
        assert_eq!(
            parse_allowlist_entries(&raw),
            entries,
            "{context}: compat wrapper diverged"
        );
        for warning in &warnings {
            assert!(
                warning.starts_with("Invalid allowlist entry: "),
                "{context}: unexpected warning {warning:?}"
            );
        }

        let (cidrs, resolve_warnings) = resolve_allowlist_cidrs_with_ipv6(&entries, &empty);
        assert!(
            cidrs.len() <= entries.len(),
            "{context}: more CIDRs than entries"
        );
        assert!(
            cidrs.iter().all(|cidr| cidr.contains('/')),
            "{context}: unqualified CIDR"
        );
        assert!(
            resolve_warnings.len()
                >= entries
                    .iter()
                    .filter(
                        |entry| !entry.contains('/') && entry.parse::<std::net::IpAddr>().is_err()
                    )
                    .count(),
            "{context}: missing resolution warning"
        );

        let rows = parse_kernel_egress_logs(&raw, "10.0.0.2", "veth-a", 7);
        assert!(rows.len() <= 7, "{context}: maxEntries exceeded");
        for row in &rows {
            assert!(!row.dst_ip.is_empty(), "{context}: empty destination");
            assert!(row.count >= 1, "{context}: non-positive count");
            assert!(!row.proto.is_empty(), "{context}: empty protocol");
            assert!(!row.port.is_empty(), "{context}: empty port placeholder");
            assert!(!row.last_seen.is_empty(), "{context}: empty timestamp");
        }

        let json = parse_kernel_egress_logs_json(&raw, "10.0.0.2", "veth-a", 3);
        let parsed: serde_json::Value =
            serde_json::from_str(&json).expect("egress JSON must stay valid");
        assert!(parsed.is_array(), "{context}: egress JSON is not an array");
        assert!(parsed.as_array().map_or(0, Vec::len) <= 3);
    }
}
