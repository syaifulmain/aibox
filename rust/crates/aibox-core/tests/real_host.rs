//! Opt-in integration tests against a real Incus host.
//!
//! Every test is `#[ignore]`d and does nothing until `AIBOX_REAL_HOST=1` is
//! set. The suite only launches a cached local image (never downloads one),
//! names every object with a unique `aibox-it-<pid>-<nanos>-<counter>` prefix,
//! and writes only inside a dedicated scratch directory. `RealHostGuard`
//! removes every registered object on success, failure, or skip, and
//! `bin/integration` sweeps leftovers by prefix even if a test aborts before
//! its guard can run. Nothing here touches an environment, pool, snapshot,
//! workspace, or ACL that the suite did not create.

use std::env;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;

const OPT_IN_ENV: &str = "AIBOX_REAL_HOST";
const STATE_DIR_ENV: &str = "AIBOX_INTEGRATION_DIR";
const NAME_PREFIX: &str = "aibox-it-";
const SKIP_MARKER: &str = "SKIP: ";
const COMMAND_TIMEOUT: Duration = Duration::from_secs(180);
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const STATE_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(200);

static NAME_COUNTER: AtomicU64 = AtomicU64::new(0);
static CAPABILITIES: OnceLock<Option<Capabilities>> = OnceLock::new();

/// Read-only observations of the host. Missing pieces turn into clean skips.
struct Capabilities {
    image_alias: String,
    storage_driver: String,
    has_kvm: bool,
    has_dri: bool,
    has_ai_gui_profile: bool,
    has_dbus: bool,
    has_systemd_user: bool,
}

fn is_opted_in() -> bool {
    env::var(OPT_IN_ENV).as_deref() == Ok("1")
}

fn run_command(program: &str, args: &[&str], timeout: Duration) -> Result<Output, String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("spawn {program}: {err}"))?;
    // Drain both pipes while the process runs: `tar -tzf` on an image archive
    // can emit far more than a pipe buffer, which would deadlock a runner that
    // waits for exit before reading stdout.
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let stdout_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(pipe) = stdout_pipe.as_mut() {
            let _ = pipe.read_to_end(&mut bytes);
        }
        bytes
    });
    let stderr_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(pipe) = stderr_pipe.as_mut() {
            let _ = pipe.read_to_end(&mut bytes);
        }
        bytes
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_reader.join();
                let _ = stderr_reader.join();
                return Err(format!("{program} {args:?} exceeded {timeout:?}"));
            }
            Ok(None) => std::thread::sleep(POLL_INTERVAL),
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_reader.join();
                let _ = stderr_reader.join();
                return Err(format!("wait for {program}: {err}"));
            }
        }
    };
    Ok(Output {
        status,
        stdout: stdout_reader.join().unwrap_or_default(),
        stderr: stderr_reader.join().unwrap_or_default(),
    })
}

fn probe(program: &str, args: &[&str]) -> Option<String> {
    let output = run_command(program, args, PROBE_TIMEOUT).ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn incus(args: &[&str]) -> Result<String, String> {
    let output = run_command("incus", args, COMMAND_TIMEOUT)?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).trim().to_string());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let detail = if stderr.is_empty() {
        "no error output".to_string()
    } else {
        stderr
    };
    Err(format!("incus {} failed: {detail}", args.join(" ")))
}

fn local_container_alias(json_text: &str) -> String {
    let Ok(rows) = serde_json::from_str::<Vec<Value>>(json_text) else {
        return String::new();
    };
    let aliases: Vec<&str> = rows
        .iter()
        .filter(|row| row["type"].as_str() == Some("container"))
        .filter_map(|row| row["aliases"].as_array())
        .flatten()
        .filter_map(|alias| alias["name"].as_str())
        .collect();
    aliases
        .iter()
        .copied()
        .find(|name| name.starts_with("aibox-"))
        .or_else(|| aliases.first().copied())
        .unwrap_or_default()
        .to_string()
}

fn detect_capabilities() -> Option<Capabilities> {
    probe("incus", &["info"])?;
    let storage = probe("incus", &["storage", "show", "default"]).unwrap_or_default();
    let storage_driver = storage
        .lines()
        .find_map(|line| line.strip_prefix("driver: "))
        .unwrap_or("unknown")
        .to_string();
    let images = probe("incus", &["image", "list", "--format=json"]).unwrap_or_default();
    let has_dri = fs::read_dir("/dev/dri").is_ok_and(|entries| {
        entries
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().starts_with("renderD"))
    });
    Some(Capabilities {
        image_alias: local_container_alias(&images),
        storage_driver,
        has_kvm: Path::new("/dev/kvm").exists(),
        has_dri,
        has_ai_gui_profile: probe("incus", &["profile", "show", "ai-gui"]).is_some(),
        has_dbus: env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some_and(|value| !value.is_empty()),
        has_systemd_user: probe("systemctl", &["--user", "is-system-running"]).is_some(),
    })
}

fn capabilities() -> Option<&'static Capabilities> {
    CAPABILITIES.get_or_init(detect_capabilities).as_ref()
}

fn skip(reason: impl std::fmt::Display) -> String {
    format!("{SKIP_MARKER}{reason}")
}

fn ensure(condition: bool, message: impl std::fmt::Display) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(message.to_string())
    }
}

fn needs_image(caps: &Capabilities) -> Option<String> {
    if caps.image_alias.is_empty() {
        Some("no cached container image (downloading is not allowed)".to_string())
    } else {
        None
    }
}

/// Only names minted by this suite may ever be deleted.
fn is_test_name(prefix: &str, name: &str) -> bool {
    let Some(suffix) = name.strip_prefix(prefix) else {
        return false;
    };
    let Some(label) = suffix.strip_prefix('-') else {
        return false;
    };
    !label.is_empty()
        && label
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn is_not_found(err: &str) -> bool {
    err.to_ascii_lowercase().contains("not found")
}

fn delete_instance(name: &str) -> Result<(), String> {
    match incus(&["delete", name, "--force"]) {
        Ok(_) => Ok(()),
        Err(err) if is_not_found(&err) => Ok(()),
        Err(err) => Err(err),
    }
}

fn delete_snapshot(instance: &str, snapshot: &str) -> Result<(), String> {
    match incus(&["snapshot", "delete", instance, snapshot]) {
        Ok(_) => Ok(()),
        Err(err) if is_not_found(&err) => Ok(()),
        Err(err) => Err(err),
    }
}

fn delete_acl(name: &str) -> Result<(), String> {
    match incus(&["network", "acl", "delete", name]) {
        Ok(_) => Ok(()),
        Err(err) if is_not_found(&err) => Ok(()),
        Err(err) => Err(err),
    }
}

struct RealHostGuard {
    prefix: String,
    scratch: PathBuf,
    marker: PathBuf,
    instances: Vec<String>,
    snapshots: Vec<(String, String)>,
    acls: Vec<String>,
}

impl RealHostGuard {
    fn acquire() -> Option<Self> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let counter = NAME_COUNTER.fetch_add(1, Ordering::Relaxed);
        let prefix = format!("{NAME_PREFIX}{}-{nanos}-{counter}", std::process::id());
        let state_dir = match env::var_os(STATE_DIR_ENV) {
            Some(dir) => PathBuf::from(dir),
            None => {
                env::temp_dir().join(format!("aibox-integration-direct-{}", std::process::id()))
            }
        };
        let marker_dir = state_dir.join("prefixes");
        if fs::create_dir_all(&marker_dir).is_err() {
            println!(
                "[real-host] SKIP: cannot create marker directory {}",
                marker_dir.display()
            );
            return None;
        }
        let marker = marker_dir.join(&prefix);
        if fs::write(&marker, b"").is_err() {
            println!("[real-host] SKIP: cannot write marker {}", marker.display());
            return None;
        }
        let scratch = state_dir.join(&prefix);
        if fs::create_dir_all(&scratch).is_err() {
            let _ = fs::remove_file(&marker);
            println!(
                "[real-host] SKIP: cannot create scratch {}",
                scratch.display()
            );
            return None;
        }
        Some(Self {
            prefix,
            scratch,
            marker,
            instances: Vec::new(),
            snapshots: Vec::new(),
            acls: Vec::new(),
        })
    }

    fn name(&self, label: &str) -> String {
        format!("{}-{}", self.prefix, label)
    }

    fn register_instance(&mut self, name: &str) -> Result<(), String> {
        ensure(
            is_test_name(&self.prefix, name),
            format!("refusing to track foreign instance {name:?}"),
        )?;
        self.instances.push(name.to_string());
        Ok(())
    }

    fn register_snapshot(&mut self, instance: &str, snapshot: &str) -> Result<(), String> {
        ensure(
            is_test_name(&self.prefix, instance) && is_test_name(&self.prefix, snapshot),
            format!("refusing to track foreign snapshot {instance}/{snapshot}"),
        )?;
        self.snapshots
            .push((instance.to_string(), snapshot.to_string()));
        Ok(())
    }

    fn register_acl(&mut self, name: &str) -> Result<(), String> {
        ensure(
            is_test_name(&self.prefix, name),
            format!("refusing to track foreign ACL {name:?}"),
        )?;
        self.acls.push(name.to_string());
        Ok(())
    }

    fn forget_instance(&mut self, name: &str) {
        self.instances.retain(|item| item != name);
    }

    fn forget_snapshot(&mut self, instance: &str, snapshot: &str) {
        self.snapshots
            .retain(|item| item.0 != instance || item.1 != snapshot);
    }

    fn forget_acl(&mut self, name: &str) {
        self.acls.retain(|item| item != name);
    }

    /// Best-effort removal of every tracked object. Returns false when
    /// something survived, so the runner can sweep it from the marker.
    fn cleanup(&mut self) -> bool {
        let mut is_clean = true;
        for (instance, snapshot) in self.snapshots.drain(..).rev() {
            if let Err(err) = delete_snapshot(&instance, &snapshot) {
                eprintln!("[real-host] cleanup snapshot {instance}/{snapshot}: {err}");
                is_clean = false;
            }
        }
        for name in self.instances.drain(..).rev() {
            if !is_test_name(&self.prefix, &name) {
                eprintln!("[real-host] refusing to delete foreign instance {name:?}");
                is_clean = false;
                continue;
            }
            if let Err(err) = delete_instance(&name) {
                eprintln!("[real-host] cleanup instance {name}: {err}");
                is_clean = false;
            }
        }
        for name in self.acls.drain(..).rev() {
            if !is_test_name(&self.prefix, &name) {
                eprintln!("[real-host] refusing to delete foreign ACL {name:?}");
                is_clean = false;
                continue;
            }
            if let Err(err) = delete_acl(&name) {
                eprintln!("[real-host] cleanup ACL {name}: {err}");
                is_clean = false;
            }
        }
        if let Err(err) = fs::remove_dir_all(&self.scratch) {
            if self.scratch.exists() {
                // Btrfs subvolumes can be removed with rm -rf by an unprivileged
                // user even when `btrfs subvolume delete` needs CAP_SYS_ADMIN.
                let path = self.scratch.to_string_lossy().to_string();
                let _ = run_command("rm", &["-rf", &path], PROBE_TIMEOUT);
            }
            if self.scratch.exists() {
                eprintln!(
                    "[real-host] cleanup scratch {}: {err}",
                    self.scratch.display()
                );
                is_clean = false;
            }
        }
        if is_clean {
            let _ = fs::remove_file(&self.marker);
        }
        is_clean
    }
}

impl Drop for RealHostGuard {
    fn drop(&mut self) {
        self.cleanup();
    }
}

fn run_real_test<Requirement, Scenario>(label: &str, requirement: Requirement, scenario: Scenario)
where
    Requirement: FnOnce(&Capabilities) -> Option<String>,
    Scenario: FnOnce(&mut RealHostGuard, &Capabilities) -> Result<(), String>,
{
    if !is_opted_in() {
        println!("[real-host] SKIP {label}: set {OPT_IN_ENV}=1 to opt in");
        return;
    }
    let Some(caps) = capabilities() else {
        println!("[real-host] SKIP {label}: Incus daemon is not reachable");
        return;
    };
    if let Some(reason) = requirement(caps) {
        println!("[real-host] SKIP {label}: {reason}");
        return;
    }
    let Some(mut guard) = RealHostGuard::acquire() else {
        return;
    };
    println!("[real-host] RUN {label} (prefix {})", guard.prefix);
    let result = scenario(&mut guard, caps);
    // Always clean up before turning a scenario result into a panic: the
    // release profile aborts on panic, so Drop is only a fallback.
    let is_clean = guard.cleanup();
    match result {
        Ok(()) => {
            assert!(is_clean, "[real-host] {label}: cleanup left objects behind");
            println!("[real-host] PASS {label}");
        }
        Err(err) if err.starts_with(SKIP_MARKER) => {
            assert!(is_clean, "[real-host] {label}: cleanup left objects behind");
            println!("[real-host] SKIP {label}: {}", &err[SKIP_MARKER.len()..]);
        }
        Err(err) => panic!("[real-host] FAIL {label}: {err}"),
    }
}

fn instance_status(name: &str) -> Result<String, String> {
    let listing = incus(&["list", name, "--format=json"])?;
    let rows: Vec<Value> =
        serde_json::from_str(&listing).map_err(|err| format!("parse incus list: {err}"))?;
    rows.first()
        .and_then(|row| row["status"].as_str())
        .map(str::to_string)
        .ok_or_else(|| format!("instance {name} not found in incus list"))
}

fn wait_for_state(name: &str, expected: &str) -> Result<(), String> {
    let deadline = Instant::now() + STATE_TIMEOUT;
    loop {
        match instance_status(name) {
            Ok(status) if status.eq_ignore_ascii_case(expected) => return Ok(()),
            Ok(_) => {}
            Err(err) => return Err(err),
        }
        if Instant::now() >= deadline {
            return Err(format!("instance {name} never reached state {expected}"));
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

fn launch(
    guard: &mut RealHostGuard,
    caps: &Capabilities,
    label: &str,
    profiles: &[&str],
) -> Result<String, String> {
    if caps.image_alias.is_empty() {
        return Err(skip("no cached container image"));
    }
    let name = guard.name(label);
    let mut args = vec!["launch", &caps.image_alias, &name];
    for profile in profiles {
        args.extend_from_slice(&["-p", profile]);
    }
    incus(&args)?;
    guard.register_instance(&name)?;
    wait_for_state(&name, "running")?;
    Ok(name)
}

fn exec_in(instance: &str, script: &str) -> Result<String, String> {
    incus(&["exec", instance, "--", "sh", "-c", script])
}

fn write_file(path: &Path, content: &str) -> Result<(), String> {
    fs::write(path, content).map_err(|err| format!("write {}: {err}", path.display()))
}

fn read_file(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|err| format!("read {}: {err}", path.display()))
}

fn scenario_lifecycle(guard: &mut RealHostGuard, caps: &Capabilities) -> Result<(), String> {
    let name = launch(guard, caps, "lifecycle", &["default"])?;
    let output = exec_in(&name, "printf '%s' lifecycle-ok")?;
    ensure(
        output.trim() == "lifecycle-ok",
        format!("unexpected exec output: {output:?}"),
    )?;
    incus(&["stop", &name])?;
    wait_for_state(&name, "stopped")?;
    incus(&["start", &name])?;
    wait_for_state(&name, "running")?;
    delete_instance(&name)?;
    guard.forget_instance(&name);
    Ok(())
}

fn scenario_workspace(guard: &mut RealHostGuard, caps: &Capabilities) -> Result<(), String> {
    let name = launch(guard, caps, "workspace", &["default"])?;
    let workspace = guard.scratch.join("workspace with spaces");
    fs::create_dir_all(&workspace)
        .map_err(|err| format!("create workspace {}: {err}", workspace.display()))?;
    let workspace_text = workspace.to_string_lossy().to_string();
    // Incus shifts container root onto the host owner; an explicit ACL covers
    // hosts where the subordinate UID cannot write through that mapping.
    let _ = run_command(
        "setfacl",
        &["-m", "u:1000000:rwx", &workspace_text],
        PROBE_TIMEOUT,
    );
    let source = format!("source={workspace_text}");
    incus(&[
        "config",
        "device",
        "add",
        &name,
        "workspace",
        "disk",
        &source,
        "path=/home/workspace",
        "shift=true",
    ])?;
    write_file(&workspace.join("from-host.txt"), "host-to-guest")?;
    let guest_read = exec_in(&name, "cat /home/workspace/from-host.txt")?;
    ensure(
        guest_read.trim() == "host-to-guest",
        format!("guest could not read host file: {guest_read:?}"),
    )?;
    exec_in(
        &name,
        "printf '%s' guest-to-host > /home/workspace/from-guest.txt",
    )?;
    let host_read = read_file(&workspace.join("from-guest.txt"))?;
    ensure(
        host_read == "guest-to-host",
        format!("host could not read guest file: {host_read:?}"),
    )?;
    Ok(())
}

fn scenario_snapshot(guard: &mut RealHostGuard, caps: &Capabilities) -> Result<(), String> {
    let scratch_text = guard.scratch.to_string_lossy().to_string();
    let fs_type = probe("stat", &["-f", "-c", "%T", &scratch_text]).unwrap_or_default();
    ensure(
        fs_type == "btrfs",
        skip(format!("scratch filesystem is {fs_type}, not btrfs")),
    )?;
    let workspace = guard.scratch.join("workspace");
    let workspace_text = workspace.to_string_lossy().to_string();
    if run_command(
        "btrfs",
        &["subvolume", "create", &workspace_text],
        PROBE_TIMEOUT,
    )
    .is_err()
    {
        return Err(skip("cannot create a btrfs subvolume in the scratch dir"));
    }
    let name = launch(guard, caps, "snapshot", &["default"])?;
    let source = format!("source={workspace_text}");
    incus(&[
        "config",
        "device",
        "add",
        &name,
        "workspace",
        "disk",
        &source,
        "path=/home/workspace",
        "shift=true",
    ])?;
    write_file(&workspace.join("notes.txt"), "clean")?;
    let snapshot_dir = guard.scratch.join("snapshots/snap-a");
    fs::create_dir_all(snapshot_dir.parent().unwrap_or(&guard.scratch))
        .map_err(|err| format!("create snapshot parent: {err}"))?;
    let snapshot_text = snapshot_dir.to_string_lossy().to_string();
    let output = run_command(
        "btrfs",
        &["subvolume", "snapshot", &workspace_text, &snapshot_text],
        PROBE_TIMEOUT,
    )
    .map_err(|err| format!("snapshot workspace: {err}"))?;
    ensure(
        output.status.success(),
        format!(
            "btrfs workspace snapshot failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ),
    )?;
    let snapshot = guard.name("snap-a");
    incus(&["snapshot", "create", &name, &snapshot])?;
    guard.register_snapshot(&name, &snapshot)?;
    write_file(&workspace.join("notes.txt"), "broken")?;
    incus(&["stop", &name])?;
    wait_for_state(&name, "stopped")?;
    incus(&["snapshot", "restore", &name, &snapshot])?;
    fs::remove_dir_all(&workspace)
        .map_err(|err| format!("remove workspace before restore: {err}"))?;
    let output = run_command(
        "btrfs",
        &["subvolume", "snapshot", &snapshot_text, &workspace_text],
        PROBE_TIMEOUT,
    )
    .map_err(|err| format!("restore workspace: {err}"))?;
    ensure(
        output.status.success(),
        format!(
            "btrfs workspace restore failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ),
    )?;
    ensure(
        read_file(&workspace.join("notes.txt"))? == "clean",
        "workspace restore did not bring back the snapshotted file",
    )?;
    incus(&["snapshot", "delete", &name, &snapshot])?;
    guard.forget_snapshot(&name, &snapshot);
    Ok(())
}

fn scenario_export_import(guard: &mut RealHostGuard, caps: &Capabilities) -> Result<(), String> {
    if probe("sha256sum", &["--version"]).is_none() {
        return Err(skip("sha256sum is unavailable"));
    }
    let source = launch(guard, caps, "export-source", &["default"])?;
    exec_in(
        &source,
        "printf '%s' export-marker > /root/aibox-marker.txt",
    )?;
    incus(&["stop", &source])?;
    wait_for_state(&source, "stopped")?;
    let archive = guard.scratch.join("backup.tar.gz");
    let archive_text = archive.to_string_lossy().to_string();
    incus(&["export", &source, &archive_text])?;
    let bytes = fs::read(&archive)
        .map_err(|err| format!("read export archive {}: {err}", archive.display()))?;
    ensure(
        bytes.starts_with(&[0x1f, 0x8b]),
        "incus export did not produce a gzip archive",
    )?;
    let digest = run_command("sha256sum", &[&archive_text], COMMAND_TIMEOUT)
        .map_err(|err| format!("sha256sum: {err}"))?;
    ensure(
        digest.status.success() && String::from_utf8_lossy(&digest.stdout).len() >= 64,
        "sha256sum did not produce a digest for the export archive",
    )?;
    let listing = run_command("tar", &["-tzf", &archive_text], COMMAND_TIMEOUT)
        .map_err(|err| format!("tar -tzf: {err}"))?;
    ensure(
        listing.status.success() && String::from_utf8_lossy(&listing.stdout).contains("index.yaml"),
        "export archive has no Incus backup index",
    )?;
    // The archive preserves the source NIC's volatile MAC. Incus refuses to
    // start a second NIC with that MAC, so release the source before import,
    // like the real export-and-wipe workflow does.
    delete_instance(&source)?;
    guard.forget_instance(&source);
    let imported = guard.name("imported");
    incus(&["import", &archive_text, &imported])?;
    guard.register_instance(&imported)?;
    incus(&["start", &imported])?;
    wait_for_state(&imported, "running")?;
    let marker = exec_in(&imported, "cat /root/aibox-marker.txt")?;
    ensure(
        marker.trim() == "export-marker",
        format!("imported instance lost the marker: {marker:?}"),
    )?;
    delete_instance(&imported)?;
    guard.forget_instance(&imported);
    Ok(())
}

fn scenario_network_acl(guard: &mut RealHostGuard, caps: &Capabilities) -> Result<(), String> {
    let name = launch(guard, caps, "acl", &["default"])?;
    let acl = guard.name("acl");
    incus(&["network", "acl", "create", &acl])?;
    guard.register_acl(&acl)?;
    incus(&[
        "network",
        "acl",
        "rule",
        "add",
        &acl,
        "ingress",
        "action=allow",
        "source=127.0.0.1/32",
    ])?;
    let shown = incus(&["network", "acl", "show", &acl])?;
    ensure(
        shown.contains("127.0.0.1"),
        format!("ACL rule is missing from `incus network acl show`: {shown}"),
    )?;
    let setting = format!("security.acls={acl}");
    incus(&["config", "device", "override", &name, "eth0", &setting])?;
    let assigned = incus(&["config", "device", "get", &name, "eth0", "security.acls"])?;
    ensure(
        assigned == acl,
        format!("ACL was not attached to eth0: {assigned:?}"),
    )?;
    incus(&["config", "device", "remove", &name, "eth0"])?;
    delete_acl(&acl)?;
    guard.forget_acl(&acl);
    Ok(())
}

fn scenario_devices(guard: &mut RealHostGuard, caps: &Capabilities) -> Result<(), String> {
    let name = launch(guard, caps, "devices", &["default", "ai-gui"])?;
    let output = exec_in(
        &name,
        "test -c /dev/kvm && ls /dev/dri/renderD* >/dev/null 2>&1 && printf '%s' devices-ok",
    )?;
    ensure(
        output.trim() == "devices-ok",
        format!("KVM/DRI passthrough did not come up: {output:?}"),
    )?;
    Ok(())
}

#[test]
#[ignore = "real Incus host required: AIBOX_REAL_HOST=1 plus ./bin/integration"]
fn preflight_reports_host_capabilities() {
    if !is_opted_in() {
        println!("[real-host] SKIP preflight: set {OPT_IN_ENV}=1 to opt in");
        return;
    }
    let Some(caps) = capabilities() else {
        println!("[real-host] SKIP preflight: Incus daemon is not reachable");
        return;
    };
    println!("[real-host] storage driver: {}", caps.storage_driver);
    println!(
        "[real-host] cached container image: {}",
        if caps.image_alias.is_empty() {
            "none"
        } else {
            &caps.image_alias
        }
    );
    println!("[real-host] /dev/kvm: {}", caps.has_kvm);
    println!("[real-host] /dev/dri render node: {}", caps.has_dri);
    println!("[real-host] ai-gui profile: {}", caps.has_ai_gui_profile);
    println!("[real-host] session D-Bus: {}", caps.has_dbus);
    println!("[real-host] systemd user: {}", caps.has_systemd_user);
    if !caps.has_dbus || !caps.has_systemd_user {
        println!("[real-host] SKIP desktop-service probes: D-Bus/systemd user unavailable");
    }
}

#[test]
#[ignore = "real Incus host required: AIBOX_REAL_HOST=1 plus ./bin/integration"]
fn create_start_exec_stop_delete_container() {
    run_real_test(
        "create/start/exec/stop/delete",
        needs_image,
        scenario_lifecycle,
    );
}

#[test]
#[ignore = "real Incus host required: AIBOX_REAL_HOST=1 plus ./bin/integration"]
fn workspace_roundtrip_with_spaces() {
    run_real_test("workspace roundtrip", needs_image, scenario_workspace);
}

#[test]
#[ignore = "real Incus host required: AIBOX_REAL_HOST=1 plus ./bin/integration"]
fn paired_snapshot_restore_and_delete() {
    run_real_test("paired snapshot/restore", needs_image, scenario_snapshot);
}

#[test]
#[ignore = "real Incus host required: AIBOX_REAL_HOST=1 plus ./bin/integration"]
fn export_import_roundtrip() {
    run_real_test("export/import", needs_image, scenario_export_import);
}

#[test]
#[ignore = "real Incus host required: AIBOX_REAL_HOST=1 plus ./bin/integration"]
fn network_acl_lifecycle() {
    run_real_test("network ACL", needs_image, scenario_network_acl);
}

#[test]
#[ignore = "real Incus host required: AIBOX_REAL_HOST=1 plus ./bin/integration"]
fn kvm_and_dri_passthrough() {
    run_real_test(
        "KVM/DRI passthrough",
        |caps| {
            if !caps.has_kvm || !caps.has_dri || !caps.has_ai_gui_profile {
                Some("KVM, /dev/dri, or the ai-gui profile is unavailable".to_string())
            } else {
                needs_image(caps)
            }
        },
        scenario_devices,
    );
}

#[test]
#[ignore = "real Incus host required: AIBOX_REAL_HOST=1 plus ./bin/integration"]
fn prefix_guard_rejects_foreign_names() {
    // The cleanup registry only ever receives names that pass this check.
    assert!(is_test_name("aibox-it-1-2-0", "aibox-it-1-2-0-lifecycle"));
    assert!(!is_test_name("aibox-it-1-2-0", "dev-box"));
    assert!(!is_test_name("aibox-it-1-2-0", "aibox-it-1-2-0x-lifecycle"));
    assert!(!is_test_name("aibox-it-1-2-0", "aibox-it-1-2-0-../etc"));
}
