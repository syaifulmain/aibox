//! Root access for environments created with the `home`/`root` layout.
//!
//! `Root Files` used to start a localhost SFTP listener. Those environments
//! instead bind-mount the instance root filesystem out of the Incus storage pool
//! onto `<env>/root`, so browsing the container's `/` is a plain host folder:
//! no network, no URL, and it disappears again when the mount is turned off.
//!
//! The storage pool is root-only, so AIBox writes a script into its state
//! directory and runs it through a terminal `sudo` prompt, exactly like the
//! existing admin delete flow. Mount state is read from `/proc/self/mountinfo`,
//! so the toggle reflects the real kernel state instead of a saved flag.

use std::fs;
use std::path::Path;

use crate::util::paths::{atomic_write_with_mode, clean_path};
use crate::util::shell::shell_quote;

/// Name of the generated script inside the state directory.
pub const ROOT_ACCESS_SCRIPT_NAME: &str = "root-access.sh";

/// `<env>/root` next to the `<env>/home` workspace folder.
pub fn root_mount_target(workspace_path: &str) -> Option<String> {
    let trimmed = workspace_path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parent = Path::new(trimmed.trim_end_matches('/')).parent()?;
    Some(clean_path(&format!("{}/root", parent.to_string_lossy())))
}

/// Host path of the container root filesystem inside the Incus storage pool.
///
/// Only the dir/btrfs/zfs drivers keep a per-instance `rootfs` directory; VMs
/// store a disk image, so they have nothing to bind-mount.
pub fn container_rootfs_path(pool: &str, name: &str) -> Option<String> {
    if !is_safe_component(pool) || !is_safe_component(name) {
        return None;
    }
    let incus_dir = std::env::var_os("INCUS_DIR")
        .map(|value| value.to_string_lossy().trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "/var/lib/incus".to_string());
    Some(clean_path(&format!(
        "{incus_dir}/storage-pools/{pool}/containers/{name}/rootfs"
    )))
}

fn is_safe_component(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && !value.contains('/')
        && !value.contains('\0')
}

/// Mount points listed in `/proc/self/mountinfo` output.
pub fn parse_mount_targets(mountinfo: &str) -> Vec<String> {
    mountinfo
        .lines()
        .filter_map(|line| line.split_whitespace().nth(4))
        .map(unescape_mountinfo)
        .collect()
}

/// `mountinfo` escapes spaces and tabs in the mount point (`\040`, `\011`).
fn unescape_mountinfo(field: &str) -> String {
    field
        .replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\012", "\n")
        .replace("\\134", "\\")
}

/// True when `target` is currently a mount point.
pub fn is_mounted(mountinfo: &str, target: &str) -> bool {
    let clean_target = clean_path(target.trim());
    parse_mount_targets(mountinfo).contains(&clean_target)
}

/// Reads the host mount table; a missing `/proc` entry means "not mounted".
pub fn root_mount_active(target: &str) -> bool {
    fs::read_to_string("/proc/self/mountinfo")
        .map(|mountinfo| is_mounted(&mountinfo, target))
        .unwrap_or(false)
}

/// Terminal command that runs the generated script with a `sudo` prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootAccessPlan {
    pub title: String,
    pub command: String,
}

/// Script and terminal command that bind-mounts the instance root filesystem.
pub fn prepare_enable_root_access(
    state_dir: &str,
    name: &str,
    pool: &str,
    target: &str,
    has_sudo: bool,
) -> Result<RootAccessPlan, String> {
    let clean_target = validate_target(target)?;
    let rootfs = container_rootfs_path(pool, name)
        .ok_or_else(|| format!("'{name}' is not a container on the '{pool}' pool."))?;
    let script = format!(
        "set -eu\n\
         ROOTFS={rootfs}\n\
         TARGET={target}\n\
         if mountpoint -q \"$TARGET\" 2>/dev/null; then\n    \
             echo \"AIBox: root access is already enabled for '{name}'.\"\n    \
             exit 0\n\
         fi\n\
         if [ ! -d \"$ROOTFS\" ]; then\n    \
             echo \"AIBox: {rootfs} is missing; this environment keeps its root filesystem outside an Incus directory pool.\" >&2\n    \
             exit 1\n\
         fi\n\
         mkdir -p \"$TARGET\"\n\
         mount --bind \"$ROOTFS\" \"$TARGET\"\n\
         echo \"AIBox: root access enabled at $TARGET\"\n",
        rootfs = shell_quote(&rootfs),
        target = shell_quote(&clean_target),
    );
    build_plan(
        state_dir,
        &format!("Enabling root access for '{name}'"),
        &script,
        "root access enabled",
        has_sudo,
    )
}

/// Script and terminal command that unmounts the instance root filesystem.
pub fn prepare_disable_root_access(
    state_dir: &str,
    name: &str,
    target: &str,
    has_sudo: bool,
) -> Result<RootAccessPlan, String> {
    let clean_target = validate_target(target)?;
    let script = format!(
        "set -eu\n\
         TARGET={target}\n\
         if ! mountpoint -q \"$TARGET\" 2>/dev/null; then\n    \
             echo \"AIBox: root access is already off for '{name}'.\"\n    \
             exit 0\n\
         fi\n\
         umount \"$TARGET\"\n\
         echo \"AIBox: root access disabled for '{name}'\"\n",
        target = shell_quote(&clean_target),
    );
    build_plan(
        state_dir,
        &format!("Disabling root access for '{name}'"),
        &script,
        "root access disabled",
        has_sudo,
    )
}

fn validate_target(target: &str) -> Result<String, String> {
    let clean = clean_path(target.trim());
    if clean.is_empty() || !clean.starts_with('/') {
        return Err("Root access needs an absolute target folder.".to_string());
    }
    if !clean.ends_with("/root") {
        return Err(format!(
            "Root access must target the environment's 'root' folder, got '{clean}'."
        ));
    }
    if clean.contains('\0') {
        return Err("Root access target contains an invalid character.".to_string());
    }
    Ok(clean)
}

fn build_plan(
    state_dir: &str,
    title: &str,
    script: &str,
    success_label: &str,
    has_sudo: bool,
) -> Result<RootAccessPlan, String> {
    if !has_sudo {
        return Err("sudo is not available on this system.".to_string());
    }
    let script_path = format!("{state_dir}/{ROOT_ACCESS_SCRIPT_NAME}");
    if fs::create_dir_all(state_dir).is_err() {
        return Err(format!(
            "Could not write the root access script to {script_path}."
        ));
    }
    if atomic_write_with_mode(Path::new(&script_path), script.as_bytes(), Some(0o700)).is_err() {
        return Err(format!(
            "Could not write the root access script to {script_path}."
        ));
    }
    let q_script = shell_quote(&script_path);
    let command = format!(
        "sudo -- sh {q_script}; RC=$?; echo; \
         if [ $RC -eq 0 ]; then echo 'AIBox: {success_label}.'; \
         else echo 'AIBox: root access change failed.'; fi; \
         echo 'Press Enter to close...'; read -r _"
    );
    Ok(RootAccessPlan {
        title: title.to_string(),
        command,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_mount_target_sits_beside_the_home_folder() {
        assert_eq!(
            root_mount_target("/home/user/aibox/workspaces/box/home").as_deref(),
            Some("/home/user/aibox/workspaces/box/root")
        );
        assert_eq!(
            root_mount_target("/home/user/aibox/workspaces/box/home/").as_deref(),
            Some("/home/user/aibox/workspaces/box/root")
        );
        assert_eq!(root_mount_target("  "), None);
    }

    #[test]
    fn container_rootfs_path_rejects_unsafe_components() {
        assert_eq!(
            container_rootfs_path("default", "box").as_deref(),
            Some("/var/lib/incus/storage-pools/default/containers/box/rootfs")
        );
        assert_eq!(container_rootfs_path("../pool", "box"), None);
        assert_eq!(container_rootfs_path("default", "bo/x"), None);
        assert_eq!(container_rootfs_path("default", ".."), None);
    }

    #[test]
    fn mountinfo_parsing_unescapes_and_matches_the_mount_point() {
        let mountinfo = "36 25 0:32 / /proc rw,nosuid - proc proc rw\n\
                         4200 36 0:60 / /home/user/aibox/workspaces/box/root rw - /dev/sda1 btrfs rw\n\
                         4300 36 0:61 / /home/user/spaced\\040dir rw - tmpfs tmpfs rw\n";
        let targets = parse_mount_targets(mountinfo);
        assert!(targets.contains(&"/proc".to_string()));
        assert!(targets.contains(&"/home/user/spaced dir".to_string()));
        assert!(is_mounted(
            mountinfo,
            "/home/user/aibox/workspaces/box/root"
        ));
        assert!(is_mounted(
            mountinfo,
            "/home/user/aibox/workspaces/box/root/"
        ));
        assert!(!is_mounted(
            mountinfo,
            "/home/user/aibox/workspaces/box/home"
        ));
    }

    #[test]
    fn enable_plan_requires_sudo_and_quotes_paths() {
        let state = std::env::temp_dir().join(format!("aibox-root-access-{}", std::process::id()));
        let state_text = state.to_string_lossy().to_string();
        let err = prepare_enable_root_access(
            &state_text,
            "box",
            "default",
            "/home/user/ws/box/root",
            false,
        )
        .expect_err("sudo is required");
        assert!(err.contains("sudo"));

        let plan = prepare_enable_root_access(
            &state_text,
            "box",
            "default",
            "/home/user/ws/bo'x/root",
            true,
        )
        .expect("plan");
        assert!(plan.title.contains("box"));
        assert!(plan.command.contains("sudo -- sh"));
        let script = fs::read_to_string(format!("{state_text}/{ROOT_ACCESS_SCRIPT_NAME}"))
            .expect("script written");
        assert!(script.contains("mount --bind"));
        assert!(script.contains("bo"), "script: {script}");
        assert!(script.contains("/root'"));
        // The generated script must stay valid shell.
        let status = std::process::Command::new("sh")
            .args(["-n", &format!("{state_text}/{ROOT_ACCESS_SCRIPT_NAME}")])
            .status()
            .expect("run sh -n");
        assert!(status.success());
        let _ = fs::remove_dir_all(&state);
    }

    #[test]
    fn disable_plan_refuses_targets_outside_a_root_folder() {
        let state =
            std::env::temp_dir().join(format!("aibox-root-access-off-{}", std::process::id()));
        let state_text = state.to_string_lossy().to_string();
        let err = prepare_disable_root_access(&state_text, "box", "/home/user/ws/box/home", true)
            .expect_err("wrong target");
        assert!(err.contains("root"));
        let plan = prepare_disable_root_access(&state_text, "box", "/home/user/ws/box/root", true)
            .expect("plan");
        assert!(plan.command.contains("sudo -- sh"));
        let _ = fs::remove_dir_all(&state);
    }
}
