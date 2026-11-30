use crate::display::{
    detect_host_audio, detect_host_dbus, detect_host_devices, detect_host_session,
    set_audio_mode_script, set_dbus_mode_script, set_desktop_mode_script, set_extra_devices_script,
    AudioMode, DbusMode, DesktopMode, ExtraDeviceToggles,
};
use crate::incus::list::Environment;
use crate::network::acl::network_control_script;
use crate::network::allowlist::{parse_allowlist_entries, resolve_allowlist_cidrs, SystemResolver};
use crate::network::ports::add_port_forward_script_with_bind;
use crate::provision::autostart::{build_set_autostart_script, validate_autostart_options};
use crate::util::shell::shell_quote;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvManifest {
    pub name: String,
    pub os: String,
    pub preset: String,
    pub cpu: i32,
    pub memory: String,
    pub disk: String,
    pub swap: String,
    pub autostart: bool,
    pub autostart_priority: i32,
    pub autostart_delay: i32,
    pub desktop: bool,
    pub audio: String,
    pub dbus: bool,
    pub camera: bool,
    pub usb: bool,
    pub printer: bool,
    pub network_mode: String,
    pub network_allowlist: Vec<String>,
    pub secrets: Vec<String>,
    pub ports: Vec<String>,
    pub packages: Vec<String>,
}

impl Default for EnvManifest {
    fn default() -> Self {
        Self {
            name: String::new(),
            os: "archlinux".to_string(),
            preset: "gui".to_string(),
            cpu: 4,
            memory: "4GiB".to_string(),
            disk: "20GiB".to_string(),
            swap: "Off".to_string(),
            autostart: false,
            autostart_priority: 0,
            autostart_delay: 0,
            desktop: true,
            audio: "output".to_string(),
            dbus: true,
            camera: false,
            usb: false,
            printer: false,
            network_mode: "online".to_string(),
            network_allowlist: Vec::new(),
            secrets: Vec::new(),
            ports: Vec::new(),
            packages: Vec::new(),
        }
    }
}

/// Builds an [`EnvManifest`] snapshot from a live [`Environment`].
pub fn manifest_from_environment(env: &Environment) -> EnvManifest {
    let preset = if env.env_type.eq_ignore_ascii_case("VIRTUAL-MACHINE")
        || env.env_type.eq_ignore_ascii_case("VM")
    {
        "vm"
    } else if env.desktop_enabled || env.preset.to_ascii_lowercase().contains("desktop") {
        "gui"
    } else {
        "headless"
    };

    let allowlist = env
        .network_allowlist
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect();

    let ports = env
        .port_forwards
        .iter()
        .map(|p| {
            if p.lan_exposed {
                format!("0.0.0.0:{}:{}", p.host_port, p.guest_port)
            } else {
                format!("{}:{}", p.host_port, p.guest_port)
            }
        })
        .collect();

    EnvManifest {
        name: env.name.clone(),
        os: if env.os_name.is_empty() {
            "archlinux".to_string()
        } else {
            env.os_name.clone()
        },
        preset: preset.to_string(),
        cpu: env.cpu_cores.max(1),
        memory: if env.memory_limit.is_empty() || env.memory_limit == "Dynamic" {
            "4GiB".to_string()
        } else {
            env.memory_limit.clone()
        },
        disk: if env.disk_limit.is_empty() || env.disk_limit == "Shared" {
            "20GiB".to_string()
        } else {
            env.disk_limit.clone()
        },
        swap: if env.swap_limit.is_empty() {
            "Off".to_string()
        } else {
            env.swap_limit.clone()
        },
        autostart: env.boot_autostart,
        autostart_priority: env.boot_autostart_priority,
        autostart_delay: env.boot_autostart_delay,
        desktop: env.desktop_enabled,
        audio: if env.audio_mode.is_empty() {
            "off".to_string()
        } else {
            env.audio_mode.clone()
        },
        dbus: env.dbus_enabled,
        camera: env.camera_enabled,
        usb: env.usb_enabled,
        printer: env.printer_enabled,
        network_mode: if env.network_mode.is_empty() {
            "online".to_string()
        } else {
            env.network_mode.clone()
        },
        network_allowlist: allowlist,
        secrets: env.secret_names.clone(),
        ports,
        packages: Vec::new(),
    }
}

fn toml_quote(s: &str) -> String {
    let escaped = s
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t");
    format!("\"{escaped}\"")
}

fn toml_str_array(items: &[String]) -> String {
    let quoted: Vec<String> = items.iter().map(|i| toml_quote(i)).collect();
    format!("[{}]", quoted.join(", "))
}

/// Renders an [`EnvManifest`] into a declarative `aibox.toml` document.
pub fn render_manifest_toml(m: &EnvManifest) -> String {
    format!(
        "[environment]\n\
         name = {}\n\
         os = {}\n\
         preset = {}\n\
         packages = {}\n\
         \n\
         [resources]\n\
         cpu = {}\n\
         memory = {}\n\
         disk = {}\n\
         swap = {}\n\
         \n\
         [boot]\n\
         autostart = {}\n\
         priority = {}\n\
         delay = {}\n\
         \n\
         [integration]\n\
         desktop = {}\n\
         audio = {}\n\
         dbus = {}\n\
         camera = {}\n\
         usb = {}\n\
         printer = {}\n\
         \n\
         [network]\n\
         mode = {}\n\
         allowlist = {}\n\
         ports = {}\n\
         secrets = {}\n",
        toml_quote(&m.name),
        toml_quote(&m.os),
        toml_quote(&m.preset),
        toml_str_array(&m.packages),
        m.cpu,
        toml_quote(&m.memory),
        toml_quote(&m.disk),
        toml_quote(&m.swap),
        m.autostart,
        m.autostart_priority,
        m.autostart_delay,
        m.desktop,
        toml_quote(&m.audio),
        m.dbus,
        m.camera,
        m.usb,
        m.printer,
        toml_quote(&m.network_mode),
        toml_str_array(&m.network_allowlist),
        toml_str_array(&m.ports),
        toml_str_array(&m.secrets),
    )
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && in_double {
            escaped = true;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if ch == '#' && !in_double && !in_single {
            return &line[..idx];
        }
    }
    line
}

fn unquote_toml_str(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if let Some(inner) = trimmed.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => return Err("Unterminated escape in string.".to_string()),
                }
            } else {
                out.push(ch);
            }
        }
        Ok(out)
    } else if let Some(inner) = trimmed
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
    {
        Ok(inner.to_string())
    } else {
        Err(format!("Expected quoted string, got: {trimmed}"))
    }
}

fn parse_toml_bool(raw: &str) -> Result<bool, String> {
    match raw.trim() {
        "true" => Ok(true),
        "false" => Ok(false),
        other => Err(format!("Expected boolean, got: {other}")),
    }
}

fn parse_toml_str_array(raw: &str) -> Result<Vec<String>, String> {
    let trimmed = raw.trim();
    let inner = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .ok_or_else(|| format!("Expected array [...], got: {trimmed}"))?
        .trim();
    if inner.is_empty() {
        return Ok(Vec::new());
    }
    let mut items = Vec::new();
    let mut start = 0;
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in inner.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && in_double {
            escaped = true;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if ch == ',' && !in_double && !in_single {
            let part = inner[start..idx].trim();
            if !part.is_empty() {
                items.push(unquote_toml_str(part)?);
            }
            start = idx + 1;
        }
    }
    let tail = inner[start..].trim();
    if !tail.is_empty() {
        items.push(unquote_toml_str(tail)?);
    }
    Ok(items)
}

/// Parses an `aibox.toml` manifest string and validates required fields.
pub fn parse_manifest_toml(raw: &str) -> Result<EnvManifest, String> {
    let mut manifest = EnvManifest::default();
    let mut section = String::new();
    let mut seen_keys: std::collections::HashSet<(String, String)> =
        std::collections::HashSet::new();

    for (line_no, raw_line) in raw.lines().enumerate() {
        let line = strip_toml_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if let Some(sec) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            section = sec.trim().to_ascii_lowercase();
            continue;
        }
        let Some((key_raw, val_raw)) = line.split_once('=') else {
            return Err(format!("Line {}: expected key = value.", line_no + 1));
        };
        let key = key_raw.trim().to_ascii_lowercase();
        let val = val_raw.trim();

        // Keys at the root and under `[environment]` address the same field, so
        // both spellings must collide when repeated.
        let key_section = if section.is_empty() {
            "environment".to_string()
        } else {
            section.clone()
        };
        if !seen_keys.insert((key_section, key.clone())) {
            return Err(format!(
                "Line {}: duplicate key '{key}' in section '[{section}]'.",
                line_no + 1
            ));
        }

        match (section.as_str(), key.as_str()) {
            ("environment" | "", "name") => manifest.name = unquote_toml_str(val)?,
            ("environment" | "", "os") => manifest.os = unquote_toml_str(val)?,
            ("environment" | "", "preset") => manifest.preset = unquote_toml_str(val)?,
            ("environment" | "", "packages") => manifest.packages = parse_toml_str_array(val)?,
            ("resources", "cpu") => {
                manifest.cpu = val
                    .parse::<i32>()
                    .map_err(|_| format!("Invalid cpu integer: {val}"))?;
            }
            ("resources", "memory") => manifest.memory = unquote_toml_str(val)?,
            ("resources", "disk") => manifest.disk = unquote_toml_str(val)?,
            ("resources", "swap") => manifest.swap = unquote_toml_str(val)?,
            ("boot", "autostart") => manifest.autostart = parse_toml_bool(val)?,
            ("boot", "priority") => {
                manifest.autostart_priority = val
                    .parse::<i32>()
                    .map_err(|_| format!("Invalid priority integer: {val}"))?;
            }
            ("boot", "delay") => {
                manifest.autostart_delay = val
                    .parse::<i32>()
                    .map_err(|_| format!("Invalid delay integer: {val}"))?;
            }
            ("integration", "desktop") => manifest.desktop = parse_toml_bool(val)?,
            ("integration", "audio") => manifest.audio = unquote_toml_str(val)?,
            ("integration", "dbus") => manifest.dbus = parse_toml_bool(val)?,
            ("integration", "camera") => manifest.camera = parse_toml_bool(val)?,
            ("integration", "usb") => manifest.usb = parse_toml_bool(val)?,
            ("integration", "printer") => manifest.printer = parse_toml_bool(val)?,
            ("network", "mode") => manifest.network_mode = unquote_toml_str(val)?,
            ("network", "allowlist") => manifest.network_allowlist = parse_toml_str_array(val)?,
            ("network", "ports") => manifest.ports = parse_toml_str_array(val)?,
            ("network", "secrets") => manifest.secrets = parse_toml_str_array(val)?,
            _ => {
                return Err(format!(
                    "Line {}: unknown key '{key}' in section '[{section}]'.",
                    line_no + 1
                ));
            }
        }
    }

    let clean_name = manifest.name.trim();
    if clean_name.is_empty() {
        return Err("Manifest [environment].name cannot be empty.".to_string());
    }
    if clean_name.len() > 63
        || clean_name.starts_with('-')
        || clean_name.ends_with('-')
        || !clean_name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(format!(
            "Manifest [environment].name '{clean_name}' must be 1-63 alphanumeric/hyphen characters."
        ));
    }
    for spec in &manifest.ports {
        let (hp, gp, _) = parse_manifest_port_spec(spec)?;
        if !(1024..=65535).contains(&hp) {
            return Err(format!(
                "Host port {hp} in '{spec}' must be between 1024 and 65535."
            ));
        }
        if !(1..=65535).contains(&gp) {
            return Err(format!(
                "Guest port {gp} in '{spec}' must be between 1 and 65535."
            ));
        }
    }
    if manifest.cpu < 1 {
        return Err("Manifest [resources].cpu must be at least 1.".to_string());
    }
    if !matches!(
        manifest.audio.trim().to_ascii_lowercase().as_str(),
        "off" | "output" | "full" | "mic"
    ) {
        return Err(format!(
            "Manifest [integration].audio must be off, output, or full (got '{}').",
            manifest.audio
        ));
    }
    if !matches!(
        manifest.network_mode.trim().to_ascii_lowercase().as_str(),
        "online" | "offline" | "allowlist"
    ) {
        return Err(format!(
            "Manifest [network].mode must be online, offline, or allowlist (got '{}').",
            manifest.network_mode
        ));
    }
    validate_autostart_options(manifest.autostart_priority, manifest.autostart_delay)?;

    Ok(manifest)
}

/// Parses a port spec like `"3000"`, `"3000:80"`, or `"0.0.0.0:3000:80"` into `(host_port, guest_port, bind_lan)`.
pub fn parse_manifest_port_spec(spec: &str) -> Result<(i32, i32, bool), String> {
    let parts: Vec<&str> = spec.trim().split(':').collect();
    match parts.as_slice() {
        [single] => {
            let port = single
                .parse::<i32>()
                .map_err(|_| format!("Invalid port spec: '{spec}'."))?;
            Ok((port, port, false))
        }
        [host, guest] => {
            let host_port = host
                .parse::<i32>()
                .map_err(|_| format!("Invalid host port in '{spec}'."))?;
            let guest_port = guest
                .parse::<i32>()
                .map_err(|_| format!("Invalid guest port in '{spec}'."))?;
            Ok((host_port, guest_port, false))
        }
        [bind, host, guest] => {
            let bind_lan = *bind == "0.0.0.0";
            if !bind_lan && *bind != "127.0.0.1" {
                return Err(format!("Unsupported bind address '{bind}' in '{spec}'."));
            }
            let host_port = host
                .parse::<i32>()
                .map_err(|_| format!("Invalid host port in '{spec}'."))?;
            let guest_port = guest
                .parse::<i32>()
                .map_err(|_| format!("Invalid guest port in '{spec}'."))?;
            Ok((host_port, guest_port, bind_lan))
        }
        _ => Err(format!("Invalid port spec: '{spec}'.")),
    }
}

/// Builds an idempotent reconciliation script applying boot, integration, port,
/// and package settings from `manifest`.
pub fn reconcile_manifest_script(manifest: &EnvManifest, existing_ports: &[i32]) -> String {
    let mut parts = Vec::new();
    parts.push("set -euo pipefail".to_string());
    parts.push(build_set_autostart_script(
        &manifest.name,
        manifest.autostart,
        manifest.autostart_priority,
        manifest.autostart_delay,
    ));

    if !manifest.preset.eq_ignore_ascii_case("vm") {
        parts.push(set_desktop_mode_script(
            &manifest.name,
            DesktopMode::from_enabled(manifest.desktop),
            &detect_host_session(),
        ));
        parts.push(set_audio_mode_script(
            &manifest.name,
            AudioMode::parse(&manifest.audio),
            &detect_host_audio(),
        ));
        parts.push(set_dbus_mode_script(
            &manifest.name,
            DbusMode::from_enabled(manifest.dbus),
            &detect_host_dbus(),
        ));
        parts.push(set_extra_devices_script(
            &manifest.name,
            &ExtraDeviceToggles::from_envs(manifest.camera, manifest.usb, manifest.printer),
            &detect_host_devices(),
        ));
    }

    let quoted_name = shell_quote(&manifest.name);
    let net_mode = manifest.network_mode.trim().to_ascii_lowercase();
    let allowlist_raw = manifest.network_allowlist.join(", ");
    let resolved_cidrs = if net_mode == "allowlist" {
        let entries = parse_allowlist_entries(&allowlist_raw);
        resolve_allowlist_cidrs(&entries, &SystemResolver).0
    } else {
        Vec::new()
    };
    parts.push(network_control_script(
        &manifest.name,
        &net_mode,
        &allowlist_raw,
        &resolved_cidrs,
        false,
    ));

    if manifest.secrets.is_empty() {
        parts.push(format!(
            "incus config unset {quoted_name} user.aibox.secrets >/dev/null 2>&1 || true"
        ));
    } else {
        let quoted_secrets = shell_quote(&manifest.secrets.join(","));
        parts.push(format!(
            "incus config set {quoted_name} user.aibox.secrets={quoted_secrets}"
        ));
    }

    for spec in &manifest.ports {
        if let Ok((host_port, guest_port, bind_lan)) = parse_manifest_port_spec(spec) {
            if !existing_ports.contains(&host_port) {
                parts.push(add_port_forward_script_with_bind(
                    &manifest.name,
                    host_port,
                    guest_port,
                    bind_lan,
                ));
            }
        }
    }

    if !manifest.packages.is_empty() {
        let quoted_packages: Vec<String> = manifest
            .packages
            .iter()
            .map(|package| shell_quote(package))
            .collect();
        let pkg_list = quoted_packages.join(" ");
        let inner = format!(
            "if command -v pacman >/dev/null 2>&1; then \
               pacman -S --noconfirm --needed {pkg_list}; \
             elif command -v apt-get >/dev/null 2>&1; then \
               apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y {pkg_list}; \
             elif command -v apk >/dev/null 2>&1; then \
               apk add --no-cache {pkg_list}; \
             fi"
        );
        parts.push(format!(
            "if [ \"$(incus info {quoted_name} | awk '/^Status:/ {{print $2}}')\" != \"RUNNING\" ]; then incus start {quoted_name}; fi"
        ));
        parts.push(format!(
            "incus exec {quoted_name} -- sh -c {}",
            shell_quote(&inner)
        ));
    }

    parts.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::incus::list::ParseDefaults;

    #[test]
    fn manifest_toml_round_trips_and_validates() {
        let mut m = EnvManifest {
            name: "srv-api".to_string(),
            os: "archlinux".to_string(),
            preset: "gui".to_string(),
            cpu: 4,
            memory: "8GiB".to_string(),
            disk: "40GiB".to_string(),
            swap: "Off".to_string(),
            autostart: true,
            autostart_priority: 20,
            autostart_delay: 5,
            desktop: false,
            audio: "off".to_string(),
            dbus: false,
            camera: false,
            usb: false,
            printer: false,
            network_mode: "allowlist".to_string(),
            network_allowlist: vec!["github.com".to_string(), "1.1.1.1".to_string()],
            secrets: vec!["GITHUB_TOKEN".to_string()],
            ports: vec!["3000:8000".to_string(), "0.0.0.0:8080:80".to_string()],
            packages: vec!["nginx".to_string(), "curl".to_string()],
        };
        let toml = render_manifest_toml(&m);
        let parsed = parse_manifest_toml(&toml).expect("parse round-trip");
        assert_eq!(parsed, m);

        m.name.clear();
        let bad_toml = render_manifest_toml(&m);
        assert!(parse_manifest_toml(&bad_toml).is_err());

        assert!(
            parse_manifest_toml("[environment]\nname = \"x\"\n[network]\nmode = \"bogus\"")
                .is_err()
        );
        assert!(parse_manifest_toml(
            "[environment]\nname = \"x\"\n[integration]\naudio = \"bogus\""
        )
        .is_err());
    }

    #[test]
    fn reconcile_script_skips_existing_ports_and_installs_packages() {
        let m = EnvManifest {
            name: "srv-api".to_string(),
            autostart: true,
            ports: vec!["3000:8000".to_string(), "8080:80".to_string()],
            packages: vec!["nginx".to_string()],
            ..EnvManifest::default()
        };
        let script = reconcile_manifest_script(&m, &[3000]);
        assert!(script.contains("boot.autostart=true"));
        assert!(!script.contains("fwd-3000"));
        assert!(script.contains("fwd-8080"));
        assert!(script.contains("pacman -S --noconfirm --needed"));
        assert!(script.contains("nginx"));

        let sq = parse_manifest_toml(
            "[environment]\nname = 'app-1' # comment\npackages = ['a,b', 'c#d']\n",
        )
        .expect("single-quoted manifest");
        assert_eq!(sq.name, "app-1");
        assert_eq!(sq.packages, vec!["a,b".to_string(), "c#d".to_string()]);
        assert!(parse_manifest_toml("[environment]\nname = \"-bad\"").is_err());
        assert!(
            parse_manifest_toml("[environment]\nname = \"ok\"\n[network]\nports = [\"80\"]")
                .is_err()
        );
    }

    #[test]
    fn duplicate_manifest_keys_are_rejected() {
        let dup_name = "[environment]\nname = \"one\"\nname = \"two\"\n";
        let err = parse_manifest_toml(dup_name).expect_err("duplicate name");
        assert!(err.contains("duplicate key 'name'"), "{err}");

        let dup_section_key =
            "[environment]\nname = \"one\"\n[resources]\ncpu = 2\n[resources]\ncpu = 4\n";
        let err = parse_manifest_toml(dup_section_key).expect_err("duplicate cpu");
        assert!(err.contains("duplicate key 'cpu'"), "{err}");

        let split_sections = "[environment]\nname = \"one\"\n[environment]\nos = \"archlinux\"\n";
        assert!(parse_manifest_toml(split_sections).is_ok());
    }

    fn environments_from_json(raw: &str) -> Vec<Environment> {
        crate::incus::list::parse_checked(
            raw.as_bytes(),
            "/tmp/workspaces",
            &mut crate::incus::list::CounterState::new(),
            0,
            ParseDefaults::default(),
            false,
        )
        .expect("parse environments")
    }

    #[test]
    fn manifest_from_environment_covers_vm_gui_fallbacks_and_port_bindings() {
        let raw = r#"[
            {"name":"vm1","type":"virtual-machine","status":"Stopped","config":{},"devices":{},"snapshots":[]},
            {"name":"gui1","type":"container","status":"Running","config":{"user.aibox.desktop":"on"},"devices":{},"snapshots":[]},
            {"name":"head1","type":"container","status":"Stopped","config":{"user.aibox.preset":"headless"},"devices":{},"snapshots":[]},
            {"name":"bare1","type":"container","status":"Stopped","config":{},"devices":{},"snapshots":[]},
            {"name":"ports1","type":"container","status":"Running","config":{},"devices":{
                "fwd-3000":{"type":"proxy","listen":"tcp:127.0.0.1:3000","connect":"tcp:127.0.0.1:8000"},
                "fwd-8080":{"type":"proxy","listen":"tcp:0.0.0.0:8080","connect":"tcp:127.0.0.1:80"}
            },"snapshots":[]}
        ]"#;
        let envs = environments_from_json(raw);
        assert_eq!(envs.len(), 5);

        let vm = manifest_from_environment(&envs[0]);
        assert_eq!(vm.preset, "vm");
        assert_eq!(vm.os, "Linux Environment");
        assert_eq!(vm.memory, "4GiB");
        assert_eq!(vm.disk, "20GiB");
        assert_eq!(vm.swap, "Off");
        assert_eq!(vm.audio, "off");
        assert_eq!(vm.network_mode, "online");

        let gui = manifest_from_environment(&envs[1]);
        assert_eq!(gui.preset, "gui");
        let headless = manifest_from_environment(&envs[2]);
        assert_eq!(headless.preset, "headless");

        let bare = manifest_from_environment(&envs[3]);
        assert_eq!(bare.name, "bare1");
        assert!(bare.cpu >= 1);

        let ports = manifest_from_environment(&envs[4]);
        assert!(ports.ports.contains(&"3000:8000".to_string()));
        assert!(ports.ports.contains(&"0.0.0.0:8080:80".to_string()));
    }

    #[test]
    fn manifest_toml_parsing_rejects_malformed_scalars_and_arrays() {
        let no_equals = parse_manifest_toml("[environment]\nname\n");
        assert!(no_equals.is_err());
        assert!(no_equals.unwrap_err().contains("expected key = value"));

        let unknown = parse_manifest_toml("[environment]\nname = \"x\"\nbogus = 1\n");
        assert!(unknown.unwrap_err().contains("unknown key 'bogus'"));

        for bad in [
            "[environment]\nname = \"x\"\n[resources]\ncpu = \"four\"\n",
            "[environment]\nname = \"x\"\n[boot]\npriority = \"high\"\n",
            "[environment]\nname = \"x\"\n[boot]\ndelay = \"late\"\n",
            "[environment]\nname = \"x\"\n[boot]\nautostart = yes\n",
            "[environment]\nname = x\n",
            "[environment]\nname = \"unterminated\\",
            "[environment]\nname = \"x\"\n[environment]\npackages = not-an-array\n",
            "[environment]\nname = \"x-\"\n",
            "[environment]\nname = \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"\n",
            "[environment]\nname = \"x\"\n[boot]\npriority = -1\n",
        ] {
            assert!(parse_manifest_toml(bad).is_err(), "expected rejection: {bad}");
        }

        let escaped = parse_manifest_toml(
            "[environment]\nname = 'app-1' # comment\npackages = [\"a,b\", 'c#d', \"e\\\"f\", \"g\\nh\"] # trailing\n",
        )
        .expect("escaped strings and comments");
        assert_eq!(escaped.name, "app-1");
        assert_eq!(
            escaped.packages,
            vec!["a,b", "c#d", "e\"f", "g\nh"]
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>()
        );

        let unknown_escape =
            parse_manifest_toml("[environment]\nname = \"app-1\"\npackages = [\"a\\qb\"]\n")
                .expect("unknown escapes are preserved");
        assert_eq!(unknown_escape.packages, vec!["a\\qb".to_string()]);
    }

    #[test]
    fn manifest_port_specs_and_bounds_reject_invalid_values() {
        for spec in [
            "80:not-a-port",
            "not-a-host:80",
            "1.2.3.4:3000:80",
            "3000:80:extra",
        ] {
            assert!(parse_manifest_port_spec(spec).is_err(), "spec: {spec}");
        }
        assert_eq!(
            parse_manifest_port_spec("0.0.0.0:3000:80").expect("lan bind"),
            (3000, 80, true)
        );
        assert_eq!(
            parse_manifest_port_spec("127.0.0.1:3000:80").expect("loopback bind"),
            (3000, 80, false)
        );
        assert_eq!(
            parse_manifest_port_spec("3000").expect("single"),
            (3000, 3000, false)
        );

        for ports in ["[\"80:80\"]", "[\"3000:0\"]", "[\"70000:80\"]"] {
            let raw = format!("[environment]\nname = \"x\"\n[network]\nports = {ports}\n");
            assert!(parse_manifest_toml(&raw).is_err(), "ports: {ports}");
        }
    }

    #[test]
    fn reconcile_script_covers_vm_allowlist_secrets_and_new_ports() {
        let vm = EnvManifest {
            name: "vm1".to_string(),
            preset: "vm".to_string(),
            ..EnvManifest::default()
        };
        let vm_script = reconcile_manifest_script(&vm, &[]);
        assert!(!vm_script.contains("user.aibox.desktop"));
        assert!(!vm_script.contains("user.aibox.dbus"));
        assert!(vm_script.contains("user.aibox.secrets"));

        let managed = EnvManifest {
            name: "app".to_string(),
            network_mode: "allowlist".to_string(),
            network_allowlist: vec!["1.1.1.1".to_string()],
            secrets: vec!["API_TOKEN".to_string()],
            ports: vec!["3000:8000".to_string()],
            ..EnvManifest::default()
        };
        let script = reconcile_manifest_script(&managed, &[]);
        assert!(script.contains("1.1.1.1/32"));
        assert!(script.contains("user.aibox.secrets='API_TOKEN'"));
        assert!(script.contains("fwd-3000"));
    }
}
