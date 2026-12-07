use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use chrono::Utc;

use crate::display::{parse_toggle_flag, AudioMode};
use crate::health::swap::host_swap_info;
use crate::secrets::store::parse_env_secret_names;
use crate::session::effective_record_sessions;
use crate::snapshot::auto::is_auto_snapshot_name;
use crate::snapshot::workspace::{
    find_orphan_workspace_snapshots, is_btrfs_filesystem, list_workspace_snapshots,
    workspace_snapshot_dir,
};
use crate::util::format::{format_byte_rate, format_byte_total, format_bytes};
use crate::util::paths::CONTAINER_WORKSPACE_PATH;
use crate::util::size::parse_size_bytes;

use super::metrics::{
    build_cpu_core_percents, compute_cpu_percent, compute_net_rates, compute_usage_percent,
    format_percent, parse_cpu_count, read_host_core_weights, MetricPollContext,
};
use super::model::{CachedWorkspaceFs, CounterState, Environment, ParseDefaults};
use super::quota::{extract_port_forwards_and_mounts, extract_root_limits};
use super::wire::RawIncusInstance;

fn map_str<'a>(map: &'a HashMap<String, String>, key: &str) -> &'a str {
    map.get(key).map(String::as_str).unwrap_or("")
}

fn btree_str<'a>(map: &'a BTreeMap<String, String>, key: &str) -> &'a str {
    map.get(key).map(String::as_str).unwrap_or("")
}

fn has_desktop_device(devices: &BTreeMap<String, BTreeMap<String, String>>) -> bool {
    devices.contains_key("x11") || devices.contains_key("wayland")
}

fn parse_desktop_enabled(config: &HashMap<String, String>, item: &RawIncusInstance) -> bool {
    let raw = map_str(config, "user.aibox.desktop").trim();
    if raw.eq_ignore_ascii_case("on") || raw.eq_ignore_ascii_case("true") || raw == "1" {
        true
    } else if raw.eq_ignore_ascii_case("off") || raw.eq_ignore_ascii_case("false") || raw == "0" {
        false
    } else {
        // Legacy instances have no key: infer from the bridge devices that the
        // old create flow installed.
        has_desktop_device(&item.devices) || has_desktop_device(&item.expanded_devices)
    }
}

fn has_audio_device(devices: &BTreeMap<String, BTreeMap<String, String>>, name: &str) -> bool {
    devices.contains_key(name)
}

fn parse_audio_mode(config: &HashMap<String, String>, item: &RawIncusInstance) -> String {
    let raw = map_str(config, "user.aibox.audio").trim();
    if !raw.is_empty() {
        return AudioMode::parse(raw).config_value().to_string();
    }
    // Legacy instances have no key: the device set tells us what was shared.
    if has_audio_device(&item.devices, "pipewire")
        || has_audio_device(&item.expanded_devices, "pipewire")
    {
        AudioMode::Full
    } else if has_audio_device(&item.devices, "pulse")
        || has_audio_device(&item.expanded_devices, "pulse")
    {
        AudioMode::Output
    } else {
        AudioMode::Off
    }
    .config_value()
    .to_string()
}

fn has_dbus_device(devices: &BTreeMap<String, BTreeMap<String, String>>) -> bool {
    devices.contains_key("dbus")
}

fn parse_dbus_enabled(
    config: &HashMap<String, String>,
    item: &RawIncusInstance,
    desktop_enabled: bool,
) -> bool {
    let raw = map_str(config, "user.aibox.dbus").trim();
    if raw.eq_ignore_ascii_case("on") || raw.eq_ignore_ascii_case("true") || raw == "1" {
        true
    } else if raw.eq_ignore_ascii_case("off") || raw.eq_ignore_ascii_case("false") || raw == "0" {
        false
    } else {
        // Legacy instances have no key: an existing bridge device means the
        // bus was shared, otherwise GUI environments inherit the desktop
        // switch and headless ones stay off.
        has_dbus_device(&item.devices) || has_dbus_device(&item.expanded_devices) || desktop_enabled
    }
}

fn dir_mtime_ns(path: &Path) -> Option<i128> {
    let meta = fs::symlink_metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let dur = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(dur.as_nanos() as i128)
}

/// Computes a fast 64-bit FNV-1a hash of raw `incus list` bytes and parse inputs
/// so identical polls can skip rebuilding the environment model.
pub fn hash_list_inputs(json: &[u8], workspace_base: &str, defaults: ParseDefaults) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    let feed = |h: &mut u64, bytes: &[u8]| {
        for &b in bytes {
            *h ^= u64::from(b);
            *h = h.wrapping_mul(0x100000001b3);
        }
    };
    feed(&mut hash, json);
    feed(&mut hash, &[0xff]);
    feed(&mut hash, workspace_base.as_bytes());
    feed(
        &mut hash,
        &[
            u8::from(defaults.auto_snapshot),
            u8::from(defaults.auto_stop),
            u8::from(defaults.record_sessions),
        ],
    );
    if !workspace_base.is_empty() {
        let snaps_root = Path::new(workspace_base).join(".snapshots");
        if let Some(ns) = dir_mtime_ns(&snaps_root) {
            feed(&mut hash, &ns.to_le_bytes());
            if let Ok(entries) = fs::read_dir(&snaps_root) {
                for entry in entries.flatten() {
                    if let Some(child_ns) = dir_mtime_ns(&entry.path()) {
                        feed(&mut hash, entry.file_name().as_encoded_bytes());
                        feed(&mut hash, &child_ns.to_le_bytes());
                    }
                }
            }
        }
    }
    hash
}

pub fn parse(
    json: &[u8],
    workspace_base: &str,
    state: &mut CounterState,
    elapsed_wall_ns: i64,
    defaults: ParseDefaults,
    track_cpu_and_net: bool,
) -> Vec<Environment> {
    parse_checked(
        json,
        workspace_base,
        state,
        elapsed_wall_ns,
        defaults,
        track_cpu_and_net,
    )
    .unwrap_or_default()
}

/// Parses `incus list` JSON in a single pass, returning a `serde_json::Error` on invalid JSON.
pub fn parse_checked(
    json: &[u8],
    workspace_base: &str,
    state: &mut CounterState,
    elapsed_wall_ns: i64,
    defaults: ParseDefaults,
    track_cpu_and_net: bool,
) -> Result<Vec<Environment>, serde_json::Error> {
    let now_utc_ms = Utc::now().timestamp_millis();
    parse_with_now_checked(
        json,
        workspace_base,
        state,
        elapsed_wall_ns,
        defaults,
        track_cpu_and_net,
        now_utc_ms,
    )
}

/// Parses `incus list` JSON only if the payload/defaults changed or the previous
/// poll had active CPU/network rates that need to settle. Returns `None` when skipped.
pub fn parse_if_changed(
    json: &[u8],
    workspace_base: &str,
    state: &mut CounterState,
    elapsed_wall_ns: i64,
    defaults: ParseDefaults,
    track_cpu_and_net: bool,
) -> Option<Vec<Environment>> {
    parse_if_changed_checked(
        json,
        workspace_base,
        state,
        elapsed_wall_ns,
        defaults,
        track_cpu_and_net,
    )
    .unwrap_or_else(|_| Some(Vec::new()))
}

/// Checked variant of `parse_if_changed` that validates/parses JSON in a single pass.
pub fn parse_if_changed_checked(
    json: &[u8],
    workspace_base: &str,
    state: &mut CounterState,
    elapsed_wall_ns: i64,
    defaults: ParseDefaults,
    track_cpu_and_net: bool,
) -> Result<Option<Vec<Environment>>, serde_json::Error> {
    let input_hash = hash_list_inputs(json, workspace_base, defaults);
    if state.last_list_hash == Some(input_hash) && !state.last_parse_had_active_rates {
        return Ok(None);
    }

    let envs = parse_checked(
        json,
        workspace_base,
        state,
        elapsed_wall_ns,
        defaults,
        track_cpu_and_net,
    )?;
    state.last_list_hash = Some(input_hash);
    state.last_parse_had_active_rates = envs
        .iter()
        .any(|e| e.running && (e.cpu_percent > 0 || e.net_rx_rate > 0 || e.net_tx_rate > 0));
    Ok(Some(envs))
}

pub fn parse_with_now(
    json: &[u8],
    workspace_base: &str,
    state: &mut CounterState,
    elapsed_wall_ns: i64,
    defaults: ParseDefaults,
    track_cpu_and_net: bool,
    now_utc_ms: i64,
) -> Vec<Environment> {
    parse_with_now_checked(
        json,
        workspace_base,
        state,
        elapsed_wall_ns,
        defaults,
        track_cpu_and_net,
        now_utc_ms,
    )
    .unwrap_or_default()
}

pub fn parse_with_now_checked(
    json: &[u8],
    workspace_base: &str,
    state: &mut CounterState,
    elapsed_wall_ns: i64,
    defaults: ParseDefaults,
    track_cpu_and_net: bool,
    now_utc_ms: i64,
) -> Result<Vec<Environment>, serde_json::Error> {
    let items = serde_json::from_slice::<Vec<RawIncusInstance>>(json)?;

    let mut next_cpu_snapshot = HashMap::new();
    let mut next_net_snapshot = HashMap::new();
    let mut next_ws_fs_cache = HashMap::with_capacity(items.len());
    let mut btrfs_parent_cache: Vec<(String, bool)> = Vec::with_capacity(4);
    let mut cached_host_swap_total: Option<i64> = None;
    let host_core_weights = if track_cpu_and_net {
        read_host_core_weights(state)
    } else {
        Vec::new()
    };
    let poll_ctx = MetricPollContext {
        elapsed_wall_ns,
        now_utc_ms,
        track_cpu_and_net,
        prev_state: state,
    };

    let mut result = Vec::with_capacity(items.len());

    for item in &items {
        let name = item.name.as_str();
        if name.is_empty() {
            continue;
        }

        let status = item.status.to_uppercase();
        let running = status == "RUNNING";
        let env_type = item.env_type.to_uppercase();
        let config = &item.config;

        let mut os_name = map_str(config, "image.description").to_string();
        if os_name.is_empty() {
            let os = map_str(config, "image.os");
            let rel = map_str(config, "image.release");
            os_name = if !os.is_empty() {
                format!("{os} {rel}").trim().to_string()
            } else {
                "Linux Environment".to_string()
            };
        }
        if let Some(paren_idx) = os_name.find('(') {
            if paren_idx > 0 {
                os_name = os_name[..paren_idx].trim().to_string();
            }
        }

        let cpu_limit_raw = config
            .get("limits.cpu")
            .map(String::as_str)
            .unwrap_or("All");
        let cpu_core_count = parse_cpu_count(cpu_limit_raw);
        let memory_limit = config
            .get("limits.memory")
            .map(String::as_str)
            .unwrap_or("Dynamic")
            .to_string();
        let process_limit = config
            .get("limits.processes")
            .map(String::as_str)
            .unwrap_or("Unlimited")
            .to_string();
        let swap_limit = if env_type == "VIRTUAL-MACHINE" {
            String::new()
        } else {
            let raw_swap = config
                .get("limits.memory.swap")
                .map(String::as_str)
                .unwrap_or("")
                .trim();
            if raw_swap.eq_ignore_ascii_case("false")
                || raw_swap.eq_ignore_ascii_case("off")
                || raw_swap == "0"
            {
                "Off".to_string()
            } else if raw_swap.is_empty()
                || raw_swap.eq_ignore_ascii_case("true")
                || raw_swap.eq_ignore_ascii_case("host")
                || raw_swap.eq_ignore_ascii_case("default")
            {
                String::new()
            } else {
                raw_swap.to_string()
            }
        };

        let limits =
            extract_root_limits(item.devices.get("root"), item.expanded_devices.get("root"));

        let mut preset = "Standard".to_string();
        if item.profiles.iter().any(|p| p.0 == "ai-gui") {
            preset = "Desktop & Mobile (GPU + KVM)".to_string();
        }
        if env_type == "VIRTUAL-MACHINE" {
            preset = "Full KVM Virtual Machine".to_string();
        }

        let mut ipv4 = "\u{2014}".to_string();
        let mut host_iface = map_str(config, "volatile.eth0.host_name").to_string();
        let mut memory_usage = "0 MB".to_string();
        let mut disk_usage = "0 MB".to_string();
        let mut mem_bytes = 0i64;
        let mut mem_total_bytes = parse_size_bytes(&memory_limit);
        let mut swap_bytes = 0i64;
        let mut disk_bytes = 0i64;
        let mut disk_total_bytes = parse_size_bytes(limits.disk_limit);
        let mut cpu_percent = 0i32;
        let mut net_rx_bytes = 0i64;
        let mut net_tx_bytes = 0i64;

        if let Some(st) = item.state.as_ref().filter(|s| !s.is_empty()) {
            mem_bytes = st.memory.usage.0;
            swap_bytes = st.memory.swap_usage.0;
            if mem_bytes > 0 {
                memory_usage = format_bytes(mem_bytes);
            }
            if mem_total_bytes <= 0 && st.memory.total.0 > 0 {
                mem_total_bytes = st.memory.total.0;
            }

            disk_bytes = st.disk.root.usage.0;
            if disk_bytes > 0 {
                disk_usage = format_bytes(disk_bytes);
            }
            if disk_total_bytes <= 0 && st.disk.root.total.0 > 0 {
                disk_total_bytes = st.disk.root.total.0;
            }

            cpu_percent = compute_cpu_percent(
                name,
                running,
                st.cpu.usage.0,
                &st.started_at,
                cpu_core_count,
                &poll_ctx,
                &mut next_cpu_snapshot,
            );

            for (iface_name, iface) in &st.network {
                if iface_name == "lo" {
                    continue;
                }
                if !iface.host_name.is_empty() && host_iface.is_empty() {
                    host_iface = iface.host_name.clone();
                }
                net_rx_bytes = net_rx_bytes.saturating_add(iface.counters.bytes_received.0);
                net_tx_bytes = net_tx_bytes.saturating_add(iface.counters.bytes_sent.0);
                if ipv4 != "\u{2014}" {
                    continue;
                }
                for addr in &iface.addresses {
                    if addr.family == "inet" && addr.scope == "global" {
                        ipv4 = addr.address.clone();
                        break;
                    }
                }
            }
        }

        let (net_rx_rate, net_tx_rate) = compute_net_rates(
            name,
            running,
            net_rx_bytes,
            net_tx_bytes,
            &poll_ctx,
            &mut next_net_snapshot,
        );

        let memory_percent = compute_usage_percent(mem_bytes, mem_total_bytes);
        let disk_percent = compute_usage_percent(disk_bytes, disk_total_bytes);

        // Container swap is host-provided: an explicit limit bounds it, otherwise
        // the host swap total is the only meaningful denominator. Read host swap
        // lazily (and at most once per refresh) so an idle list poll stays cheap.
        let (swap_usage, swap_percent) =
            if swap_bytes > 0 && env_type != "VIRTUAL-MACHINE" && swap_limit != "Off" {
                let swap_total_bytes = if swap_limit.is_empty() {
                    *cached_host_swap_total.get_or_insert_with(|| host_swap_info().total_bytes)
                } else {
                    parse_size_bytes(&swap_limit)
                };
                (
                    format_bytes(swap_bytes),
                    compute_usage_percent(swap_bytes, swap_total_bytes),
                )
            } else {
                (String::new(), 0)
            };

        let mut snapshots = Vec::new();
        let mut snapshot_sizes = BTreeMap::new();
        let mut snapshot_total_bytes = 0i64;
        let mut auto_snap_count = 0i32;
        for snap in &item.snapshots {
            if !snap.name.is_empty() {
                snapshots.push(snap.name.clone());
                if is_auto_snapshot_name(&snap.name) {
                    auto_snap_count += 1;
                }
                if snap.size.0 > 0 {
                    snapshot_sizes.insert(snap.name.clone(), format_bytes(snap.size.0));
                    snapshot_total_bytes = snapshot_total_bytes.saturating_add(snap.size.0);
                }
            }
        }

        let auto_snap_override = map_str(config, "user.aibox.autosnap").trim().to_lowercase();
        let env_auto_snap = if auto_snap_override.is_empty() {
            defaults.auto_snapshot
        } else {
            auto_snap_override == "true"
        };
        let trimmed_lower = |key: &str| -> String {
            let s = map_str(config, key).trim();
            if s.is_empty() {
                String::new()
            } else {
                s.to_ascii_lowercase()
            }
        };
        let auto_stop_override = trimmed_lower("user.aibox.autostop");
        let env_auto_stop = if auto_stop_override.is_empty() {
            defaults.auto_stop
        } else {
            auto_stop_override == "true"
        };
        let idle_stop_override = trimmed_lower("user.aibox.idlestop");
        let idle_stop_ignore_ports = map_str(config, "user.aibox.idlestop_ports")
            .trim()
            .eq_ignore_ascii_case("true");
        let record_override = trimmed_lower("user.aibox.record");
        let env_record_enabled =
            effective_record_sessions(defaults.record_sessions, &record_override);
        let desktop_enabled = parse_desktop_enabled(config, item);
        let audio_mode = parse_audio_mode(config, item);
        let dbus_enabled = parse_dbus_enabled(config, item, desktop_enabled);
        let camera_enabled = parse_toggle_flag(map_str(config, "user.aibox.camera"));
        let usb_enabled = parse_toggle_flag(map_str(config, "user.aibox.usb"));
        let printer_enabled = parse_toggle_flag(map_str(config, "user.aibox.printer"));
        let boot_autostart = parse_toggle_flag(map_str(config, "boot.autostart"));
        let boot_autostart_priority = map_str(config, "boot.autostart.priority")
            .trim()
            .parse::<i32>()
            .ok()
            .filter(|&v| v >= 0)
            .unwrap_or(0);
        let boot_autostart_delay = map_str(config, "boot.autostart.delay")
            .trim()
            .parse::<i32>()
            .ok()
            .filter(|&v| v >= 0)
            .unwrap_or(0);
        let last_used_epoch = map_str(config, "user.aibox.lastused")
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|&v| v > 0)
            .unwrap_or(0);
        let is_template = map_str(config, "user.aibox.template")
            .trim()
            .eq_ignore_ascii_case("true");
        let is_home_layout = map_str(config, crate::provision::WORKSPACE_LAYOUT_KEY)
            .trim()
            .eq_ignore_ascii_case(crate::provision::WORKSPACE_LAYOUT_HOME);
        let egress_recording = map_str(config, "user.aibox.egresslog")
            .trim()
            .eq_ignore_ascii_case("true");

        let mut net_mode = trimmed_lower("user.aibox.netmode");
        if net_mode != "online" && net_mode != "offline" && net_mode != "allowlist" {
            if let Some(eth0_dev) = item.devices.get("eth0") {
                let eth0_acls = btree_str(eth0_dev, "security.acls");
                if btree_str(eth0_dev, "type") == "none" {
                    net_mode = "offline".to_string();
                } else if !eth0_acls.is_empty() && eth0_acls != format!("aibox-log-{name}") {
                    net_mode = "allowlist".to_string();
                } else {
                    net_mode = "online".to_string();
                }
            } else {
                net_mode = "online".to_string();
            }
        }
        let net_allowlist = map_str(config, "user.aibox.netallow").to_string();

        let exp_ws = item.expanded_devices.get("workspace");
        let dev_ws = item.devices.get("workspace");

        let mut workspace_path = exp_ws
            .map(|m| btree_str(m, "source"))
            .filter(|s| !s.is_empty())
            .or_else(|| {
                dev_ws
                    .map(|m| btree_str(m, "source"))
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or("")
            .to_string();
        if workspace_path.is_empty() {
            workspace_path = format!("{workspace_base}/{name}");
        }

        let mut workspace_mount_path = exp_ws
            .map(|m| btree_str(m, "path"))
            .filter(|s| !s.is_empty())
            .or_else(|| {
                dev_ws
                    .map(|m| btree_str(m, "path"))
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or("")
            .to_string();
        if workspace_mount_path.is_empty() {
            workspace_mount_path = CONTAINER_WORKSPACE_PATH.to_string();
        }

        let ws_snap_override = trimmed_lower("user.aibox.wssnap");
        let ws_meta = fs::symlink_metadata(&workspace_path).ok();
        let ws_ino = ws_meta.as_ref().map(|m| m.ino()).unwrap_or(0);
        let ws_is_dir = ws_meta.as_ref().is_some_and(|m| m.file_type().is_dir());
        let ws_snap_dir = workspace_snapshot_dir(&workspace_path, name);
        let snap_dir_mtime_ns = if ws_snap_dir.is_empty() {
            None
        } else {
            dir_mtime_ns(Path::new(&ws_snap_dir))
        };
        let pre_subvol_exists = Path::new(&format!("{workspace_path}.pre-subvol")).exists();

        let (ws_on_btrfs, ws_snapshots) = match state.workspace_fs_cache.get(&workspace_path) {
            Some(cached)
                if cached.ws_ino == ws_ino
                    && cached.ws_is_dir == ws_is_dir
                    && cached.snap_dir_mtime_ns == snap_dir_mtime_ns =>
            {
                (cached.on_btrfs, cached.ws_snapshots.clone())
            }
            _ => {
                let on_btrfs = {
                    let parent_key = workspace_path
                        .rsplit_once('/')
                        .map(|(p, _)| p)
                        .unwrap_or("");
                    if let Some(&(_, cached)) =
                        btrfs_parent_cache.iter().find(|(k, _)| k == parent_key)
                    {
                        cached
                    } else {
                        let res = is_btrfs_filesystem(&workspace_path);
                        btrfs_parent_cache.push((parent_key.to_string(), res));
                        res
                    }
                };
                let snaps = list_workspace_snapshots(&workspace_path, name);
                (on_btrfs, snaps)
            }
        };
        next_ws_fs_cache.insert(
            workspace_path.clone(),
            CachedWorkspaceFs {
                ws_ino,
                ws_is_dir,
                on_btrfs: ws_on_btrfs,
                snap_dir_mtime_ns,
                ws_snapshots: ws_snapshots.clone(),
            },
        );
        let ws_is_subvolume = ws_on_btrfs && ws_is_dir && ws_ino == 256;
        let ws_snap_enabled = ws_is_subvolume && ws_snap_override != "false";
        let orphan_ws_snapshots = find_orphan_workspace_snapshots(&snapshots, &ws_snapshots);
        let has_pre_subvol_backup = pre_subvol_exists;
        let secret_names = parse_env_secret_names(map_str(config, "user.aibox.secrets"));

        let (port_forwards, extra_mounts) = extract_port_forwards_and_mounts(&item.devices);

        let cpu_limit_display = if cpu_limit_raw == "All" {
            "All Cores".to_string()
        } else {
            format!("{cpu_limit_raw} Cores")
        };

        let snapshot_count = snapshots.len();
        let manual_snapshot_count = snapshot_count as i32 - auto_snap_count;
        let snapshot_total_display = if snapshot_total_bytes > 0 {
            format_bytes(snapshot_total_bytes)
        } else {
            String::new()
        };
        let port_forward_count = port_forwards.len();
        let extra_mount_count = extra_mounts.len();
        let network_blocked = net_mode == "offline";
        let local_domain = if is_template {
            String::new()
        } else {
            crate::network::ports::local_domain_for(name)
        };
        let raw_login_user = map_str(config, "user.aibox.user").trim();
        let (login_user, login_uid, login_gid) = if raw_login_user.is_empty() {
            (String::new(), 0, 0)
        } else {
            let parsed_uid = map_str(config, "user.aibox.uid")
                .trim()
                .parse::<u32>()
                .ok()
                .filter(|&u| u > 0);
            let parsed_gid = map_str(config, "user.aibox.gid").trim().parse::<u32>().ok();
            match (
                crate::provision::user::validate_login_username(raw_login_user),
                parsed_uid,
            ) {
                (Ok(valid_name), Some(uid)) => (valid_name, uid, parsed_gid.unwrap_or(uid)),
                _ => (String::new(), 0, 0),
            }
        };

        result.push(Environment {
            name: name.to_string(),
            status,
            running,
            env_type,
            os_name,
            preset,
            cpu_limit: cpu_limit_display,
            cpu_cores: cpu_core_count,
            cpu_usage: format_percent(cpu_percent),
            cpu_percent,
            cpu_core_percents: build_cpu_core_percents(
                cpu_core_count,
                cpu_percent,
                running,
                &host_core_weights,
            ),
            memory_limit,
            memory_usage,
            memory_percent,
            swap_usage,
            swap_percent,
            disk_limit: limits.disk_limit.to_string(),
            disk_quota_bytes: limits.disk_quota_bytes,
            disk_usage,
            disk_usage_bytes: disk_bytes,
            disk_percent,
            process_limit,
            disk_read_limit: limits.disk_read_limit.to_string(),
            disk_write_limit: limits.disk_write_limit.to_string(),
            ipv4,
            host_interface: host_iface,
            net_rx_bytes,
            net_tx_bytes,
            net_rx_rate,
            net_tx_rate,
            net_rx_rate_text: format_byte_rate(net_rx_rate),
            net_tx_rate_text: format_byte_rate(net_tx_rate),
            net_rx_total_text: format_byte_total(net_rx_bytes),
            net_tx_total_text: format_byte_total(net_tx_bytes),
            workspace_path,
            workspace_mount_path,
            workspace_on_btrfs: ws_on_btrfs,
            workspace_is_subvolume: ws_is_subvolume,
            workspace_snapshot_override: ws_snap_override,
            workspace_snapshot_enabled: ws_snap_enabled,
            workspace_snapshot_dir: ws_snap_dir,
            workspace_snapshots: ws_snapshots,
            orphan_workspace_snapshots: orphan_ws_snapshots,
            workspace_snapshot_sizes: BTreeMap::new(),
            has_pre_subvol_backup,
            secret_names,
            port_forwards,
            port_forward_count,
            extra_mounts,
            extra_mount_count,
            snapshot_count,
            auto_snapshot_count: auto_snap_count,
            manual_snapshot_count,
            snapshots,
            snapshot_sizes,
            snapshot_total_bytes,
            snapshot_total_display,
            auto_snapshot_override: auto_snap_override,
            auto_snapshot_enabled: env_auto_snap,
            auto_stop_override,
            auto_stop_on_critical: env_auto_stop,
            idle_stop_override,
            idle_stop_ignore_ports,
            record_override,
            record_enabled: env_record_enabled,
            desktop_enabled,
            audio_mode,
            dbus_enabled,
            camera_enabled,
            usb_enabled,
            printer_enabled,
            boot_autostart,
            boot_autostart_priority,
            boot_autostart_delay,
            last_used_epoch,
            disk_alert_level: 0,
            is_template,
            is_home_layout,
            network_mode: net_mode,
            network_allowlist: net_allowlist,
            network_blocked,
            egress_recording,
            local_domain,
            swap_limit,
            root_pool: limits.root_pool.to_string(),
            login_user,
            login_uid,
            login_gid,
        });
    }

    state.workspace_fs_cache = next_ws_fs_cache;
    if track_cpu_and_net {
        state.cpu_snapshot_ns = next_cpu_snapshot;
        state.net_counters = next_net_snapshot;
    }

    Ok(result)
}

pub fn parse_json(
    json: &[u8],
    workspace_base: &str,
    state: &mut CounterState,
    elapsed_wall_ns: i64,
    defaults: ParseDefaults,
    track_cpu_and_net: bool,
) -> String {
    let envs = parse(
        json,
        workspace_base,
        state,
        elapsed_wall_ns,
        defaults,
        track_cpu_and_net,
    );
    serde_json::to_string(&envs).unwrap_or_else(|_| "[]".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_envs(json: &str) -> Vec<Environment> {
        let mut state = CounterState::new();
        parse(
            json.as_bytes(),
            "/tmp/aibox-parse-test",
            &mut state,
            0,
            ParseDefaults::default(),
            false,
        )
    }

    #[test]
    fn explicit_desktop_mode_wins_over_devices() {
        let json = r#"[
            {
                "name": "on-box",
                "status": "Running",
                "type": "container",
                "config": {"user.aibox.desktop": "on"},
                "devices": {},
                "expanded_devices": {}
            },
            {
                "name": "off-box",
                "status": "Stopped",
                "type": "container",
                "config": {"user.aibox.desktop": "off"},
                "devices": {"x11": {"type": "proxy"}},
                "expanded_devices": {"x11": {"type": "proxy"}}
            }
        ]"#;
        let envs = parse_envs(json);
        assert!(envs[0].desktop_enabled);
        assert!(!envs[1].desktop_enabled);
    }

    #[test]
    fn legacy_instances_infer_desktop_from_bridge_devices() {
        let json = r#"[
            {
                "name": "x11-box",
                "status": "Running",
                "type": "container",
                "config": {},
                "devices": {"x11": {"type": "proxy"}},
                "expanded_devices": {}
            },
            {
                "name": "wayland-box",
                "status": "Running",
                "type": "container",
                "config": {},
                "devices": {},
                "expanded_devices": {"wayland": {"type": "proxy"}}
            },
            {
                "name": "headless-box",
                "status": "Running",
                "type": "container",
                "config": {},
                "devices": {"workspace": {"type": "disk"}},
                "expanded_devices": {}
            }
        ]"#;
        let envs = parse_envs(json);
        assert!(envs[0].desktop_enabled);
        assert!(envs[1].desktop_enabled);
        assert!(!envs[2].desktop_enabled);
    }

    #[test]
    fn desktop_field_is_serialized_as_camel_case() {
        let json = r#"[
            {
                "name": "on-box",
                "status": "Running",
                "type": "container",
                "config": {"user.aibox.desktop": "true"},
                "devices": {},
                "expanded_devices": {}
            }
        ]"#;
        let envs = parse_envs(json);
        assert!(envs[0].desktop_enabled);
        let value = serde_json::to_value(&envs[0]).expect("serialize");
        assert_eq!(value["desktopEnabled"], serde_json::json!(true));
    }

    #[test]
    fn explicit_dbus_mode_wins_and_legacy_infers_from_desktop_or_device() {
        let json = r#"[
            {
                "name": "off-box",
                "status": "Running",
                "type": "container",
                "config": {"user.aibox.desktop": "on", "user.aibox.dbus": "off"},
                "devices": {"dbus": {"type": "proxy"}},
                "expanded_devices": {}
            },
            {
                "name": "on-box",
                "status": "Running",
                "type": "container",
                "config": {"user.aibox.dbus": "on"},
                "devices": {},
                "expanded_devices": {}
            },
            {
                "name": "legacy-gui",
                "status": "Running",
                "type": "container",
                "config": {"user.aibox.desktop": "on"},
                "devices": {},
                "expanded_devices": {}
            },
            {
                "name": "legacy-device",
                "status": "Running",
                "type": "container",
                "config": {"user.aibox.desktop": "off"},
                "devices": {"dbus": {"type": "proxy"}},
                "expanded_devices": {}
            },
            {
                "name": "legacy-headless",
                "status": "Running",
                "type": "container",
                "config": {},
                "devices": {},
                "expanded_devices": {}
            }
        ]"#;
        let envs = parse_envs(json);
        assert!(!envs[0].dbus_enabled, "explicit off wins");
        assert!(envs[1].dbus_enabled);
        assert!(envs[2].dbus_enabled, "GUI legacy follows desktop");
        assert!(envs[3].dbus_enabled, "legacy device is detected");
        assert!(!envs[4].dbus_enabled);

        let value = serde_json::to_value(&envs[1]).expect("serialize");
        assert_eq!(value["dbusEnabled"], serde_json::json!(true));
    }

    #[test]
    fn explicit_audio_mode_wins_over_devices() {
        let json = r#"[
            {
                "name": "off-box",
                "status": "Running",
                "type": "container",
                "config": {"user.aibox.audio": "off"},
                "devices": {"pipewire": {"type": "proxy"}},
                "expanded_devices": {}
            },
            {
                "name": "output-box",
                "status": "Running",
                "type": "container",
                "config": {"user.aibox.audio": "output"},
                "devices": {},
                "expanded_devices": {}
            },
            {
                "name": "full-box",
                "status": "Running",
                "type": "container",
                "config": {"user.aibox.audio": "mic"},
                "devices": {},
                "expanded_devices": {}
            }
        ]"#;
        let envs = parse_envs(json);
        assert_eq!(envs[0].audio_mode, "off");
        assert_eq!(envs[1].audio_mode, "output");
        assert_eq!(envs[2].audio_mode, "full");
    }

    #[test]
    fn legacy_instances_infer_audio_mode_from_bridge_devices() {
        let json = r#"[
            {
                "name": "pipewire-box",
                "status": "Running",
                "type": "container",
                "config": {},
                "devices": {"pipewire": {"type": "proxy"}},
                "expanded_devices": {}
            },
            {
                "name": "pulse-box",
                "status": "Running",
                "type": "container",
                "config": {},
                "devices": {},
                "expanded_devices": {"pulse": {"type": "proxy"}}
            },
            {
                "name": "silent-box",
                "status": "Running",
                "type": "container",
                "config": {},
                "devices": {"workspace": {"type": "disk"}},
                "expanded_devices": {}
            }
        ]"#;
        let envs = parse_envs(json);
        assert_eq!(envs[0].audio_mode, "full");
        assert_eq!(envs[1].audio_mode, "output");
        assert_eq!(envs[2].audio_mode, "off");
    }

    #[test]
    fn audio_mode_is_serialized_as_camel_case() {
        let json = r#"[
            {
                "name": "full-box",
                "status": "Running",
                "type": "container",
                "config": {"user.aibox.audio": "full"},
                "devices": {},
                "expanded_devices": {}
            }
        ]"#;
        let envs = parse_envs(json);
        let value = serde_json::to_value(&envs[0]).expect("serialize");
        assert_eq!(value["audioMode"], serde_json::json!("full"));
    }

    #[test]
    fn extra_device_toggles_parse_only_explicit_on_values() {
        let json = r#"[
            {
                "name": "all-on",
                "status": "Running",
                "type": "container",
                "config": {
                    "user.aibox.camera": "on",
                    "user.aibox.usb": "true",
                    "user.aibox.printer": "1"
                },
                "devices": {},
                "expanded_devices": {}
            },
            {
                "name": "all-off",
                "status": "Running",
                "type": "container",
                "config": {
                    "user.aibox.camera": "off",
                    "user.aibox.usb": "false",
                    "user.aibox.printer": "0"
                },
                "devices": {},
                "expanded_devices": {}
            },
            {
                "name": "legacy",
                "status": "Running",
                "type": "container",
                "config": {},
                "devices": {
                    "camera-video0": {"type": "unix-char"},
                    "printer": {"type": "proxy"}
                },
                "expanded_devices": {}
            }
        ]"#;
        let envs = parse_envs(json);
        assert!(envs[0].camera_enabled);
        assert!(envs[0].usb_enabled);
        assert!(envs[0].printer_enabled);
        assert!(!envs[1].camera_enabled);
        assert!(!envs[1].usb_enabled);
        assert!(!envs[1].printer_enabled);
        assert!(
            !envs[2].camera_enabled && !envs[2].usb_enabled && !envs[2].printer_enabled,
            "legacy devices must not enable host hardware implicitly"
        );

        let value = serde_json::to_value(&envs[0]).expect("serialize");
        assert_eq!(value["cameraEnabled"], serde_json::json!(true));
        assert_eq!(value["usbEnabled"], serde_json::json!(true));
        assert_eq!(value["printerEnabled"], serde_json::json!(true));
    }

    #[test]
    fn boot_autostart_fields_parse_and_serialize_as_camel_case() {
        let json = r#"[
            {
                "name": "auto-on",
                "status": "Running",
                "type": "container",
                "config": {
                    "boot.autostart": "true",
                    "boot.autostart.priority": "10",
                    "boot.autostart.delay": "5"
                },
                "devices": {},
                "expanded_devices": {}
            },
            {
                "name": "auto-off",
                "status": "Stopped",
                "type": "virtual-machine",
                "config": {
                    "boot.autostart": "false",
                    "boot.autostart.priority": "-4",
                    "boot.autostart.delay": "invalid"
                },
                "devices": {},
                "expanded_devices": {}
            },
            {
                "name": "auto-unset",
                "status": "Stopped",
                "type": "container",
                "config": {},
                "devices": {},
                "expanded_devices": {}
            }
        ]"#;
        let envs = parse_envs(json);
        assert!(envs[0].boot_autostart);
        assert_eq!(envs[0].boot_autostart_priority, 10);
        assert_eq!(envs[0].boot_autostart_delay, 5);

        assert!(!envs[1].boot_autostart);
        assert_eq!(envs[1].boot_autostart_priority, 0);
        assert_eq!(envs[1].boot_autostart_delay, 0);

        assert!(!envs[2].boot_autostart);
        assert_eq!(envs[2].boot_autostart_priority, 0);
        assert_eq!(envs[2].boot_autostart_delay, 0);

        let value = serde_json::to_value(&envs[0]).expect("serialize");
        assert_eq!(value["bootAutostart"], serde_json::json!(true));
        assert_eq!(value["bootAutostartPriority"], serde_json::json!(10));
        assert_eq!(value["bootAutostartDelay"], serde_json::json!(5));
    }

    #[test]
    fn port_forwards_and_local_domain_parse_lan_bind() {
        let json = r#"[
            {
                "name": "web-srv",
                "status": "Running",
                "type": "container",
                "config": {},
                "devices": {
                    "fwd-3000": {"type": "proxy", "listen": "tcp:127.0.0.1:3000", "connect": "tcp:127.0.0.1:3000"},
                    "fwd-8080": {"type": "proxy", "listen": "tcp:0.0.0.0:8080", "connect": "tcp:127.0.0.1:80"}
                },
                "expanded_devices": {}
            }
        ]"#;
        let envs = parse_envs(json);
        assert_eq!(envs[0].local_domain, "web-srv.aibox.test");
        assert_eq!(envs[0].port_forwards.len(), 2);
        assert_eq!(envs[0].port_forwards[0].bind_address, "127.0.0.1");
        assert!(!envs[0].port_forwards[0].lan_exposed);
        assert_eq!(envs[0].port_forwards[1].bind_address, "0.0.0.0");
        assert!(envs[0].port_forwards[1].lan_exposed);

        let value = serde_json::to_value(&envs[0]).expect("serialize");
        assert_eq!(
            value["localDomain"],
            serde_json::json!("web-srv.aibox.test")
        );
        assert_eq!(
            value["portForwards"][1]["lanExposed"],
            serde_json::json!(true)
        );
    }

    use std::path::PathBuf;

    struct TempWorkspace(PathBuf);

    impl TempWorkspace {
        fn new(label: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "aibox-parse-{label}-{}-{nanos}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create scratch dir");
            Self(path)
        }
    }

    impl Drop for TempWorkspace {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn hash_and_change_detection_include_workspace_snapshots() {
        let scratch = TempWorkspace::new("hash");
        let base = scratch.0.to_string_lossy().into_owned();
        let snapshot_root = scratch.0.join(".snapshots");
        fs::create_dir_all(scratch.0.join("dev-box")).expect("workspace dir");
        fs::create_dir_all(snapshot_root.join("snap-a")).expect("snap-a");
        fs::create_dir_all(snapshot_root.join("snap-b")).expect("snap-b");
        fs::create_dir_all(snapshot_root.join("dev-box").join("snap-1")).expect("env snapshot");
        fs::write(scratch.0.join("dev-box.pre-subvol"), b"marker").expect("pre-subvol marker");

        let defaults = ParseDefaults {
            auto_snapshot: false,
            auto_stop: false,
            record_sessions: false,
        };
        let json = br#"[{"name":"dev-box","status":"Stopped","type":"container"}]"#;
        let first_hash = hash_list_inputs(json, &base, defaults);
        assert_eq!(first_hash, hash_list_inputs(json, &base, defaults));
        fs::create_dir_all(snapshot_root.join("snap-c")).expect("snap-c");
        assert_ne!(first_hash, hash_list_inputs(json, &base, defaults));
        assert_ne!(
            first_hash,
            hash_list_inputs(json, "/home/user/other-workspaces", defaults)
        );
        assert_ne!(
            first_hash,
            hash_list_inputs(
                json,
                &base,
                ParseDefaults {
                    auto_snapshot: true,
                    ..defaults
                }
            )
        );

        let mut state = CounterState::new();
        let idle = br#"[{"name":"idle-box","status":"Stopped","type":"container"}]"#;
        assert!(
            parse_if_changed_checked(idle, &base, &mut state, 0, defaults, false)
                .expect("first idle poll")
                .is_some()
        );
        assert!(
            parse_if_changed_checked(idle, &base, &mut state, 0, defaults, false)
                .expect("identical idle poll")
                .is_none()
        );
        state.last_parse_had_active_rates = true;
        assert!(
            parse_if_changed_checked(idle, &base, &mut state, 0, defaults, false)
                .expect("poll after active rates")
                .is_some()
        );
        assert!(
            parse_if_changed(b"not json", &base, &mut state, 0, defaults, false)
                .is_some_and(|envs| envs.is_empty())
        );

        let first_active = br#"[{"name":"net-box","status":"Running","type":"container","state":{"network":{"eth0":{"counters":{"bytes_received":1000,"bytes_sent":500}}}}}]"#;
        let second_active = br#"[{"name":"net-box","status":"Running","type":"container","state":{"network":{"eth0":{"counters":{"bytes_received":2000,"bytes_sent":1000}}}}}]"#;
        let mut rate_state = CounterState::new();
        assert!(
            parse_if_changed_checked(first_active, &base, &mut rate_state, 0, defaults, true)
                .expect("first rate poll")
                .is_some()
        );
        assert!(parse_if_changed_checked(
            second_active,
            &base,
            &mut rate_state,
            1_000_000_000,
            defaults,
            true
        )
        .expect("second rate poll")
        .is_some());
        assert!(rate_state.last_parse_had_active_rates);
        assert!(parse_if_changed_checked(
            second_active,
            &base,
            &mut rate_state,
            1_000_000_000,
            defaults,
            true
        )
        .expect("repeat poll with active rates")
        .is_some());

        let mut cache_state = CounterState::new();
        let first = parse(json, &base, &mut cache_state, 0, defaults, false);
        let second = parse(json, &base, &mut cache_state, 0, defaults, false);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].workspace_snapshots, vec!["snap-1".to_string()]);
        assert_eq!(first[0].workspace_snapshots, second[0].workspace_snapshots);
        assert!(cache_state
            .workspace_fs_cache
            .contains_key(&format!("{base}/dev-box")));
        assert!(first[0].has_pre_subvol_backup);
    }

    #[test]
    fn parse_json_and_os_name_fallbacks() {
        let defaults = ParseDefaults {
            auto_snapshot: false,
            auto_stop: false,
            record_sessions: false,
        };
        let simple = br#"[{"name":"demo-box","status":"Running","type":"container"}]"#;
        let text = parse_json(simple, "", &mut CounterState::new(), 0, defaults, false);
        assert!(text.contains("demo-box"));
        assert_eq!(
            parse_json(
                b"not json",
                "",
                &mut CounterState::new(),
                0,
                defaults,
                false
            ),
            "[]"
        );

        let os_json = br#"[
            {"name":"debian-box","status":"Stopped","type":"container","config":{"image.os":"Debian","image.release":"trixie"}},
            {"name":"plain-box","status":"Stopped","type":"container","config":{}},
            {"name":"arch-box","status":"Stopped","type":"container","config":{"image.description":"Arch (x86_64)"}},
            {"name":"preview-box","status":"Stopped","type":"container","config":{"image.description":"(preview)"}}
        ]"#;
        let envs = parse(os_json, "", &mut CounterState::new(), 0, defaults, false);
        assert_eq!(envs[0].os_name, "Debian trixie");
        assert_eq!(envs[1].os_name, "Linux Environment");
        assert_eq!(envs[2].os_name, "Arch");
        assert_eq!(envs[3].os_name, "(preview)");

        let scratch = TempWorkspace::new("fallback");
        let source = scratch.0.join("device-ws").to_string_lossy().into_owned();
        let ws_json = serde_json::json!([
            {
                "name": "mount-box",
                "status": "Stopped",
                "type": "container",
                "devices": {
                    "workspace": {
                        "type": "disk",
                        "source": source,
                        "path": "/home/workspace"
                    }
                }
            }
        ]);
        let ws_text = ws_json.to_string();
        let envs = parse(
            ws_text.as_bytes(),
            "",
            &mut CounterState::new(),
            0,
            defaults,
            false,
        );
        assert_eq!(envs[0].workspace_path, source);
        assert_eq!(envs[0].workspace_mount_path, "/home/workspace");

        let snap_json = br#"[
            {"name":"snap-box","status":"Stopped","type":"container","config":{},
             "snapshots":[{"name":"a","size":1048576},{"name":"b","size":2097152},{"name":"bad","size":-1}]},
            {"name":"template-box","status":"Stopped","type":"container","config":{"user.aibox.template":"true"}}
        ]"#;
        let envs = parse(snap_json, "", &mut CounterState::new(), 0, defaults, false);
        assert_eq!(
            envs[0].snapshot_sizes.get("a").map(String::as_str),
            Some("1 MiB")
        );
        assert_eq!(
            envs[0].snapshot_sizes.get("b").map(String::as_str),
            Some("2 MiB")
        );
        assert!(!envs[0].snapshot_sizes.contains_key("bad"));
        assert_eq!(envs[0].snapshot_total_bytes, 3_145_728);
        assert_eq!(envs[0].snapshot_total_display, "3 MiB");
        assert_eq!(envs[0].local_domain, "snap-box.aibox.test");
        assert!(envs[1].local_domain.is_empty());
    }

    #[test]
    fn huge_snapshot_sizes_and_network_counters_saturate() {
        let json = r#"[
            {
                "name": "huge-box",
                "status": "Running",
                "type": "container",
                "config": {},
                "state": {
                    "network": {
                        "eth0": {"counters": {"bytes_received": 9223372036854775807, "bytes_sent": 9223372036854775807}},
                        "eth1": {"counters": {"bytes_received": 9223372036854775807, "bytes_sent": 9223372036854775807}}
                    }
                },
                "snapshots": [
                    {"name": "a", "size": 9223372036854775807},
                    {"name": "b", "size": 9223372036854775807}
                ]
            }
        ]"#;
        let envs = parse_envs(json);
        assert_eq!(envs.len(), 1);
        assert_eq!(envs[0].snapshot_total_bytes, i64::MAX);
        assert_eq!(envs[0].net_rx_bytes, i64::MAX);
        assert_eq!(envs[0].net_tx_bytes, i64::MAX);
    }

    #[test]
    fn environment_overrides_login_user_and_network_inference() {
        let defaults = ParseDefaults {
            auto_snapshot: true,
            auto_stop: true,
            record_sessions: true,
        };
        let json = br#"[
            {"name":"on-box","status":"Stopped","type":"container","config":{
                "user.aibox.autosnap":"true","user.aibox.autostop":"false",
                "user.aibox.idlestop":"true","user.aibox.idlestop_ports":"true",
                "user.aibox.record":"false"
            }},
            {"name":"blank-box","status":"Stopped","type":"container","config":{
                "user.aibox.autosnap":"","user.aibox.autostop":""
            }},
            {"name":"off-box","status":"Stopped","type":"container","config":{
                "user.aibox.autosnap":"false","user.aibox.autostop":"nonsense"
            }},
            {"name":"nonsense-box","status":"Stopped","type":"container","config":{
                "user.aibox.autosnap":"nonsense"
            }}
        ]"#;
        let envs = parse(json, "", &mut CounterState::new(), 0, defaults, false);
        assert!(envs[0].auto_snapshot_enabled);
        assert!(!envs[0].auto_stop_on_critical);
        assert_eq!(envs[0].idle_stop_override, "true");
        assert!(envs[0].idle_stop_ignore_ports);
        assert!(!envs[0].record_enabled);
        assert!(envs[1].auto_snapshot_enabled);
        assert!(envs[1].auto_stop_on_critical);
        assert!(envs[1].record_enabled);
        assert!(!envs[2].auto_snapshot_enabled);
        assert!(!envs[2].auto_stop_on_critical);
        assert!(!envs[3].auto_snapshot_enabled);
        assert!(!effective_record_sessions(true, "false"));
        assert!(effective_record_sessions(true, ""));

        let users = br#"[
            {"name":"user-box","status":"Stopped","type":"container","config":{
                "user.aibox.user":"demo","user.aibox.uid":"1000","user.aibox.gid":"1001"}},
            {"name":"no-uid-box","status":"Stopped","type":"container","config":{
                "user.aibox.user":"demo"}},
            {"name":"bad-user-box","status":"Stopped","type":"container","config":{
                "user.aibox.user":"../root","user.aibox.uid":"1000"}}
        ]"#;
        let envs = parse(users, "", &mut CounterState::new(), 0, defaults, false);
        assert_eq!(envs[0].login_user, "demo");
        assert_eq!(envs[0].login_uid, 1000);
        assert_eq!(envs[0].login_gid, 1001);
        assert_eq!(envs[1].login_user, "");
        assert_eq!((envs[1].login_uid, envs[1].login_gid), (0, 0));
        assert_eq!(envs[2].login_user, "");
        assert_eq!((envs[2].login_uid, envs[2].login_gid), (0, 0));

        let net_json = br#"[
            {"name":"acl-box","status":"Stopped","type":"container","config":{},
             "devices":{"eth0":{"type":"nic","security.acls":"custom-acl"}}},
            {"name":"log-box","status":"Stopped","type":"container","config":{},
             "devices":{"eth0":{"type":"nic","security.acls":"aibox-log-log-box"}}},
            {"name":"none-box","status":"Stopped","type":"container","config":{},
             "devices":{"eth0":{"type":"none"}}},
            {"name":"plain-box","status":"Stopped","type":"container","config":{},
             "devices":{}},
            {"name":"forced-box","status":"Stopped","type":"container",
             "config":{"user.aibox.netmode":"offline"},
             "devices":{"eth0":{"type":"nic","security.acls":"custom-acl"}}},
            {"name":"forced-allow-box","status":"Stopped","type":"container",
             "config":{"user.aibox.netmode":"allowlist"},
             "devices":{"eth0":{"type":"none"}}}
        ]"#;
        let envs = parse(net_json, "", &mut CounterState::new(), 0, defaults, false);
        assert_eq!(envs[0].network_mode, "allowlist");
        assert_eq!(envs[1].network_mode, "online");
        assert_eq!(envs[2].network_mode, "offline");
        assert!(envs[2].network_blocked);
        assert_eq!(envs[3].network_mode, "online");
        assert_eq!(envs[4].network_mode, "offline");
        assert_eq!(envs[5].network_mode, "allowlist");
    }
}
