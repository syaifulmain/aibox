//! Host/Incus health checks, cadence cache, watchdog, idle policy, and pool
//! math, driven entirely by a stub `CommandRunner`.
//!
//! Nothing here calls systemd, Incus, UFW, `findmnt`, or the real host: every
//! command is answered from [`StubRunner`] and every decision uses explicit
//! timestamps, so the suite needs no root, daemon, or sleep.

mod common;
mod support;

use std::cell::RefCell;
use std::rc::Rc;

use aibox_core::health::checks::host::{
    check_ufw_rules, check_user_groups, check_workspace_subvol_rm,
};
use aibox_core::health::checks::incus::{
    check_bridge_incusbr0, check_incus_daemon, check_pool_capacity, check_socket_acl,
    evaluate_pool_capacity_health,
};
use aibox_core::health::checks::{
    check_cadence, CheckCadence, CheckRunMode, HealthCheckCache, HealthCheckRunRequest,
};
use aibox_core::health::idle::{
    effective_idle_stop_minutes, evaluate_idle_decision, parse_idle_stop_override,
    set_environment_auto_stop_script, set_environment_idle_stop_script, IdleCpuSample,
    IdleDecisionInput, IdleStopMode, IdleStopOverride,
};
use aibox_core::health::pool::{
    evaluate_pool_overcommit_warning, parse_incus_storage_info, pool_warning_for_create,
    pool_warning_for_quota_edit, sum_root_disk_quotas_bytes, StoragePoolInfo,
};
use aibox_core::health::watchdog::{
    evaluate_all_watchdogs, evaluate_watchdog, watchdog_auto_stop_script, WatchdogEnvInput,
    WatchdogNotifyKind,
};
use aibox_core::process::CommandOutput;

use common::TempDir;
use support::stub_runner::{self, StubRunner};

const GIB: i64 = 1024 * 1024 * 1024;
const INCUS_SOCKET: &str = "/var/lib/incus/unix.socket";

const HEALTHY_UFW_RULES: &str = "\
-A ufw-user-input -i incusbr0 -j ACCEPT
-A ufw-user-forward -i incusbr0 -j ACCEPT
-A ufw-user-forward -o incusbr0 -j ACCEPT
";

fn pool_info(used_percent: i32) -> StoragePoolInfo {
    StoragePoolInfo {
        valid: true,
        name: "default".to_string(),
        driver: "btrfs".to_string(),
        used_bytes: i64::from(used_percent) * GIB,
        total_bytes: 100 * GIB,
        used_percent,
        size_text: "100GiB".to_string(),
        resizable: true,
    }
}

// ---------------------------------------------------------------------------
// Host checks
// ---------------------------------------------------------------------------

#[test]
fn host_groups_pass_with_exact_id_arguments() {
    let runner = StubRunner::table(vec![(
        "id",
        "-nG alice",
        stub_runner::ok("alice wheel incus-admin kvm render video\n"),
    )]);

    let result = check_user_groups(&runner, "alice");
    assert_eq!(result.id, "groups");
    assert_eq!(result.title, "User group membership");
    assert!(result.ok && !result.needs_root && !result.warning);
    assert_eq!(
        result.detail,
        "User 'alice' belongs to incus-admin, kvm, render, video."
    );
    assert!(result.fix_command.is_empty());
    assert_eq!(runner.calls(), vec!["id -nG alice"]);
}

#[test]
fn host_groups_missing_membership_reports_the_root_fix() {
    let runner = StubRunner::table(vec![(
        "id",
        "-nG bob",
        stub_runner::ok("bob wheel video\n"),
    )]);

    let result = check_user_groups(&runner, "bob");
    assert!(!result.ok);
    assert!(result.needs_root);
    assert_eq!(result.detail, "Missing group(s): incus-admin, kvm, render");
    assert_eq!(
        result.fix_command,
        "sudo usermod -aG incus-admin,kvm,render,video bob"
    );
}

#[test]
fn host_groups_failed_id_is_reported_as_uninspectable() {
    // An unknown user (or a failed `id`) must not claim specific groups are
    // missing when the account could not be inspected at all.
    let unknown_user = StubRunner::table(vec![(
        "id",
        "-nG ghost",
        stub_runner::fail(1, "id: 'ghost': no such user"),
    )]);
    let result = check_user_groups(&unknown_user, "ghost");
    assert!(!result.ok);
    assert!(result.needs_root);
    assert_eq!(result.detail, "Could not inspect groups for 'ghost'.");
    assert!(result.fix_command.contains("sudo usermod -aG"));

    // Failing command that still printed every required group is also
    // uninspectable rather than a pass.
    let partial_failure = StubRunner::table(vec![(
        "id",
        "-nG carol",
        CommandOutput {
            exit_code: 2,
            std_out: "carol incus-admin kvm render video\n".to_string(),
            std_err: "id: cannot show groups".to_string(),
        },
    )]);
    let result = check_user_groups(&partial_failure, "carol");
    assert!(!result.ok && result.needs_root);
    assert_eq!(result.detail, "Could not inspect groups for 'carol'.");
}

#[test]
fn host_ufw_inactive_skips_rule_inspection() {
    let runner = StubRunner::table(vec![(
        "systemctl",
        "is-active ufw",
        stub_runner::ok("inactive\n"),
    )]);

    let result = check_ufw_rules(&runner, HEALTHY_UFW_RULES);
    assert!(result.ok && !result.needs_root);
    assert_eq!(result.detail, "UFW firewall is inactive.");
    assert!(result.fix_command.is_empty());
    assert_eq!(runner.calls(), vec!["systemctl is-active ufw"]);
}

#[test]
fn host_ufw_active_accepts_complete_rules_with_any_spacing() {
    let runner = StubRunner::table(vec![(
        "systemctl",
        "is-active ufw",
        stub_runner::ok("active\n"),
    )]);
    let rules = "\
-A ufw-user-input  -i\tincusbr0   -j ACCEPT
-A ufw-user-forward -i incusbr0 -j ACCEPT
-A ufw-user-forward -o incusbr0 -j ACCEPT
";

    let result = check_ufw_rules(&runner, rules);
    assert!(result.ok && !result.needs_root);
    assert_eq!(
        result.detail,
        "UFW allows input & routed traffic on incusbr0."
    );
    assert!(result.fix_command.is_empty());
}

#[test]
fn host_ufw_active_reports_missing_route_rules() {
    let runner = StubRunner::table(vec![(
        "systemctl",
        "is-active ufw",
        stub_runner::ok("active\n"),
    )]);
    let rules = "\
-A ufw-user-input -i incusbr0 -j ACCEPT
-A ufw-user-forward -i incusbr0 -j ACCEPT
";

    let result = check_ufw_rules(&runner, rules);
    assert!(!result.ok && result.needs_root);
    assert_eq!(
        result.detail,
        "UFW is missing allow/route rules for incusbr0."
    );
    assert_eq!(
        result.fix_command,
        "sudo ufw allow in on incusbr0 && sudo ufw route allow in on incusbr0 && sudo ufw route allow out on incusbr0 && sudo ufw reload"
    );

    // A whitespace-only rule file still counts as readable, so it must report
    // missing rules instead of falling back to a host `/etc/ufw` read.
    let blank_rules = check_ufw_rules(&runner, "  \n\t\n");
    assert!(!blank_rules.ok && blank_rules.needs_root);
    assert_eq!(
        blank_rules.detail,
        "UFW is missing allow/route rules for incusbr0."
    );
}

#[test]
fn host_workspace_degrades_when_findmnt_fails_or_is_empty() {
    let failing = StubRunner::failing();
    let result = check_workspace_subvol_rm(&failing, "/tmp");
    assert!(result.ok);
    assert_eq!(result.detail, "Could not query mount options for /tmp.");
    assert!(result.fix_command.is_empty());

    let empty = StubRunner::table(vec![(
        "findmnt",
        "-rn -o TARGET,FSTYPE,OPTIONS -T /tmp",
        stub_runner::ok("\n"),
    )]);
    let result = check_workspace_subvol_rm(&empty, "/tmp");
    assert!(result.ok);
    assert_eq!(result.detail, "Could not query mount options for /tmp.");
}

#[test]
fn host_workspace_checks_the_exact_subvol_mount_option() {
    let with_option = StubRunner::table(vec![(
        "findmnt",
        "-rn -o TARGET,FSTYPE,OPTIONS -T /tmp",
        stub_runner::ok("/home btrfs rw,relatime,user_subvol_rm_allowed\n"),
    )]);
    let result = check_workspace_subvol_rm(&with_option, "/tmp");
    assert!(result.ok && !result.needs_root);
    assert_eq!(
        result.detail,
        "Btrfs mount /home enables user_subvol_rm_allowed."
    );

    let without_option = StubRunner::table(vec![(
        "findmnt",
        "-rn -o TARGET,FSTYPE,OPTIONS -T /tmp",
        stub_runner::ok("/home btrfs rw,relatime,compress=zstd\n"),
    )]);
    let result = check_workspace_subvol_rm(&without_option, "/tmp");
    assert!(!result.ok && result.needs_root);
    assert!(result.detail.contains("lacks user_subvol_rm_allowed"));
    assert_eq!(
        result.fix_command,
        "sudo mount -o remount,user_subvol_rm_allowed /home"
    );

    // A longer option name that merely starts with the required token must not
    // count as the real mount option.
    let lookalike = StubRunner::table(vec![(
        "findmnt",
        "-rn -o TARGET,FSTYPE,OPTIONS -T /tmp",
        stub_runner::ok("/home btrfs rw,user_subvol_rm_allowed_extra\n"),
    )]);
    assert!(!check_workspace_subvol_rm(&lookalike, "/tmp").ok);
}

#[test]
fn host_workspace_skips_non_btrfs_mounts() {
    let ext4 = StubRunner::table(vec![(
        "findmnt",
        "-rn -o TARGET,FSTYPE,OPTIONS -T /tmp",
        stub_runner::ok("/ ext4 rw,relatime\n"),
    )]);
    let result = check_workspace_subvol_rm(&ext4, " /tmp/../tmp ");
    assert!(result.ok && !result.needs_root);
    assert_eq!(
        result.detail,
        "Workspace mount / uses ext4 (user_subvol_rm_allowed not applicable)."
    );
    assert_eq!(
        ext4.calls(),
        vec!["findmnt -rn -o TARGET,FSTYPE,OPTIONS -T /tmp"]
    );
}

#[test]
fn host_workspace_probes_the_nearest_existing_parent() {
    let root = TempDir::new("health-workspace-probe");
    let expected = root.path().to_string_lossy().into_owned();
    let missing_workspace = format!("{expected}/missing/deep/workspace");
    let runner = StubRunner::new({
        let expected = expected.clone();
        move |program, args| {
            assert_eq!(program, "findmnt");
            assert_eq!(args.last().copied(), Some(expected.as_str()));
            stub_runner::ok("/btrfs btrfs rw,user_subvol_rm_allowed\n")
        }
    });

    let result = check_workspace_subvol_rm(&runner, &missing_workspace);
    assert!(result.ok);
    assert_eq!(runner.calls().len(), 1);
}

#[test]
fn host_workspace_empty_base_uses_the_default_workspace_path() {
    let runner = StubRunner::new(|program, args| {
        assert_eq!(program, "findmnt");
        let probe = args.last().copied().unwrap_or("");
        assert!(probe.starts_with('/'), "probe path must be absolute");
        stub_runner::fail(1, "findmnt: not found")
    });

    let result = check_workspace_subvol_rm(&runner, "   ");
    assert!(result.ok);
    assert!(result
        .detail
        .starts_with("Could not query mount options for /"));
    assert!(!result.detail.contains("for ."));
}

// ---------------------------------------------------------------------------
// Incus checks
// ---------------------------------------------------------------------------

#[test]
fn incus_socket_acl_reports_the_managed_socket_path() {
    let writable = StubRunner::failing().with_socket_writable(true);
    let result = check_socket_acl(&writable, "alice");
    assert!(result.ok && !result.needs_root);
    assert_eq!(
        result.detail,
        "Read/write access confirmed on /var/lib/incus/unix.socket."
    );
    assert_eq!(writable.socket_calls(), vec![INCUS_SOCKET]);

    let denied = StubRunner::failing().with_socket_writable(false);
    let result = check_socket_acl(&denied, "alice");
    assert!(!result.ok && result.needs_root);
    assert_eq!(
        result.detail,
        "Missing R/W permission on /var/lib/incus/unix.socket."
    );
    assert_eq!(
        result.fix_command,
        "sudo setfacl -m u:alice:rw /var/lib/incus/unix.socket"
    );
}

#[test]
fn incus_daemon_reachable_returns_the_cached_list_payload() {
    let list_json = r#"[{"name":"box-a","status":"Running"}]"#;
    let runner = StubRunner::table(vec![(
        "incus",
        "list --format=json",
        stub_runner::ok(list_json),
    )]);

    let (result, reachable, cached) = check_incus_daemon(&runner);
    assert!(result.ok && !result.needs_root);
    assert_eq!(result.detail, "Incus daemon responded cleanly.");
    assert!(reachable);
    assert_eq!(cached, list_json);
    assert_eq!(runner.calls(), vec!["incus list --format=json"]);
}

#[test]
fn incus_daemon_unreachable_surfaces_stderr_and_drops_the_cache() {
    let runner = StubRunner::table(vec![(
        "incus",
        "list --format=json",
        stub_runner::fail(
            1,
            "Error: Get \"http://unix.socket/1.0\": dial unix: connection refused\n",
        ),
    )]);

    let (result, reachable, cached) = check_incus_daemon(&runner);
    assert!(!result.ok && result.needs_root);
    assert!(!reachable);
    assert!(cached.is_empty());
    assert_eq!(
        result.detail,
        "Error: Get \"http://unix.socket/1.0\": dial unix: connection refused"
    );
    assert_eq!(
        result.fix_command,
        "sudo systemctl enable --now incus.socket incus.service"
    );

    let silent = StubRunner::table(vec![(
        "incus",
        "list --format=json",
        stub_runner::fail(1, "   \n"),
    )]);
    let (result, reachable, cached) = check_incus_daemon(&silent);
    assert_eq!(result.detail, "Incus daemon is not reachable.");
    assert!(!reachable);
    assert!(cached.is_empty());
}

#[test]
fn incus_bridge_requires_root_when_the_daemon_is_down() {
    let runner = StubRunner::failing();
    let result = check_bridge_incusbr0(false, false, &runner);
    assert!(!result.ok && result.needs_root && !result.repaired);
    assert_eq!(result.detail, "Managed bridge incusbr0 is missing.");
    assert!(result.fix_command.contains("incus network create incusbr0"));
    assert!(runner.calls().is_empty());
}

#[test]
fn incus_bridge_reports_configuration_without_root() {
    let runner = StubRunner::table(vec![(
        "incus",
        "network show incusbr0",
        stub_runner::ok("name: incusbr0\nmanaged: true\n"),
    )]);
    let result = check_bridge_incusbr0(false, true, &runner);
    assert!(result.ok && !result.needs_root && !result.repaired);
    assert_eq!(result.detail, "Network bridge incusbr0 is configured.");
    assert_eq!(runner.calls(), vec!["incus network show incusbr0"]);
}

#[test]
fn incus_bridge_missing_without_fix_asks_for_the_create_command() {
    let runner = StubRunner::table(vec![(
        "incus",
        "network show incusbr0",
        stub_runner::fail(1, "Error: Network not found"),
    )]);
    let result = check_bridge_incusbr0(false, true, &runner);
    assert!(!result.ok && !result.needs_root && !result.repaired);
    assert_eq!(
        result.fix_command,
        "incus network create incusbr0 ipv4.address=auto ipv4.nat=true ipv6.address=none"
    );
    // A dry run must not create anything.
    assert_eq!(runner.count_calls("incus network create"), 0);
}

#[test]
fn incus_bridge_fix_creates_and_rechecks_the_bridge() {
    let state = Rc::new(RefCell::new(false));
    let runner = StubRunner::new({
        let state = Rc::clone(&state);
        move |program, args| {
            assert_eq!(program, "incus");
            match args {
                ["network", "show", "incusbr0"] => {
                    if *state.borrow() {
                        stub_runner::ok("name: incusbr0\n")
                    } else {
                        stub_runner::fail(1, "Error: Network not found")
                    }
                }
                ["network", "create", "incusbr0", ..] => {
                    *state.borrow_mut() = true;
                    stub_runner::ok("")
                }
                _ => stub_runner::unexpected(program, args),
            }
        }
    });

    let result = check_bridge_incusbr0(true, true, &runner);
    assert!(result.ok && result.repaired && !result.needs_root);
    assert_eq!(result.detail, "Created bridge incusbr0 automatically.");
    assert_eq!(
        runner.calls(),
        vec![
            "incus network show incusbr0",
            "incus network create incusbr0 ipv4.address=auto ipv4.nat=true ipv6.address=none",
            "incus network show incusbr0",
        ]
    );
}

#[test]
fn incus_bridge_fix_failure_stays_broken() {
    // Creation succeeds but the bridge still does not appear: the re-check must
    // keep the failure instead of trusting the create exit code.
    let runner = StubRunner::new(|program, args| match args {
        ["network", "show", "incusbr0"] => stub_runner::fail(1, "Error: Network not found"),
        ["network", "create", "incusbr0", ..] => stub_runner::ok(""),
        _ => stub_runner::unexpected(program, args),
    });
    let result = check_bridge_incusbr0(true, true, &runner);
    assert!(!result.ok && !result.repaired && !result.needs_root);
    assert_eq!(result.detail, "Managed bridge incusbr0 is missing.");

    let create_fails = StubRunner::new(|program, args| match args {
        ["network", "show", "incusbr0"] => stub_runner::fail(1, "Error: Network not found"),
        ["network", "create", "incusbr0", ..] => stub_runner::fail(1, "Error: cannot create"),
        _ => stub_runner::unexpected(program, args),
    });
    let result = check_bridge_incusbr0(true, true, &create_fails);
    assert!(!result.ok && !result.repaired);
    assert!(result.fix_command.contains("incus network create"));
}

#[test]
fn pool_capacity_health_uses_strict_85_and_95_boundaries() {
    let healthy = evaluate_pool_capacity_health(&pool_info(85), 60 * GIB, 0);
    assert_eq!(healthy.id, "pool_capacity");
    assert_eq!(healthy.title, "Storage pool 'default' capacity");
    assert!(healthy.ok && !healthy.warning && !healthy.needs_root);
    assert!(healthy
        .detail
        .starts_with("Healthy pool usage: 85.0 GiB / 100.0 GiB (85%)"));
    assert!(healthy.detail.contains("60.0 GiB allocated across quotas"));
    assert!(healthy.fix_command.is_empty());

    let warning = evaluate_pool_capacity_health(&pool_info(86), 60 * GIB, 2);
    assert!(warning.ok && warning.warning);
    assert!(warning
        .detail
        .starts_with("High pool usage warning (>85%): 86.0 GiB"));
    assert!(warning.detail.contains("2 without disk quota"));

    let critical = evaluate_pool_capacity_health(&pool_info(96), 120 * GIB, 0);
    assert!(!critical.ok && !critical.warning && !critical.needs_root);
    assert!(critical.detail.starts_with("Critical pool usage (>95%)"));
    assert!(critical.detail.contains("[OVERCOMMITTED]"));
    assert_eq!(
        critical.fix_command,
        "Wipe unused environments or delete old snapshots on pool 'default'."
    );

    // Exactly 95% is still a warning, not critical.
    let boundary = evaluate_pool_capacity_health(&pool_info(95), 0, 0);
    assert!(boundary.ok && boundary.warning);
}

#[test]
fn pool_capacity_health_degrades_when_metrics_are_missing() {
    let invalid = evaluate_pool_capacity_health(&StoragePoolInfo::default(), 0, 0);
    assert!(invalid.ok && !invalid.warning && !invalid.needs_root);
    assert_eq!(
        invalid.detail,
        "Could not query storage pool 'default' capacity."
    );

    let zero_total = StoragePoolInfo {
        valid: true,
        total_bytes: 0,
        name: "tiny".to_string(),
        ..Default::default()
    };
    let result = evaluate_pool_capacity_health(&zero_total, 0, 0);
    assert!(result.ok);
    assert_eq!(
        result.detail,
        "Could not query storage pool 'tiny' capacity."
    );
}

#[test]
fn pool_capacity_check_skips_incus_when_the_daemon_is_down() {
    let runner = StubRunner::failing();
    let result = check_pool_capacity(false, "[{\"name\":\"a\"}]", &runner);
    assert!(result.ok);
    assert_eq!(
        result.detail,
        "Could not query storage pool 'default' capacity."
    );
    assert!(runner.calls().is_empty());
}

#[test]
fn pool_capacity_check_falls_back_to_human_units() {
    let runner = StubRunner::new(|program, args| match args {
        ["storage", "info", "default", "--bytes"] => {
            stub_runner::fail(1, "Error: unknown flag --bytes")
        }
        ["storage", "info", "default"] => stub_runner::ok(
            "info:\n  driver: btrfs\n  name: default\n  space used: 90GiB\n  total space: 100GiB\n",
        ),
        _ => stub_runner::unexpected(program, args),
    });

    let result = check_pool_capacity(true, "[]", &runner);
    assert!(result.ok && result.warning);
    assert!(result.detail.contains("(90%)"));
    assert_eq!(
        runner.calls(),
        vec![
            "incus storage info default --bytes",
            "incus storage info default",
        ]
    );
}

#[test]
fn pool_capacity_check_sums_quotas_from_the_cached_list() {
    let list_json = r#"[
        {"name":"big","expanded_devices":{"root":{"pool":"default","size":"120GiB"}}}
    ]"#;
    let runner = StubRunner::table(vec![(
        "incus",
        "storage info default --bytes",
        stub_runner::ok(
            "info:\n  driver: btrfs\n  name: default\n  space used: \"10737418240\"\n  total space: \"107374182400\"\n",
        ),
    )]);

    let result = check_pool_capacity(true, list_json, &runner);
    assert!(result.ok && !result.warning);
    assert!(result.detail.contains("120.0 GiB allocated across quotas"));
    assert!(result.detail.contains("[OVERCOMMITTED]"));
}

// ---------------------------------------------------------------------------
// Cadence cache
// ---------------------------------------------------------------------------

#[derive(Default)]
struct CadenceState {
    groups: String,
    pool_used_percent: i64,
}

fn cadence_runner(state: Rc<RefCell<CadenceState>>) -> StubRunner {
    StubRunner::new(move |program, args| match (program, args) {
        ("id", ["-nG", _]) => stub_runner::ok(state.borrow().groups.clone()),
        ("systemctl", ["is-active", "ufw"]) => stub_runner::ok("inactive\n"),
        ("findmnt", _) => stub_runner::ok("/home btrfs rw,user_subvol_rm_allowed\n"),
        ("incus", ["list", "--format=json"]) => stub_runner::ok("[]"),
        ("incus", ["network", "show", "incusbr0"]) => stub_runner::ok("name: incusbr0\n"),
        ("incus", ["profile", "show", "ai-gui"]) => stub_runner::ok(
            "config:\n  security.nesting: \"true\"\ndevices:\n  gpu:\n    type: gpu\n  kvm:\n    path: /dev/kvm\n",
        ),
        ("incus", ["storage", "info", "default", "--bytes"]) => {
            let used = state.borrow().pool_used_percent * GIB;
            stub_runner::ok(format!(
                "info:\n  driver: btrfs\n  name: default\n  space used: \"{used}\"\n  total space: \"{total}\"\n",
                total = 100 * GIB
            ))
        }
        _ => stub_runner::unexpected(program, args),
    })
    .with_socket_writable(true)
}

fn cache_state() -> Rc<RefCell<CadenceState>> {
    Rc::new(RefCell::new(CadenceState {
        groups: "cacheuser incus-admin kvm render video\n".to_string(),
        pool_used_percent: 20,
    }))
}

fn request(mode: CheckRunMode, should_fix: bool, now_ms: i64) -> HealthCheckRunRequest<'static> {
    HealthCheckRunRequest {
        mode,
        should_fix,
        now_ms,
        target_user: "  cacheuser  ",
        ufw_rules_content: "  \n",
        workspace_base: "/tmp",
    }
}

#[test]
fn cache_startup_runs_every_check_once_and_stamps_both_cadences() {
    let state = cache_state();
    let runner = cadence_runner(Rc::clone(&state));
    let mut cache = HealthCheckCache::new();

    let results = cache.run_with_cadence(
        &request(CheckRunMode::StartupOrManual, false, 1_000),
        &runner,
    );

    let ids: Vec<&str> = results.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "groups",
            "socket_acl",
            "incus_daemon",
            "bridge_incusbr0",
            "ai_gui_profile",
            "gpu_devices",
            "ufw_rules",
            "workspace_subvol_rm",
            "pool_capacity",
        ]
    );
    assert_eq!(cache.last_static_run_ms, Some(1_000));
    assert_eq!(cache.last_dynamic_run_ms, Some(1_000));
    for id in &ids {
        let cached = cache.get(id).expect("cached result");
        assert_eq!(cached.checked_at_ms, 1_000, "timestamp for {id}");
        assert_eq!(cached.result.id, *id);
    }
    assert_eq!(
        cache.get("groups").expect("groups").result.detail,
        "User 'cacheuser' belongs to incus-admin, kvm, render, video."
    );
    // The target user is trimmed before `id` runs.
    assert_eq!(runner.count_calls("id -nG cacheuser"), 1);
    assert_eq!(runner.socket_calls(), vec![INCUS_SOCKET]);
    assert_eq!(runner.count_calls("findmnt "), 1);
}

#[test]
fn cache_poll_reuses_static_results_and_reruns_dynamic_checks() {
    let state = cache_state();
    let runner = cadence_runner(Rc::clone(&state));
    let mut cache = HealthCheckCache::new();
    let startup = cache.run_with_cadence(
        &request(CheckRunMode::StartupOrManual, false, 1_000),
        &runner,
    );
    let startup_groups = startup[0].clone();

    // A poll must not re-read host state even when it changed underneath.
    state.borrow_mut().groups = "cacheuser wheel\n".to_string();
    state.borrow_mut().pool_used_percent = 96;
    runner.clear_calls();

    let polled = cache.run_with_cadence(&request(CheckRunMode::Poll, false, 5_000), &runner);

    assert_eq!(polled.len(), 9);
    assert_eq!(polled[0], startup_groups, "static result is reused as-is");
    assert!(!polled[8].ok, "pool check is re-evaluated");
    assert!(polled[8].detail.starts_with("Critical pool usage (>95%)"));
    assert_eq!(cache.last_static_run_ms, Some(1_000));
    assert_eq!(cache.last_dynamic_run_ms, Some(5_000));
    assert_eq!(cache.get("groups").expect("groups").checked_at_ms, 1_000);
    assert_eq!(
        cache.get("pool_capacity").expect("pool").checked_at_ms,
        5_000
    );
    assert_eq!(
        runner.calls(),
        vec![
            "incus list --format=json",
            "incus storage info default --bytes",
        ]
    );
    assert!(runner.socket_calls().is_empty());
}

#[test]
fn cache_should_fix_forces_static_checks_during_a_poll() {
    let state = cache_state();
    let runner = cadence_runner(Rc::clone(&state));
    let mut cache = HealthCheckCache::new();
    cache.run_with_cadence(
        &request(CheckRunMode::StartupOrManual, false, 1_000),
        &runner,
    );

    state.borrow_mut().groups = "cacheuser wheel\n".to_string();
    runner.clear_calls();
    let polled = cache.run_with_cadence(&request(CheckRunMode::Poll, true, 7_000), &runner);

    assert!(!polled[0].ok, "static checks re-run when fixing");
    assert!(polled[0].detail.contains("Missing group(s)"));
    assert_eq!(cache.last_static_run_ms, Some(7_000));
    assert_eq!(cache.last_dynamic_run_ms, Some(7_000));
    assert_eq!(cache.get("groups").expect("groups").checked_at_ms, 7_000);
    assert_eq!(runner.count_calls("id -nG cacheuser"), 1);
    assert_eq!(runner.count_calls("systemctl is-active ufw"), 1);
    assert_eq!(runner.count_calls("findmnt "), 1);
}

#[test]
fn cache_invalidate_clears_entries_and_forces_a_static_rerun() {
    let state = cache_state();
    let runner = cadence_runner(Rc::clone(&state));
    let mut cache = HealthCheckCache::new();
    cache.run_with_cadence(
        &request(CheckRunMode::StartupOrManual, false, 1_000),
        &runner,
    );
    assert!(cache.get("groups").is_some());

    cache.invalidate();
    assert!(cache.get("groups").is_none());
    assert!(cache.get("pool_capacity").is_none());
    assert_eq!(cache.last_static_run_ms, None);
    assert_eq!(cache.last_dynamic_run_ms, None);

    // An empty cache means a poll still has to run the static checks.
    runner.clear_calls();
    let polled = cache.run_with_cadence(&request(CheckRunMode::Poll, false, 9_000), &runner);
    assert_eq!(polled.len(), 9);
    assert_eq!(cache.last_static_run_ms, Some(9_000));
    assert_eq!(runner.count_calls("id -nG cacheuser"), 1);
}

#[test]
fn cache_cadence_classifies_runtime_checks_as_dynamic() {
    assert_eq!(check_cadence("incus_daemon"), CheckCadence::Dynamic);
    assert_eq!(check_cadence("pool_capacity"), CheckCadence::Dynamic);
    assert_eq!(check_cadence("groups"), CheckCadence::Static);
    assert_eq!(check_cadence("workspace_subvol_rm"), CheckCadence::Static);
    assert_eq!(check_cadence("unknown_check"), CheckCadence::Static);

    let cache = HealthCheckCache::new();
    assert!(cache.get("groups").is_none());
    assert_eq!(cache.last_static_run_ms, None);
}

// ---------------------------------------------------------------------------
// Watchdog
// ---------------------------------------------------------------------------

#[test]
fn watchdog_transitions_notify_once_and_rearm_through_hysteresis() {
    // (percent, previous level, expected level, expected notification)
    let stages = [
        (89, 0, 0, false),
        (91, 0, 1, true),
        (92, 1, 1, false),
        (98, 1, 2, true),
        (96, 2, 2, false),
        (91, 2, 1, false),
        (86, 1, 1, false),
        (84, 1, 0, false),
        (89, 0, 0, false),
    ];
    for (percent, previous, level, notify) in stages {
        let decision = evaluate_watchdog(percent, previous, 90, 97, false);
        assert_eq!(decision.new_level, level, "percent {percent}");
        assert_eq!(decision.should_notify, notify, "percent {percent}");
        assert!(!decision.should_auto_stop, "auto-stop disabled");
    }
}

#[test]
fn watchdog_clamps_thresholds_and_previous_levels() {
    // warn below 50 clamps up to 50, critical below warn+1 clamps to 51.
    let decision = evaluate_watchdog(50, 0, 10, 20, false);
    assert_eq!(decision.new_level, 1);
    assert!(decision.should_notify);

    // critical above 100 clamps down to 100, so 99 never reaches level 2.
    assert_eq!(evaluate_watchdog(99, 0, 90, 500, false).new_level, 1);
    assert_eq!(evaluate_watchdog(100, 0, 90, 500, false).new_level, 2);

    // An out-of-range previous level is clamped before the hysteresis checks.
    let clamped_previous = evaluate_watchdog(96, 7, 90, 97, true);
    assert_eq!(clamped_previous.new_level, 2);
    assert!(!clamped_previous.should_notify);
    assert!(clamped_previous.should_auto_stop);

    let negative_previous = evaluate_watchdog(89, -3, 90, 97, false);
    assert_eq!(negative_previous.new_level, 0);
    assert!(!negative_previous.should_notify);
}

#[test]
fn watchdog_auto_stop_targets_one_running_environment_per_batch() {
    let envs = vec![watchdog_env("alpha", 98, 0), watchdog_env("beta", 99, 0)];
    let batch = evaluate_all_watchdogs(&envs, 90, 97, 95, 92, false);

    assert_eq!(batch.auto_stop_target, "alpha");
    assert!(batch.auto_stop_script.contains("incus stop 'alpha'"));
    assert_eq!(batch.notifications.len(), 2);
    assert!(batch.notifications[0].auto_stopping);
    assert!(
        !batch.notifications[1].auto_stopping,
        "only the first critical environment is auto-stopped"
    );
    assert!(batch
        .notifications
        .iter()
        .all(|n| n.kind == WatchdogNotifyKind::DiskCritical && n.critical));
    assert!(batch.envs.iter().all(|e| e.new_disk_level == 2));
}

#[test]
fn watchdog_auto_stop_is_blocked_while_busy_or_excluded() {
    let envs = vec![watchdog_env("alpha", 98, 0), watchdog_env("beta", 99, 0)];
    let busy = evaluate_all_watchdogs(&envs, 90, 97, 95, 92, true);
    assert!(busy.auto_stop_target.is_empty());
    assert!(busy.auto_stop_script.is_empty());
    assert!(busy.notifications.iter().all(|n| !n.auto_stopping));

    // A stopped environment without auto-stop, and a running environment with
    // the policy disabled, are both excluded from auto-stop.
    let mut stopped = watchdog_env("halted", 99, 0);
    stopped.running = false;
    let mut opted_out = watchdog_env("opted-out", 99, 0);
    opted_out.auto_stop_on_critical = false;
    let batch = evaluate_all_watchdogs(&[stopped, opted_out], 90, 97, 95, 92, false);
    assert!(batch.auto_stop_target.is_empty());
    assert!(batch.notifications.iter().all(|n| !n.auto_stopping));
    assert_eq!(batch.notifications.len(), 2, "disk alerts still surface");
}

#[test]
fn watchdog_cpu_and_ram_streaks_notify_only_after_three_samples() {
    let mut env = watchdog_env("alpha", 10, 0);
    env.cpu_percent = 96;
    env.memory_percent = 93;

    let first = evaluate_all_watchdogs(&[env.clone()], 90, 97, 95, 92, false);
    assert_eq!(first.envs[0].new_cpu_level, 0);
    assert_eq!(first.envs[0].new_cpu_streak, 1);
    assert_eq!(first.envs[0].new_ram_level, 0);
    assert_eq!(first.envs[0].new_ram_streak, 1);
    assert!(first.notifications.is_empty());

    env.prev_cpu_streak = 1;
    env.prev_ram_streak = 1;
    let second = evaluate_all_watchdogs(&[env.clone()], 90, 97, 95, 92, false);
    assert_eq!(second.envs[0].new_cpu_streak, 2);
    assert_eq!(second.envs[0].new_ram_streak, 2);
    assert!(second.notifications.is_empty());

    env.prev_cpu_streak = 2;
    env.prev_ram_streak = 2;
    let third = evaluate_all_watchdogs(&[env.clone()], 90, 97, 95, 92, false);
    assert_eq!(third.envs[0].new_cpu_level, 1);
    assert_eq!(third.envs[0].new_cpu_streak, 3);
    assert_eq!(third.envs[0].new_ram_level, 1);
    assert_eq!(third.envs[0].new_ram_streak, 3);
    let kinds: Vec<WatchdogNotifyKind> = third.notifications.iter().map(|n| n.kind).collect();
    assert_eq!(
        kinds,
        vec![WatchdogNotifyKind::CpuHigh, WatchdogNotifyKind::RamHigh]
    );
    assert!(third.notifications.iter().all(|n| !n.critical));
    assert!(third.notifications[0].disk_usage.is_empty());

    // Sustained pressure does not notify again.
    env.prev_cpu_level = 1;
    env.prev_cpu_streak = 3;
    env.prev_ram_level = 1;
    env.prev_ram_streak = 3;
    let fourth = evaluate_all_watchdogs(&[env.clone()], 90, 97, 95, 92, false);
    assert_eq!(fourth.envs[0].new_cpu_streak, 4);
    assert!(fourth.notifications.is_empty());

    // Dropping below warn-10 clears both the level and the streak.
    env.cpu_percent = 84;
    env.memory_percent = 81;
    let cooled = evaluate_all_watchdogs(&[env], 90, 97, 95, 92, false);
    assert_eq!(cooled.envs[0].new_cpu_level, 0);
    assert_eq!(cooled.envs[0].new_cpu_streak, 0);
    assert_eq!(cooled.envs[0].new_ram_level, 0);
    assert_eq!(cooled.envs[0].new_ram_streak, 0);
}

#[test]
fn watchdog_stopped_environment_resets_cpu_and_ram_streaks() {
    let mut env = watchdog_env("halted", 10, 0);
    env.running = false;
    env.cpu_percent = 99;
    env.memory_percent = 99;
    env.prev_cpu_level = 1;
    env.prev_cpu_streak = 4;
    env.prev_ram_level = 1;
    env.prev_ram_streak = 4;

    let batch = evaluate_all_watchdogs(&[env], 90, 97, 95, 92, false);
    assert_eq!(batch.envs[0].new_cpu_level, 0);
    assert_eq!(batch.envs[0].new_cpu_streak, 0);
    assert_eq!(batch.envs[0].new_ram_level, 0);
    assert_eq!(batch.envs[0].new_ram_streak, 0);
    assert!(batch.notifications.is_empty());
}

#[test]
fn watchdog_tracks_disk_alert_level_changes_for_the_ui() {
    let mut env = watchdog_env("alpha", 98, 0);
    let batch = evaluate_all_watchdogs(&[env.clone()], 90, 97, 95, 92, false);
    assert_eq!(batch.envs[0].new_disk_level, 2);
    assert!(batch.envs[0].disk_alert_level_changed);

    env.disk_alert_level = 2;
    let batch = evaluate_all_watchdogs(&[env], 90, 97, 95, 92, false);
    assert!(!batch.envs[0].disk_alert_level_changed);
}

#[test]
fn watchdog_auto_stop_script_quotes_hostile_names() {
    let script = watchdog_auto_stop_script("prod'; rm -rf / #");
    assert!(script.contains("incus stop 'prod'\\''; rm -rf / #' --timeout=15"));
    assert!(script.contains("|| incus stop 'prod'\\''; rm -rf / #' --force"));
    assert!(script.contains("@@STAGE:50"));
    assert!(script.contains("@@STAGE:100"));
}

fn watchdog_env(name: &str, disk_percent: i32, prev_disk_level: i32) -> WatchdogEnvInput {
    WatchdogEnvInput {
        name: name.to_string(),
        running: true,
        disk_percent,
        disk_usage: format!("{disk_percent} GiB"),
        disk_limit: "100 GiB".to_string(),
        disk_alert_level: prev_disk_level,
        auto_stop_on_critical: true,
        cpu_percent: 5,
        memory_percent: 5,
        prev_disk_level,
        prev_cpu_level: 0,
        prev_cpu_streak: 0,
        prev_ram_level: 0,
        prev_ram_streak: 0,
    }
}

// ---------------------------------------------------------------------------
// Idle policy
// ---------------------------------------------------------------------------

#[test]
fn idle_override_parser_normalizes_case_and_ranges() {
    for inherit in ["", "   ", "inherit", " Inherit ", "default", "DEFAULT"] {
        let parsed = parse_idle_stop_override(inherit);
        assert_eq!(parsed.mode, IdleStopMode::Inherit, "{inherit:?}");
        assert_eq!(parsed.minutes, 0);
    }
    for off in ["off", " OFF ", "false", "0", " 0 "] {
        assert_eq!(
            parse_idle_stop_override(off).mode,
            IdleStopMode::Off,
            "{off:?}"
        );
    }
    for (raw, minutes) in [("1", 1), (" 30 ", 30), ("30\n", 30), ("1440", 1440)] {
        let parsed = parse_idle_stop_override(raw);
        assert_eq!(parsed.mode, IdleStopMode::Minutes, "{raw:?}");
        assert_eq!(parsed.minutes, minutes, "{raw:?}");
    }
    for invalid in ["1441", "-5", "1.5", "12abc", "true", "yes"] {
        assert_eq!(
            parse_idle_stop_override(invalid).mode,
            IdleStopMode::Inherit,
            "{invalid:?}"
        );
    }
}

#[test]
fn idle_effective_minutes_prefers_the_override_and_clamps() {
    let inherit = parse_idle_stop_override("inherit");
    let off = parse_idle_stop_override("off");
    let fifteen = parse_idle_stop_override("15");

    assert_eq!(effective_idle_stop_minutes(0, &inherit), 0);
    assert_eq!(effective_idle_stop_minutes(-30, &inherit), 0);
    assert_eq!(effective_idle_stop_minutes(90, &inherit), 90);
    assert_eq!(effective_idle_stop_minutes(5_000, &inherit), 1440);
    assert_eq!(effective_idle_stop_minutes(60, &off), 0);
    assert_eq!(effective_idle_stop_minutes(0, &fifteen), 15);
    assert_eq!(effective_idle_stop_minutes(60, &fifteen), 15);

    let too_large = IdleStopOverride {
        mode: IdleStopMode::Minutes,
        minutes: 2_000,
    };
    assert_eq!(effective_idle_stop_minutes(60, &too_large), 1440);
    let negative = IdleStopOverride {
        mode: IdleStopMode::Minutes,
        minutes: -5,
    };
    assert_eq!(effective_idle_stop_minutes(60, &negative), 1);
}

#[test]
fn idle_decision_reports_the_first_blocking_reason() {
    let mut input = idle_input(15);
    input.running = false;
    input.is_template = true;
    assert_eq!(evaluate_idle_decision(&input).blocked_reason, "stopped");

    let mut input = idle_input(15);
    input.is_template = true;
    assert_eq!(evaluate_idle_decision(&input).blocked_reason, "template");

    assert_eq!(
        evaluate_idle_decision(&idle_input(0)).blocked_reason,
        "disabled"
    );

    let mut input = idle_input(15);
    input.busy_on_this_env = true;
    assert_eq!(evaluate_idle_decision(&input).blocked_reason, "busy");

    let mut input = idle_input(15);
    input.has_active_exec_session = true;
    assert_eq!(
        evaluate_idle_decision(&input).blocked_reason,
        "exec-session"
    );

    let mut input = idle_input(15);
    input.port_forward_count = 2;
    assert_eq!(
        evaluate_idle_decision(&input).blocked_reason,
        "port-forwards"
    );
    input.ignore_port_forwards = true;
    assert!(evaluate_idle_decision(&input).eligible);
}

#[test]
fn idle_decision_without_samples_is_eligible_but_never_stops() {
    let input = IdleDecisionInput {
        running: true,
        threshold_minutes: 15,
        now_ms: 600_000,
        ..Default::default()
    };
    let result = evaluate_idle_decision(&input);
    assert!(result.eligible);
    assert_eq!(result.idle_duration_ms, 0);
    assert!(!result.should_warn_one_min);
    assert!(!result.should_stop_now);
}

#[test]
fn idle_decision_uses_half_the_window_for_one_minute_thresholds() {
    let mut input = idle_input(1);
    input.samples = vec![IdleCpuSample {
        timestamp_ms: 0,
        cpu_percent: 0,
    }];

    input.now_ms = 29_999;
    let early = evaluate_idle_decision(&input);
    assert!(!early.should_warn_one_min && !early.should_stop_now);

    input.now_ms = 30_000;
    let warn = evaluate_idle_decision(&input);
    assert!(warn.should_warn_one_min && !warn.should_stop_now);

    input.now_ms = 60_000;
    let stop = evaluate_idle_decision(&input);
    assert!(!stop.should_warn_one_min && stop.should_stop_now);
}

#[test]
fn idle_decision_warns_one_minute_before_longer_thresholds() {
    let mut input = idle_input(2);
    input.samples = vec![IdleCpuSample {
        timestamp_ms: 0,
        cpu_percent: 1,
    }];

    input.now_ms = 59_999;
    assert!(!evaluate_idle_decision(&input).should_warn_one_min);

    input.now_ms = 60_000;
    assert!(evaluate_idle_decision(&input).should_warn_one_min);

    input.warning_already_sent = true;
    let sent = evaluate_idle_decision(&input);
    assert!(!sent.should_warn_one_min);
    assert!(!sent.should_stop_now);
}

#[test]
fn idle_decision_resets_the_window_after_a_cpu_spike() {
    let mut input = idle_input(15);
    input.samples = vec![
        IdleCpuSample {
            timestamp_ms: 0,
            cpu_percent: 1,
        },
        IdleCpuSample {
            timestamp_ms: 5 * 60_000,
            cpu_percent: 1,
        },
        IdleCpuSample {
            timestamp_ms: 10 * 60_000,
            cpu_percent: 8,
        },
        IdleCpuSample {
            timestamp_ms: 11 * 60_000,
            cpu_percent: 1,
        },
        IdleCpuSample {
            timestamp_ms: 14 * 60_000,
            cpu_percent: 1,
        },
    ];
    input.now_ms = 14 * 60_000;

    let result = evaluate_idle_decision(&input);
    assert!(result.eligible);
    assert_eq!(result.idle_duration_ms, 3 * 60_000);
    assert!(!result.should_stop_now);

    // A spike in the newest sample leaves no calm window at all.
    input.samples.push(IdleCpuSample {
        timestamp_ms: 15 * 60_000,
        cpu_percent: 4,
    });
    input.now_ms = 15 * 60_000;
    let spiking = evaluate_idle_decision(&input);
    assert!(spiking.eligible);
    assert_eq!(spiking.blocked_reason, "cpu-spike");
    assert_eq!(spiking.idle_duration_ms, 0);
}

#[test]
fn idle_decision_falls_back_to_the_last_sample_timestamp() {
    let mut input = idle_input(15);
    input.now_ms = 0;
    input.samples = vec![
        IdleCpuSample {
            timestamp_ms: 0,
            cpu_percent: 0,
        },
        IdleCpuSample {
            timestamp_ms: 10 * 60_000,
            cpu_percent: 0,
        },
    ];
    let result = evaluate_idle_decision(&input);
    assert_eq!(result.idle_duration_ms, 10 * 60_000);
    assert!(!result.should_warn_one_min);

    input.samples = vec![IdleCpuSample {
        timestamp_ms: 60_000,
        cpu_percent: 0,
    }];
    input.now_ms = 1_000;
    assert_eq!(evaluate_idle_decision(&input).idle_duration_ms, 0);
}

#[test]
fn idle_decision_clamps_negative_sample_percentages() {
    let mut input = idle_input(15);
    input.samples = vec![
        IdleCpuSample {
            timestamp_ms: 0,
            cpu_percent: -5,
        },
        IdleCpuSample {
            timestamp_ms: 60_000,
            cpu_percent: -2,
        },
    ];
    input.now_ms = 60_000;

    let result = evaluate_idle_decision(&input);
    assert!(result.eligible);
    assert_eq!(result.average_cpu_percent, 0.0);
    assert_eq!(result.idle_duration_ms, 60_000);
}

#[test]
fn idle_policy_scripts_store_normalized_values_with_quoting() {
    let auto = set_environment_auto_stop_script("box'1", true);
    assert!(auto.contains("incus config set 'box'\\''1' user.aibox.autostop=true;"));
    assert!(auto.contains("@@STAGE:50"));
    assert!(auto.contains("@@STAGE:100"));
    assert!(set_environment_auto_stop_script("box", false).contains("user.aibox.autostop=false"));

    let thirty = set_environment_idle_stop_script("box", " 30 ", false);
    assert!(thirty.contains("user.aibox.idlestop='30' user.aibox.idlestop_ports=false"));
    assert!(set_environment_idle_stop_script("box", "0", true)
        .contains("user.aibox.idlestop='off' user.aibox.idlestop_ports=true"));
    assert!(set_environment_idle_stop_script("box", "1441", false)
        .contains("user.aibox.idlestop='inherit'"));
    assert!(set_environment_idle_stop_script("box", "bogus", false)
        .contains("user.aibox.idlestop='inherit'"));
}

fn idle_input(threshold_minutes: i32) -> IdleDecisionInput {
    IdleDecisionInput {
        running: true,
        threshold_minutes,
        now_ms: 15 * 60_000,
        samples: vec![
            IdleCpuSample {
                timestamp_ms: 0,
                cpu_percent: 1,
            },
            IdleCpuSample {
                timestamp_ms: 15 * 60_000,
                cpu_percent: 0,
            },
        ],
        ..Default::default()
    }
}

// ---------------------------------------------------------------------------
// Pool math
// ---------------------------------------------------------------------------

#[test]
fn pool_overcommit_warning_uses_the_exact_capacity_boundary() {
    let pool = pool_info(50);

    // Exactly at capacity is not overcommitted.
    assert_eq!(
        evaluate_pool_overcommit_warning(&pool, 40 * GIB, 60 * GIB, 0),
        ""
    );
    let over = evaluate_pool_overcommit_warning(&pool, 40 * GIB, 60 * GIB + 1, 3);
    assert!(
        over.contains("Total allocated quotas (100.0 GiB) will exceed pool capacity (100.0 GiB).")
    );
    assert!(over.contains("3 environment(s) have no disk quota."));

    // Negative or zero requests cannot invent capacity pressure.
    assert_eq!(
        evaluate_pool_overcommit_warning(&pool, 40 * GIB, -10 * GIB, 0),
        ""
    );
    assert_eq!(
        evaluate_pool_overcommit_warning(&pool, -50 * GIB, 10 * GIB, 0),
        ""
    );
    assert_eq!(evaluate_pool_overcommit_warning(&pool, 0, 0, 2), "");

    // Saturating arithmetic must not panic on hostile counters.
    let saturated = evaluate_pool_overcommit_warning(&pool, i64::MAX, i64::MAX, 0);
    assert!(saturated.contains("will exceed pool capacity"));

    // Invalid or empty pools produce no warning at all.
    assert_eq!(
        evaluate_pool_overcommit_warning(&StoragePoolInfo::default(), 0, GIB, 0),
        ""
    );
    let zero_total = StoragePoolInfo {
        valid: true,
        total_bytes: 0,
        ..Default::default()
    };
    assert_eq!(evaluate_pool_overcommit_warning(&zero_total, 0, GIB, 0), "");
}

#[test]
fn pool_overcommit_warning_reports_high_usage_and_unbounded_quotas() {
    let high = pool_info(86);
    let warning = evaluate_pool_overcommit_warning(&high, 0, GIB, 1);
    assert!(warning.contains("Pool 'default' is 86% full (86.0 GiB / 100.0 GiB)."));
    assert!(warning.contains("1 environment(s) have no disk quota."));

    let boundary = pool_info(85);
    assert_eq!(evaluate_pool_overcommit_warning(&boundary, 0, GIB, 0), "");

    let both = evaluate_pool_overcommit_warning(&high, 20 * GIB, 90 * GIB, 0);
    assert!(both.contains("is 86% full"));
    assert!(both.contains("will exceed pool capacity"));
}

#[test]
fn pool_warnings_for_create_and_edit_reuse_the_overcommit_math() {
    let pool = pool_info(50);
    assert_eq!(pool_warning_for_create(&pool, 40 * GIB, 0, "bogus"), "");
    assert_eq!(pool_warning_for_create(&pool, 40 * GIB, 0, "60GiB"), "");
    assert!(!pool_warning_for_create(&pool, 41 * GIB, 0, "60GiB").is_empty());
    assert_eq!(
        pool_warning_for_create(&StoragePoolInfo::default(), 0, 0, "60GiB"),
        ""
    );

    let list_json = r#"[
        {"name":"env-a","expanded_devices":{"root":{"pool":"default","size":"20GiB"}}},
        {"name":"env-b","expanded_devices":{"root":{"pool":"default","size":"15GiB"}}},
        {"name":"env-c","expanded_devices":{"root":{"pool":"default"}}}
    ]"#;
    // Others hold 15 GiB; 86 GiB reaches 101 GiB with one unbounded environment.
    let edited = pool_warning_for_quota_edit(&pool, list_json, &[], "env-a", "86GiB");
    assert!(edited.contains("will exceed pool capacity"));
    assert!(edited.contains("1 environment(s)"));
    // Excluding env-a leaves room for 85 GiB but not 86 GiB.
    assert_eq!(
        pool_warning_for_quota_edit(&pool, list_json, &[], "env-a", "85GiB"),
        ""
    );

    // Without a cached list, the fallback quota table is used and the edited
    // environment is excluded from the other-allocation total.
    let fallback = vec![("env-a".to_string(), 20 * GIB), ("env-b".to_string(), 0)];
    assert_eq!(
        pool_warning_for_quota_edit(&pool, "", &fallback, "env-a", "80GiB"),
        ""
    );
    let fallback_warning = pool_warning_for_quota_edit(&pool, "", &fallback, "env-a", "101GiB");
    assert!(fallback_warning.contains("will exceed pool capacity"));
    assert!(fallback_warning.contains("1 environment(s)"));
    assert_eq!(
        pool_warning_for_quota_edit(
            &StoragePoolInfo::default(),
            "",
            &fallback,
            "env-a",
            "101GiB"
        ),
        ""
    );
}

#[test]
fn pool_storage_info_parser_clamps_usage_above_total() {
    let info = parse_incus_storage_info(
        "info:\n  driver: btrfs\n  name: default\n  space used: 200GiB\n  total space: 100GiB\n",
    );
    assert!(info.valid);
    assert_eq!(info.used_bytes, 200 * GIB);
    assert_eq!(info.total_bytes, 100 * GIB);
    assert_eq!(info.used_percent, 100);

    let empty = parse_incus_storage_info("   \n");
    assert!(!empty.valid);
    assert_eq!(empty.name, "default");

    let array_json = parse_incus_storage_info(r#"[{"name":"default"}]"#);
    assert!(!array_json.valid);
}

#[test]
fn pool_storage_info_parser_ignores_the_used_by_block_and_uppercase_keys() {
    let info = parse_incus_storage_info(
        "info:\n  DRIVER: btrfs\n  name: default\n  SPACE USED: \"10\"\n  total space: \"100\"\nused by:\n  instances:\n    - box\n  space used: \"999\"\n",
    );
    assert!(info.valid);
    assert_eq!(info.driver, "btrfs");
    assert_eq!(info.used_bytes, 10);
    assert_eq!(info.total_bytes, 100);
    assert_eq!(info.used_percent, 10);
}

#[test]
fn pool_quota_sum_handles_malformed_and_overflowing_json() {
    assert_eq!(
        sum_root_disk_quotas_bytes("not json", "", "default"),
        (0, 0)
    );
    assert_eq!(sum_root_disk_quotas_bytes("{}", "", "default"), (0, 0));
    assert_eq!(
        sum_root_disk_quotas_bytes(r#"[1,"x",null,{"name":""}]"#, "", "default"),
        (0, 0)
    );

    // A quota above the 64 TiB cap is invalid input, so it counts as unbounded
    // instead of contributing an absurd total.
    let over_cap = r#"[
        {"name":"a","expanded_devices":{"root":{"pool":"default","size":"999999999999TiB"}}},
        {"name":"b","expanded_devices":{"root":{"pool":"default","size":"999999999999TiB"}}}
    ]"#;
    assert_eq!(sum_root_disk_quotas_bytes(over_cap, "", "default"), (0, 2));

    // Appending valid 64 TiB quotas still saturates instead of panicking.
    let mut saturated = String::from("[");
    for i in 0..131_072 {
        if i > 0 {
            saturated.push(',');
        }
        saturated.push_str(&format!(
            r#"{{"name":"e{i}","expanded_devices":{{"root":{{"pool":"default","size":"64TiB"}}}}}}"#
        ));
    }
    saturated.push(']');
    assert_eq!(
        sum_root_disk_quotas_bytes(&saturated, "", "default"),
        (i64::MAX, 0),
        "quota totals saturate instead of panicking"
    );

    let mixed = r#"[
        {"name":"quota","expanded_devices":{"root":{"pool":"default","size":"20GiB"}}},
        {"name":"unbounded","expanded_devices":{"root":{"pool":"default","size":"many"}}},
        {"name":"other-pool","expanded_devices":{"root":{"pool":"ssd2","size":"40GiB"}}},
        {"name":"no-pool","expanded_devices":{"root":{"size":"5GiB"}}}
    ]"#;
    assert_eq!(
        sum_root_disk_quotas_bytes(mixed, "", "default"),
        (25 * GIB, 1)
    );
    assert_eq!(
        sum_root_disk_quotas_bytes(mixed, "quota", "default"),
        (5 * GIB, 1)
    );
}

#[test]
fn pool_value_reports_alert_levels_and_formatted_text() {
    let healthy = pool_info(50);
    let value = healthy.to_value(60 * GIB, 2);
    assert_eq!(value["alertLevel"].as_i64(), Some(0));
    assert_eq!(value["overcommitted"].as_bool(), Some(false));
    assert_eq!(value["usedText"].as_str(), Some("50.0 GiB"));
    assert_eq!(value["totalText"].as_str(), Some("100.0 GiB"));
    assert_eq!(value["allocatedText"].as_str(), Some("60.0 GiB"));
    assert_eq!(value["unboundedCount"].as_i64(), Some(2));

    let warning = pool_info(86);
    assert_eq!(
        warning.to_value(10 * GIB, 0)["alertLevel"].as_i64(),
        Some(1)
    );
    let overcommitted = pool_info(50);
    let value = overcommitted.to_value(101 * GIB, 0);
    assert_eq!(value["overcommitted"].as_bool(), Some(true));
    assert_eq!(value["alertLevel"].as_i64(), Some(1));

    let critical = pool_info(96);
    assert_eq!(critical.to_value(0, 0)["alertLevel"].as_i64(), Some(2));

    let invalid = StoragePoolInfo {
        total_bytes: 100 * GIB,
        used_bytes: 50 * GIB,
        ..Default::default()
    };
    let value = invalid.to_value(0, 0);
    assert_eq!(value["alertLevel"].as_i64(), Some(0));
    assert_eq!(value["usedText"].as_str(), Some(""));
    let json = invalid.to_json(0, 0);
    assert!(serde_json::from_str::<serde_json::Value>(&json).is_ok());
}
