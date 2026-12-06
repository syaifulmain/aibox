//! Optional tool packs a caller may pre-install while provisioning.
//!
//! A pack is a bundle of guest packages that only some environments need (the
//! screenshot stack is useless for a backend-only container). Environments are
//! therefore created without any pack, and the caller opts in per pack either
//! at create time or later through the pack's own command.

use serde::Serialize;

/// Pack that provides the `aibox capture` display and screenshot stack.
pub const CAPTURE_TOOL_PACK_ID: &str = "capture";

/// One optional tool pack and the packages it needs per package manager.
#[derive(Debug, Clone, Copy)]
pub struct ToolPack {
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    /// Binaries that prove the pack is already installed.
    pub probe_tools: &'static [&'static str],
    pub apt_packages: &'static [&'static str],
    pub pacman_packages: &'static [&'static str],
    pub dnf_packages: &'static [&'static str],
    pub apk_packages: &'static [&'static str],
}

/// Catalog shown in the create dialog, in display order.
pub const TOOL_PACKS: &[ToolPack] = &[ToolPack {
    id: CAPTURE_TOOL_PACK_ID,
    title: "Screenshot & GUI capture",
    description: "Xvfb, openbox, xdotool, ImageMagick, sway, and grim for aibox capture. Several hundred packages, minutes to install.",
    probe_tools: &["Xvfb", "openbox", "xdotool", "convert", "identify", "grim"],
    apt_packages: &["xvfb", "openbox", "xdotool", "imagemagick", "sway", "grim", "dbus"],
    pacman_packages: &[
        "xorg-server-xvfb",
        "openbox",
        "xdotool",
        "imagemagick",
        "sway",
        "grim",
        "dbus",
    ],
    dnf_packages: &[
        "xorg-x11-server-Xvfb",
        "openbox",
        "xdotool",
        "ImageMagick",
        "sway",
        "grim",
        "dbus-tools",
    ],
    apk_packages: &["xvfb", "openbox", "xdotool", "imagemagick", "sway", "grim", "dbus"],
}];

/// Catalog entry as the GUI reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolPackView {
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
}

pub fn tool_pack_views() -> Vec<ToolPackView> {
    TOOL_PACKS
        .iter()
        .map(|pack| ToolPackView {
            id: pack.id,
            title: pack.title,
            description: pack.description,
        })
        .collect()
}

pub fn find_tool_pack(pack_id: &str) -> Option<&'static ToolPack> {
    let trimmed = pack_id.trim();
    TOOL_PACKS.iter().find(|pack| pack.id == trimmed)
}

/// Keeps the ids that name a real pack, in catalog order.
pub fn resolve_tool_packs(pack_ids: &[String]) -> Vec<&'static ToolPack> {
    TOOL_PACKS
        .iter()
        .filter(|pack| pack_ids.iter().any(|id| id.trim() == pack.id))
        .collect()
}

fn union_packages(
    packs: &[&'static ToolPack],
    packages: fn(&ToolPack) -> &'static [&'static str],
) -> String {
    let mut names: Vec<&str> = Vec::new();
    for pack in packs {
        for name in packages(pack) {
            if !names.contains(name) {
                names.push(name);
            }
        }
    }
    names.join(" ")
}

/// Package list a given manager installs for one pack.
type PackPackages = fn(&ToolPack) -> &'static [&'static str];

/// One package manager, its install command, and the column it consumes.
type PackageManager = (&'static str, &'static str, PackPackages);

/// Shell snippet that installs the given packs, skipping the work when every
/// probe tool is already present.
///
/// Every command tolerates failure: a pack is a convenience, so a missing
/// mirror must never fail the caller.
pub fn build_tool_pack_install_script(pack_ids: &[String]) -> String {
    let packs = resolve_tool_packs(pack_ids);
    if packs.is_empty() {
        return String::new();
    }

    let mut probes: Vec<&str> = Vec::new();
    for pack in &packs {
        for tool in pack.probe_tools {
            if !probes.contains(tool) {
                probes.push(tool);
            }
        }
    }

    let managers: [PackageManager; 5] = [
        ("apt-get", "apt-get install -y -qq", |pack| {
            pack.apt_packages
        }),
        ("pacman", "pacman -Sy --noconfirm --needed", |pack| {
            pack.pacman_packages
        }),
        ("dnf", "dnf install -y", |pack| pack.dnf_packages),
        ("microdnf", "microdnf install -y", |pack| pack.dnf_packages),
        ("apk", "apk add --no-cache", |pack| pack.apk_packages),
    ];

    let mut script = String::from("MISSING=0\nfor tool in");
    for tool in probes {
        script.push(' ');
        script.push_str(tool);
    }
    script.push_str("; do\n    command -v \"$tool\" >/dev/null 2>&1 || MISSING=1\ndone\n");
    script.push_str("if [ \"$MISSING\" = \"1\" ]; then\n");

    for (index, (manager, install, packages)) in managers.iter().enumerate() {
        let keyword = if index == 0 { "if" } else { "elif" };
        script.push_str(&format!(
            "    {keyword} command -v {manager} >/dev/null 2>&1; then\n"
        ));
        if *manager == "apt-get" {
            script.push_str(
                "        DEBIAN_FRONTEND=noninteractive apt-get update -qq >/dev/null 2>&1 || true\n",
            );
        }
        script.push_str(&format!(
            "        {install} {} >/dev/null 2>&1 || echo \"aibox: optional tooling install failed; retry when the network is reachable\" >&2\n",
            union_packages(&packs, *packages)
        ));
    }
    script.push_str(
        "    else\n        echo \"aibox: no supported package manager for optional tooling\" >&2\n    fi\nfi\n",
    );
    script
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn catalog_exposes_the_capture_pack_with_a_description_per_pack() {
        let views = tool_pack_views();
        assert_eq!(views.len(), TOOL_PACKS.len());
        let capture = views
            .iter()
            .find(|view| view.id == CAPTURE_TOOL_PACK_ID)
            .expect("capture pack in catalog");
        assert!(!capture.title.is_empty());
        assert!(!capture.description.is_empty());
        for view in &views {
            assert!(
                !view.description.is_empty(),
                "pack '{}' needs a description for the picker",
                view.id
            );
        }
    }

    #[test]
    fn unknown_pack_ids_resolve_to_nothing() {
        assert!(resolve_tool_packs(&ids(&["nope"])).is_empty());
        assert_eq!(
            resolve_tool_packs(&ids(&["nope", "capture"])).len(),
            1,
            "known ids still resolve"
        );
    }

    #[test]
    fn install_script_stays_empty_without_a_known_pack() {
        assert!(build_tool_pack_install_script(&[]).is_empty());
        assert!(build_tool_pack_install_script(&ids(&["nope"])).is_empty());
    }

    #[test]
    fn install_script_probes_first_and_covers_every_package_manager() {
        let script = build_tool_pack_install_script(&ids(&[CAPTURE_TOOL_PACK_ID]));
        assert!(script.starts_with("MISSING=0\n"), "{script}");
        for tool in ["Xvfb", "openbox", "xdotool", "convert", "identify", "grim"] {
            assert!(script.contains(tool), "missing probe for {tool}");
        }
        for manager in ["apt-get", "pacman", "dnf", "microdnf", "apk"] {
            assert!(script.contains(manager), "missing {manager}");
        }
        assert!(script.contains("elif command -v pacman"), "{script}");
        assert!(
            script.contains("imagemagick") && script.contains("ImageMagick"),
            "each manager gets its own package names: {script}"
        );
        // A failing install must not stop the caller.
        assert!(script.contains("|| echo \"aibox: optional tooling install failed"));
    }

    #[test]
    fn install_script_survives_shell_quoting() {
        let script = build_tool_pack_install_script(&ids(&[CAPTURE_TOOL_PACK_ID]));
        let dir = std::env::temp_dir().join(format!(
            "aibox-tooling-{}",
            std::process::id() as u64 + script.len() as u64
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("install.sh");
        std::fs::write(&path, &script).expect("write script");
        let status = std::process::Command::new("/bin/sh")
            .arg("-n")
            .arg(&path)
            .status()
            .expect("sh -n");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            status.success(),
            "installer must be valid POSIX sh: {script}"
        );
    }
}
