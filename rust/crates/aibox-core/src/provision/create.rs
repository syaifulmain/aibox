use crate::config::defaults::{OsEntry, Preset};
use crate::display::{
    apply_appearance_devices_script, build_appearance_plan, build_audio_plan, build_dbus_plan,
    build_desktop_plan, combine_scripts, detect_host_appearance, detect_host_audio,
    detect_host_dbus, detect_host_session, download_dir_script, set_audio_mode_script,
    set_dbus_mode_script, set_desktop_mode_script, set_extra_devices_script, AudioMode, DbusMode,
    DesktopMode, ExtraDeviceToggles, HostAudio, HostDbus, HostDevices, HostSession,
};
use crate::provision::capture::build_capture_helper_setup_snippet;
use crate::provision::templates::{
    build_rollback_trap_snippet, render_template, CREATE_SCRIPT_TEMPLATE,
};
use crate::provision::tooling::build_tool_pack_install_script;
use crate::provision::user::{
    build_create_user_snippet, validate_login_username, NewUserSpec, HOME_BOOTSTRAP_SNIPPET,
};
use crate::provision::{
    is_valid_size_spec, swap_config_value, validate_limits, validate_new_environment_name,
    validate_swap_limit, ProvisionError, ResourceQuotasSpec, MAX_CPU_CORES, MIN_CPU_CORES,
    WORKSPACE_LAYOUT_HOME, WORKSPACE_LAYOUT_KEY,
};
use crate::snapshot::workspace::workspace_create_snippet;
use crate::util::paths::{
    cache_base_path, container_home_path, home_layout_workspace_path, resolve_workspace_path,
    root_layout_workspace_path, CONTAINER_ROOT_HOME,
};
use crate::util::shell::{shell_array_words, shell_quote};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateEnvironmentPlan {
    pub name: String,
    pub title: String,
    pub script: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayBridgeSetup<'a> {
    LegacyX11Socket,
    SessionBridge(&'a str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CreateScriptSpec<'a> {
    pub environment_name: &'a str,
    pub local_alias: &'a str,
    pub remote_image: &'a str,
    /// Host `home` folder mounted inside the environment.
    pub host_workspace_path: &'a str,
    /// Host `<env>` folder that holds the `home` and `root` folders.
    pub host_environment_root: &'a str,
    /// Container-side mount path of the shared folder: the login user's home
    /// (`/home/<user>`), `/root` for root-only environments, or the legacy
    /// `/home/workspace`.
    pub container_workspace_path: &'a str,
    pub cache_base_path: &'a str,
    pub profile_flags: &'a str,
    pub quotas: ResourceQuotasSpec<'a>,
    pub has_x11: bool,
    pub is_vm: bool,
    pub display_bridge: DisplayBridgeSetup<'a>,
    pub user_setup_snippet: &'a str,
    /// Optional tool packs (`provision::tooling`) the caller wants pre-installed.
    pub tool_packs: &'a [String],
}

#[derive(Debug, Clone, Copy)]
pub struct CreateEnvironmentRequest<'a> {
    pub is_busy: bool,
    pub raw_name: &'a str,
    pub existing_names: &'a [String],
    pub os_id: &'a str,
    pub os_catalog: &'a [OsEntry],
    pub preset_id: &'a str,
    pub default_preset_id: &'a str,
    pub presets: &'a [Preset],
    pub quotas: ResourceQuotasSpec<'a>,
    pub workspace_parent: &'a str,
    pub workspace_base: &'a str,
    pub os_storage_path: &'a str,
    pub new_user: Option<&'a NewUserSpec>,
    pub tool_packs: &'a [String],
}

/// AIBox keeps every environment root disk on the default Incus storage pool,
/// which is also the pool used for capacity and quota accounting.
const STORAGE_POOL: &str = "default";

const LEGACY_X11_BLOCK: &str = "if [[ \"$X11\" == \"1\" ]] && [[ -d /tmp/.X11-unix ]]; then\n    if command -v xhost >/dev/null 2>&1 && [[ -n \"${DISPLAY:-}\" ]]; then\n        xhost +local: >/dev/null 2>&1 || true\n    fi\n    incus config device add \"$NAME\" x11 disk source=/tmp/.X11-unix path=/tmp/.X11-unix >/dev/null 2>&1 || true\nfi";

fn build_create_quota_args(quotas: &ResourceQuotasSpec<'_>, is_vm: bool) -> String {
    let mut root_options = format!("size={}", quotas.disk_quota_spec.trim());
    let clean_io_limit = quotas.io_limit.trim();
    if !clean_io_limit.is_empty() && !clean_io_limit.eq_ignore_ascii_case("unlimited") {
        root_options.push_str(&format!(
            ",limits.read={clean_io_limit},limits.write={clean_io_limit}"
        ));
    }

    let mut quota_args = format!(
        "-c limits.cpu={} -c limits.memory={} -d root,{root_options}",
        quotas.cpu_cores.max(1),
        quotas.ram_limit_spec.trim()
    );
    let clean_process_limit = quotas.process_limit.trim();
    if !is_vm
        && !clean_process_limit.is_empty()
        && !clean_process_limit.eq_ignore_ascii_case("unlimited")
    {
        quota_args.push_str(&format!(" -c limits.processes={clean_process_limit}"));
    }
    if !is_vm {
        if let Some(swap_value) = swap_config_value(quotas.swap_limit) {
            quota_args.push_str(&format!(" -c limits.memory.swap={swap_value}"));
        }
    }
    quota_args
}

pub fn build_create_environment_script(spec: &CreateScriptSpec<'_>) -> String {
    let quota_args = build_create_quota_args(&spec.quotas, spec.is_vm);
    let workspace_snippet = workspace_create_snippet(spec.host_workspace_path);
    let cache_root = format!("{}.root", spec.cache_base_path);
    let rollback_trap = build_rollback_trap_snippet("NAME");
    let combined_session;
    let (x11_block, session_setup) = match spec.display_bridge {
        DisplayBridgeSetup::SessionBridge(session_script) => {
            combined_session = combine_scripts(&[
                session_script.to_string(),
                download_dir_script(spec.environment_name, spec.container_workspace_path),
            ]);
            ("", combined_session.as_str())
        }
        DisplayBridgeSetup::LegacyX11Socket => (LEGACY_X11_BLOCK, ""),
    };

    // GUI tooling follows the desktop bridge: GUI containers only, never VMs.
    // The helper is a few file writes; the selected tool packs are the slow part
    // and only run when the caller opted into them.
    let capture_setup = if spec.has_x11 && !spec.is_vm {
        let mut snippet = build_capture_helper_setup_snippet(spec.container_workspace_path);
        let install_script = build_tool_pack_install_script(spec.tool_packs);
        if !install_script.is_empty() {
            snippet.push_str(&format!(
                "echo \"@@STAGE:96:Installing optional tooling...\"\n\
                 if ! incus exec \"$NAME\" -- sh -c {}; then\n    \
                 echo \"[warn] Optional tooling was not installed; retry when the network is reachable\" >&2\n\
                 fi\n",
                shell_quote(&install_script)
            ));
        }
        snippet
    } else {
        String::new()
    };

    // The `root` folder is the host mount point of the environment's `/`; it
    // stays empty until root access is enabled.
    let root_dir_setup = format!(
        "ROOT_DIR={}\nmkdir -p \"$ROOT_DIR\"",
        shell_quote(&root_layout_workspace_path(spec.host_environment_root))
    );
    let layout_setup = format!(
        "incus config set \"$NAME\" {} {} >/dev/null",
        WORKSPACE_LAYOUT_KEY, WORKSPACE_LAYOUT_HOME
    );
    // Root-only homes are mounted at `/root` too, so seed it from the image
    // skeleton as well. User homes do this inside the user setup snippet.
    let root_home_bootstrap = if spec.user_setup_snippet.is_empty()
        && spec.container_workspace_path == CONTAINER_ROOT_HOME
    {
        format!(
            "incus exec \"$NAME\" --env HOME={} -- sh -c {} >/dev/null 2>&1 || true\n",
            shell_quote(spec.container_workspace_path),
            shell_quote(HOME_BOOTSTRAP_SNIPPET)
        )
    } else {
        String::new()
    };

    render_template(
        CREATE_SCRIPT_TEMPLATE,
        &[
            ("NAME", &shell_quote(spec.environment_name)),
            ("LOCAL_ALIAS", &shell_quote(spec.local_alias)),
            ("REMOTE_IMAGE", &shell_quote(spec.remote_image)),
            ("STORAGE_POOL", STORAGE_POOL),
            ("WORKSPACE", &shell_quote(spec.host_workspace_path)),
            ("WS_PATH", &shell_quote(spec.container_workspace_path)),
            ("CACHE", &shell_quote(spec.cache_base_path)),
            ("CACHE_ROOT", &shell_quote(&cache_root)),
            ("PROFILE_ARGS", &shell_array_words(spec.profile_flags)),
            ("QUOTA_ARGS", &shell_array_words(&quota_args)),
            ("X11", if spec.has_x11 { "1" } else { "0" }),
            ("ROLLBACK_TRAP", &rollback_trap),
            ("WORKSPACE_CREATE", &workspace_snippet),
            ("ROOT_DIR_SETUP", &root_dir_setup),
            ("X11_BLOCK", x11_block),
            ("DESKTOP_SETUP", session_setup),
            ("CAPTURE_SETUP", &capture_setup),
            ("LAYOUT_SETUP", &layout_setup),
            ("USER_SETUP", spec.user_setup_snippet),
            ("ROOT_HOME_BOOTSTRAP", &root_home_bootstrap),
        ],
    )
}

fn resolve_os_catalog_entry<'a>(
    os_id: &str,
    os_catalog: &'a [OsEntry],
) -> Result<&'a OsEntry, ProvisionError> {
    let trimmed = os_id.trim();
    if os_catalog.is_empty() {
        return Err(ProvisionError::EmptyOsCatalog);
    }
    if trimmed.is_empty() {
        return os_catalog.first().ok_or(ProvisionError::EmptyOsCatalog);
    }
    os_catalog
        .iter()
        .find(|entry| entry.id == trimmed)
        .ok_or_else(|| ProvisionError::UnknownOsEntry(trimmed.to_string()))
}

fn resolve_preset_entry<'a>(
    preset_id: &str,
    default_preset_id: &str,
    presets: &'a [Preset],
) -> Result<&'a Preset, ProvisionError> {
    presets
        .iter()
        .find(|preset| preset.id == preset_id)
        .or_else(|| presets.iter().find(|preset| preset.id == default_preset_id))
        .or_else(|| presets.first())
        .ok_or(ProvisionError::EmptyPresetCatalog)
}

fn append_warnings_to_script(script: &mut String, warnings: &[String]) {
    for warning in warnings {
        script.push_str(&format!("\necho {} >&2", shell_quote(warning)));
    }
}

fn build_initial_session_bridge_script(environment_name: &str, has_desktop: bool) -> String {
    let desktop_mode = if has_desktop {
        DesktopMode::On
    } else {
        DesktopMode::Off
    };
    let host_session = if has_desktop {
        detect_host_session()
    } else {
        HostSession::default()
    };
    let desktop_plan = build_desktop_plan(desktop_mode, &host_session);
    let mut desktop_script = set_desktop_mode_script(environment_name, desktop_mode, &host_session);
    append_warnings_to_script(&mut desktop_script, &desktop_plan.warnings);

    // GUI containers start with playback only; microphone access is opt-in
    // later through the Audio card. Headless containers and VMs stay silent.
    let audio_mode = if has_desktop {
        AudioMode::Output
    } else {
        AudioMode::Off
    };
    let host_audio = if has_desktop {
        detect_host_audio()
    } else {
        HostAudio::default()
    };
    let audio_plan = build_audio_plan(audio_mode, &host_audio, host_audio.uid);
    let mut audio_script = set_audio_mode_script(environment_name, audio_mode, &host_audio);
    append_warnings_to_script(&mut audio_script, &audio_plan.warnings);

    // Appearance mounts follow the desktop switch: GUI containers get the host
    // fonts, icons, themes, and cursor settings; headless presets and VMs do not.
    let appearance_script = if has_desktop {
        apply_appearance_devices_script(
            environment_name,
            &build_appearance_plan(&detect_host_appearance()),
        )
    } else {
        String::new()
    };

    // GUI containers get a filtered host session bus for notifications,
    // portals, file pickers, screen sharing, and the tray watcher. Headless
    // presets and VMs stay without host bus access.
    let dbus_mode = if has_desktop {
        DbusMode::On
    } else {
        DbusMode::Off
    };
    let host_dbus = if has_desktop {
        detect_host_dbus()
    } else {
        HostDbus::default()
    };
    let dbus_plan = build_dbus_plan(dbus_mode, &host_dbus, environment_name);
    let mut dbus_script = set_dbus_mode_script(environment_name, dbus_mode, &host_dbus);
    append_warnings_to_script(&mut dbus_script, &dbus_plan.warnings);

    combine_scripts(&[
        desktop_script,
        audio_script,
        appearance_script,
        dbus_script,
        // Extra hardware is opt-in: new environments always start with every
        // category explicitly off and no camera, input, or CUPS devices.
        set_extra_devices_script(
            environment_name,
            &ExtraDeviceToggles::from_envs(false, false, false),
            &HostDevices::default(),
        ),
    ])
}

pub fn prepare_create_environment(
    request: &CreateEnvironmentRequest<'_>,
) -> Result<CreateEnvironmentPlan, ProvisionError> {
    if request.is_busy {
        return Err(ProvisionError::Busy);
    }

    let environment_name = validate_new_environment_name(request.raw_name, request.existing_names)?;

    if !(MIN_CPU_CORES..=MAX_CPU_CORES).contains(&request.quotas.cpu_cores) {
        return Err(ProvisionError::InvalidCpuCores);
    }
    if !is_valid_size_spec(request.quotas.disk_quota_spec) {
        return Err(ProvisionError::InvalidDiskQuota);
    }
    if !is_valid_size_spec(request.quotas.ram_limit_spec) {
        return Err(ProvisionError::InvalidRamLimit);
    }

    let (clean_process_limit, clean_io_limit) =
        validate_limits(request.quotas.process_limit, request.quotas.io_limit)?;
    validate_swap_limit(request.quotas.swap_limit)?;

    let mut login_user_name: Option<String> = None;
    let user_setup_snippet = if let Some(spec) = request.new_user {
        let valid_name = validate_login_username(&spec.name)?;
        let snippet = build_create_user_snippet(&NewUserSpec {
            name: valid_name.clone(),
            has_sudo: spec.has_sudo,
            preferred_uid: spec.preferred_uid,
        });
        login_user_name = Some(valid_name);
        snippet
    } else {
        String::new()
    };

    let os_entry = resolve_os_catalog_entry(request.os_id, request.os_catalog)?;
    let preset = resolve_preset_entry(
        request.preset_id,
        request.default_preset_id,
        request.presets,
    )?;

    let environment_root = resolve_workspace_path(
        request.workspace_parent,
        &environment_name,
        request.workspace_base,
    )
    .map_err(ProvisionError::InvalidWorkspacePath)?;
    // New environments keep the shared folder in `<env>/home` and mount it as
    // the login user's home, so files, dotfiles, and downloads stay together.
    let host_workspace_path = home_layout_workspace_path(&environment_root);
    let container_workspace_path = container_home_path(login_user_name.as_deref());
    let local_alias = format!("aibox-{}", os_entry.id);
    let cache_base = cache_base_path(request.os_storage_path, &os_entry.id);
    let is_vm = preset.flags.contains("--vm");

    // VMs stay headless for now; SPICE/VNC is out of scope for this bridge.
    let has_desktop = preset.x11 && !is_vm;
    let session_script = build_initial_session_bridge_script(&environment_name, has_desktop);

    let script = build_create_environment_script(&CreateScriptSpec {
        environment_name: &environment_name,
        local_alias: &local_alias,
        remote_image: &format!("images:{}", os_entry.alias),
        host_workspace_path: &host_workspace_path,
        host_environment_root: &environment_root,
        container_workspace_path: &container_workspace_path,
        cache_base_path: &cache_base,
        profile_flags: &preset.flags,
        quotas: ResourceQuotasSpec {
            cpu_cores: request.quotas.cpu_cores,
            ram_limit_spec: request.quotas.ram_limit_spec,
            disk_quota_spec: request.quotas.disk_quota_spec,
            process_limit: &clean_process_limit,
            io_limit: &clean_io_limit,
            swap_limit: request.quotas.swap_limit,
        },
        has_x11: preset.x11,
        is_vm,
        display_bridge: DisplayBridgeSetup::SessionBridge(&session_script),
        user_setup_snippet: &user_setup_snippet,
        tool_packs: request.tool_packs,
    });

    Ok(CreateEnvironmentPlan {
        title: format!("Creating environment '{environment_name}'"),
        name: environment_name,
        script,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    fn write_executable(path: &std::path::Path, content: &str) {
        fs::write(path, content).unwrap();
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).unwrap();
    }

    fn capture_tool_pack_script(selected: &[String]) -> String {
        build_create_environment_script(&CreateScriptSpec {
            environment_name: "tooling-box",
            local_alias: "aibox-archlinux",
            remote_image: "images:archlinux",
            host_workspace_path: "/tmp/ws/tooling-box",
            host_environment_root: "/tmp/ws/tooling-box",
            container_workspace_path: "/home/workspace",
            cache_base_path: "/tmp/cache/archlinux",
            profile_flags: "-p default -p ai-gui",
            quotas: ResourceQuotasSpec {
                cpu_cores: 4,
                ram_limit_spec: "6GiB",
                disk_quota_spec: "60GiB",
                process_limit: "",
                io_limit: "",
                swap_limit: "",
            },
            has_x11: true,
            is_vm: false,
            display_bridge: DisplayBridgeSetup::LegacyX11Socket,
            user_setup_snippet: "",
            tool_packs: selected,
        })
    }

    #[test]
    fn optional_tool_pack_is_installed_only_when_selected() {
        let none = capture_tool_pack_script(&[]);
        assert!(none.contains("Installing screenshot helper"));
        assert!(!none.contains("Installing optional tooling"));

        let capture = capture_tool_pack_script(&["capture".to_string()]);
        assert!(capture.contains("Installing optional tooling"));
        assert!(capture.contains("apt-get install -y -qq"));
        assert!(
            capture.find("Installing screenshot helper").unwrap()
                < capture.find("Installing optional tooling").unwrap(),
            "the helper is written before the slow package install"
        );

        for (label, script) in [("none", &none), ("capture", &capture)] {
            let path = std::env::temp_dir().join(format!(
                "aibox-create-tooling-{}-{label}.sh",
                std::process::id()
            ));
            fs::write(&path, script).expect("write create script");
            let status = Command::new("/bin/bash")
                .arg("-n")
                .arg(&path)
                .status()
                .expect("bash -n");
            let _ = fs::remove_file(&path);
            assert!(status.success(), "create script with {label} must parse");
        }
    }

    #[test]
    fn headless_scripts_never_mention_capture_tooling() {
        // A VM preset must not embed the helper or its packages.
        let vm_script = build_create_environment_script(&CreateScriptSpec {
            environment_name: "tooling-vm",
            local_alias: "aibox-archlinux",
            remote_image: "images:archlinux",
            host_workspace_path: "/tmp/ws/tooling-vm",
            host_environment_root: "/tmp/ws/tooling-vm",
            container_workspace_path: "/home/workspace",
            cache_base_path: "/tmp/cache/archlinux",
            profile_flags: "--vm -p default",
            quotas: ResourceQuotasSpec {
                cpu_cores: 4,
                ram_limit_spec: "6GiB",
                disk_quota_spec: "60GiB",
                process_limit: "",
                io_limit: "",
                swap_limit: "",
            },
            has_x11: false,
            is_vm: true,
            display_bridge: DisplayBridgeSetup::SessionBridge(""),
            user_setup_snippet: "",
            tool_packs: &["capture".to_string()],
        });
        assert!(!vm_script.contains("aibox-capture"));
    }

    #[test]
    fn create_environment_script_passes_preset_flags_as_arguments_match_qt_test() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("aibox-prov-create-{nanos}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let stub_dir = dir.join("stubs");
        fs::create_dir_all(&stub_dir).unwrap();
        let log_path = dir.join("incus.log");

        write_executable(
            &stub_dir.join("incus"),
            "#!/bin/sh\necho \"$@\" >> \"$AIBOX_STUB_LOG\"\nif [ \"$1\" = image ] && [ \"$2\" = info ]; then exit 1; fi\nif [ \"$1\" = list ]; then echo \"10.0.0.5\"; fi\nexit 0\n",
        );
        write_executable(&stub_dir.join("script"), "#!/bin/sh\nexec bash -c \"$4\"\n");
        write_executable(&stub_dir.join("sleep"), "#!/bin/sh\nexit 0\n");

        let script_path = dir.join("task.sh");
        let host_workspace = dir.join("workspace").to_string_lossy().to_string();
        let cache_base = dir
            .join("os-images/aibox-archlinux")
            .to_string_lossy()
            .to_string();
        let script = build_create_environment_script(&CreateScriptSpec {
            environment_name: "mobile-porting",
            local_alias: "aibox-archlinux",
            remote_image: "images:archlinux",
            host_workspace_path: &host_workspace,
            host_environment_root: &host_workspace,
            container_workspace_path: "/home/workspace",
            cache_base_path: &cache_base,
            profile_flags: "-p default -p ai-gui",
            quotas: ResourceQuotasSpec {
                cpu_cores: 4,
                ram_limit_spec: "6GiB",
                disk_quota_spec: "60GiB",
                process_limit: "",
                io_limit: "",
                swap_limit: "",
            },
            has_x11: true,
            is_vm: false,
            display_bridge: DisplayBridgeSetup::LegacyX11Socket,
            user_setup_snippet: "",
            tool_packs: &[],
        });
        fs::write(&script_path, script).unwrap();

        let path_env = format!(
            "{}:{}",
            stub_dir.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let output = Command::new("/bin/bash")
            .arg(&script_path)
            .env("PATH", path_env)
            .env("AIBOX_STUB_LOG", &log_path)
            .env_remove("DISPLAY")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");

        let log = fs::read_to_string(&log_path).unwrap();
        assert!(
            log.contains(
                "launch aibox-archlinux mobile-porting -s default -p default -p ai-gui -c limits.cpu=4 -c limits.memory=6GiB -d root,size=60GiB"
            ),
            "unexpected log: {log}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    fn capture_spec(has_x11: bool, is_vm: bool) -> CreateScriptSpec<'static> {
        CreateScriptSpec {
            environment_name: "box",
            local_alias: "aibox-ubuntu",
            remote_image: "images:ubuntu/24.04",
            host_workspace_path: "/tmp/ws",
            host_environment_root: "/tmp/ws",
            container_workspace_path: "/home/workspace",
            cache_base_path: "/tmp/cache",
            profile_flags: "-p default -p ai-gui",
            quotas: ResourceQuotasSpec {
                cpu_cores: 4,
                ram_limit_spec: "6GiB",
                disk_quota_spec: "35GiB",
                process_limit: "",
                io_limit: "",
                swap_limit: "",
            },
            has_x11,
            is_vm,
            display_bridge: DisplayBridgeSetup::LegacyX11Socket,
            user_setup_snippet: "",
            tool_packs: &[],
        }
    }

    #[test]
    fn create_script_provisions_capture_tooling_only_for_gui_containers() {
        let gui = build_create_environment_script(&capture_spec(true, false));
        assert!(gui.contains("/usr/local/bin/aibox-capture"));
        assert!(gui.contains("aibox capture --install"));
        assert!(gui.contains("shot"));

        let headless = build_create_environment_script(&capture_spec(false, false));
        assert!(!headless.contains("aibox-capture"));

        let vm = build_create_environment_script(&capture_spec(true, true));
        assert!(!vm.contains("aibox-capture"), "VMs stay headless");
    }

    #[test]
    fn runaway_limits_container_vs_vm_create_script() {
        let ct_script = build_create_environment_script(&CreateScriptSpec {
            environment_name: "ct-box",
            local_alias: "aibox-ubuntu",
            remote_image: "images:ubuntu/24.04",
            host_workspace_path: "/tmp/ws",
            host_environment_root: "/tmp/ws",
            container_workspace_path: "/home/workspace",
            cache_base_path: "/tmp/cache",
            profile_flags: "",
            quotas: ResourceQuotasSpec {
                cpu_cores: 4,
                ram_limit_spec: "6GiB",
                disk_quota_spec: "35GiB",
                process_limit: "512",
                io_limit: "200MB",
                swap_limit: "Off",
            },
            has_x11: false,
            is_vm: false,
            display_bridge: DisplayBridgeSetup::LegacyX11Socket,
            user_setup_snippet: "",
            tool_packs: &[],
        });
        assert!(ct_script.contains("limits.processes=512"));
        assert!(ct_script.contains("limits.read=200MB,limits.write=200MB"));
        assert!(ct_script.contains("limits.memory.swap=false"));

        let vm_script = build_create_environment_script(&CreateScriptSpec {
            environment_name: "vm-box",
            local_alias: "aibox-ubuntu",
            remote_image: "images:ubuntu/24.04",
            host_workspace_path: "/tmp/ws",
            host_environment_root: "/tmp/ws",
            container_workspace_path: "/home/workspace",
            cache_base_path: "/tmp/cache",
            profile_flags: "--vm",
            quotas: ResourceQuotasSpec {
                cpu_cores: 4,
                ram_limit_spec: "6GiB",
                disk_quota_spec: "35GiB",
                process_limit: "512",
                io_limit: "200MB",
                swap_limit: "4GiB",
            },
            has_x11: false,
            is_vm: true,
            display_bridge: DisplayBridgeSetup::LegacyX11Socket,
            user_setup_snippet: "",
            tool_packs: &[],
        });
        assert!(!vm_script.contains("limits.processes="));
        assert!(!vm_script.contains("limits.memory.swap="));
        assert!(vm_script.contains("limits.read=200MB,limits.write=200MB"));
    }

    #[test]
    fn prepare_create_environment_validates_inputs_with_typed_errors() {
        let os = vec![OsEntry {
            id: "arch".into(),
            alias: "archlinux".into(),
            name: "Arch".into(),
            badge: "Rolling".into(),
            description: "Arch Linux".into(),
            hidden: false,
        }];
        let presets = vec![Preset {
            id: "gui".into(),
            title: "GUI".into(),
            sub: "GUI".into(),
            flags: "-p default".into(),
            x11: true,
        }];
        let existing = vec!["taken".to_string()];

        let base_request = CreateEnvironmentRequest {
            is_busy: false,
            raw_name: "box1",
            existing_names: &existing,
            os_id: "arch",
            os_catalog: &os,
            preset_id: "gui",
            default_preset_id: "gui",
            presets: &presets,
            quotas: ResourceQuotasSpec {
                cpu_cores: 4,
                ram_limit_spec: "6GiB",
                disk_quota_spec: "35GiB",
                process_limit: "512",
                io_limit: "200MB",
                swap_limit: "",
            },
            workspace_parent: "",
            workspace_base: "/tmp/ws",
            os_storage_path: "/tmp/os",
            new_user: None,
            tool_packs: &[],
        };

        assert_eq!(
            prepare_create_environment(&CreateEnvironmentRequest {
                is_busy: true,
                ..base_request
            })
            .unwrap_err(),
            ProvisionError::Busy
        );
        assert_eq!(
            prepare_create_environment(&CreateEnvironmentRequest {
                raw_name: "!!!",
                ..base_request
            })
            .unwrap_err(),
            ProvisionError::InvalidName
        );
        assert_eq!(
            prepare_create_environment(&CreateEnvironmentRequest {
                raw_name: "taken",
                ..base_request
            })
            .unwrap_err(),
            ProvisionError::AlreadyExists("taken".into())
        );
        assert_eq!(
            prepare_create_environment(&CreateEnvironmentRequest {
                quotas: ResourceQuotasSpec {
                    cpu_cores: 0,
                    ..base_request.quotas
                },
                ..base_request
            })
            .unwrap_err(),
            ProvisionError::InvalidCpuCores
        );
        assert_eq!(
            prepare_create_environment(&CreateEnvironmentRequest {
                quotas: ResourceQuotasSpec {
                    disk_quota_spec: "bad",
                    ..base_request.quotas
                },
                ..base_request
            })
            .unwrap_err(),
            ProvisionError::InvalidDiskQuota
        );
        assert_eq!(
            prepare_create_environment(&CreateEnvironmentRequest {
                quotas: ResourceQuotasSpec {
                    ram_limit_spec: "bad",
                    ..base_request.quotas
                },
                ..base_request
            })
            .unwrap_err(),
            ProvisionError::InvalidRamLimit
        );
        // Zero, negative, wrong-unit, and overflowing specs are rejected before
        // any script is built, instead of reaching an `incus launch` argument.
        for spec in ["0GiB", "-1GiB", "35G", "35 GiB", "99999999999999999999GiB"] {
            assert_eq!(
                prepare_create_environment(&CreateEnvironmentRequest {
                    quotas: ResourceQuotasSpec {
                        disk_quota_spec: spec,
                        ..base_request.quotas
                    },
                    ..base_request
                })
                .unwrap_err(),
                ProvisionError::InvalidDiskQuota,
                "disk quota {spec:?} must be rejected"
            );
            assert_eq!(
                prepare_create_environment(&CreateEnvironmentRequest {
                    quotas: ResourceQuotasSpec {
                        ram_limit_spec: spec,
                        ..base_request.quotas
                    },
                    ..base_request
                })
                .unwrap_err(),
                ProvisionError::InvalidRamLimit,
                "RAM limit {spec:?} must be rejected"
            );
        }
        assert!(ProvisionError::InvalidDiskQuota
            .to_string()
            .contains("disk quota is invalid"));
        assert!(ProvisionError::InvalidRamLimit
            .to_string()
            .contains("RAM limit is invalid"));
        for cpu_cores in [-1, 1025] {
            assert_eq!(
                prepare_create_environment(&CreateEnvironmentRequest {
                    quotas: ResourceQuotasSpec {
                        cpu_cores,
                        ..base_request.quotas
                    },
                    ..base_request
                })
                .unwrap_err(),
                ProvisionError::InvalidCpuCores,
                "{cpu_cores} CPU cores must be rejected"
            );
        }
        assert_eq!(
            prepare_create_environment(&CreateEnvironmentRequest {
                quotas: ResourceQuotasSpec {
                    process_limit: "1",
                    ..base_request.quotas
                },
                ..base_request
            })
            .unwrap_err(),
            ProvisionError::InvalidProcessLimit
        );
        assert_eq!(
            prepare_create_environment(&CreateEnvironmentRequest {
                quotas: ResourceQuotasSpec {
                    io_limit: "bad",
                    ..base_request.quotas
                },
                ..base_request
            })
            .unwrap_err(),
            ProvisionError::InvalidIoLimit
        );
        assert!(matches!(
            prepare_create_environment(&CreateEnvironmentRequest {
                workspace_parent: "/etc/bad",
                ..base_request
            })
            .unwrap_err(),
            ProvisionError::InvalidWorkspacePath(_)
        ));
        assert_eq!(
            prepare_create_environment(&CreateEnvironmentRequest {
                os_catalog: &[],
                ..base_request
            })
            .unwrap_err(),
            ProvisionError::EmptyOsCatalog
        );
        assert_eq!(
            prepare_create_environment(&CreateEnvironmentRequest {
                os_id: "unknown-os",
                ..base_request
            })
            .unwrap_err(),
            ProvisionError::UnknownOsEntry("unknown-os".into())
        );
        assert_eq!(
            prepare_create_environment(&CreateEnvironmentRequest {
                presets: &[],
                ..base_request
            })
            .unwrap_err(),
            ProvisionError::EmptyPresetCatalog
        );
        let invalid_user = NewUserSpec {
            name: "root".into(),
            has_sudo: true,
            preferred_uid: 1000,
        };
        assert_eq!(
            prepare_create_environment(&CreateEnvironmentRequest {
                new_user: Some(&invalid_user),
                ..base_request
            })
            .unwrap_err(),
            ProvisionError::InvalidLoginUser
        );
    }

    #[test]
    fn resolver_rejects_unknown_ids_but_keeps_first_entry_for_an_empty_selection() {
        let catalog = vec![OsEntry {
            id: "arch".into(),
            alias: "archlinux".into(),
            name: "Arch".into(),
            badge: "Rolling".into(),
            description: "Arch Linux".into(),
            hidden: false,
        }];

        assert_eq!(
            resolve_os_catalog_entry("arch", &catalog).unwrap().id,
            "arch"
        );
        assert_eq!(
            resolve_os_catalog_entry("  arch  ", &catalog).unwrap().id,
            "arch"
        );
        assert_eq!(
            resolve_os_catalog_entry("   ", &catalog).unwrap().id,
            "arch"
        );
        assert_eq!(
            resolve_os_catalog_entry("unknown", &catalog).unwrap_err(),
            ProvisionError::UnknownOsEntry("unknown".into())
        );
        assert_eq!(
            resolve_os_catalog_entry("unknown", &[]).unwrap_err(),
            ProvisionError::EmptyOsCatalog
        );
    }

    #[test]
    fn desktop_create_script_uses_the_proxy_bridge_not_legacy_xhost() {
        let desktop = "incus config set 'box' user.aibox.desktop='on'\nincus config device add 'box' 'x11' 'proxy' connect='unix:/tmp/.X11-unix/X0' listen='unix:/tmp/.X11-unix/X0' bind='container'";
        let script = build_create_environment_script(&CreateScriptSpec {
            environment_name: "box",
            local_alias: "aibox-archlinux",
            remote_image: "images:archlinux",
            host_workspace_path: "/tmp/ws",
            host_environment_root: "/tmp/ws",
            container_workspace_path: "/home/workspace",
            cache_base_path: "/tmp/cache",
            profile_flags: "-p default",
            quotas: ResourceQuotasSpec {
                cpu_cores: 4,
                ram_limit_spec: "6GiB",
                disk_quota_spec: "35GiB",
                process_limit: "",
                io_limit: "",
                swap_limit: "",
            },
            has_x11: true,
            is_vm: false,
            display_bridge: DisplayBridgeSetup::SessionBridge(desktop),
            user_setup_snippet: "",
            tool_packs: &[],
        });
        assert!(script.contains("user.aibox.desktop='on'"));
        assert!(script.contains("'x11' 'proxy'"));
        assert!(script.contains("connect='unix:/tmp/.X11-unix/X0'"));
        assert!(!script.contains("xhost +local:"));
        let workspace_at = script
            .find("config device add \"$NAME\" workspace")
            .unwrap();
        let desktop_at = script.find("user.aibox.desktop").unwrap();
        assert!(workspace_at < desktop_at);
    }

    #[test]
    fn session_create_script_carries_display_and_audio_setup() {
        let session = "incus config set 'box' user.aibox.desktop='on'\nincus config set 'box' user.aibox.audio='output'\nincus config device add 'box' 'pulse' 'proxy'";
        let script = build_create_environment_script(&CreateScriptSpec {
            environment_name: "box",
            local_alias: "aibox-archlinux",
            remote_image: "images:archlinux",
            host_workspace_path: "/tmp/ws",
            host_environment_root: "/tmp/ws",
            container_workspace_path: "/home/workspace",
            cache_base_path: "/tmp/cache",
            profile_flags: "-p default",
            quotas: ResourceQuotasSpec {
                cpu_cores: 4,
                ram_limit_spec: "6GiB",
                disk_quota_spec: "35GiB",
                process_limit: "",
                io_limit: "",
                swap_limit: "",
            },
            has_x11: true,
            is_vm: false,
            display_bridge: DisplayBridgeSetup::SessionBridge(session),
            user_setup_snippet: "",
            tool_packs: &[],
        });
        assert!(script.contains("user.aibox.desktop='on'"));
        assert!(script.contains("user.aibox.audio='output'"));
        assert!(script.contains("'pulse' 'proxy'"));
        assert!(script.contains("mkdir -p ") && script.contains("/home/workspace/download"));
        assert!(script.contains("user-dirs.dirs"));
        let workspace_at = script
            .find("config device add \"$NAME\" workspace")
            .unwrap();
        let desktop_at = script.find("user.aibox.desktop").unwrap();
        assert!(workspace_at < desktop_at);
    }

    #[test]
    fn create_environment_script_rolls_back_at_every_stage() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("aibox-prov-create-rb-{nanos}"));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let stub_dir = base.join("stubs");
        fs::create_dir_all(&stub_dir).unwrap();

        write_executable(
            &stub_dir.join("incus"),
            r#"#!/bin/sh
echo "$@" >> "$AIBOX_STUB_LOG"
if [ "$1" = image ] && [ "$2" = info ]; then exit 1; fi
if [ "$1" = image ] && [ "$2" = copy ] && [ "$FAIL_AT" = "image_copy" ]; then exit 2; fi
if [ "$1" = launch ] && [ "$FAIL_AT" = "launch" ]; then exit 3; fi
if [ "$1" = config ] && [ "$2" = device ] && [ "$3" = add ] && [ "$FAIL_AT" = "device_add" ]; then exit 4; fi
if [ "$1" = list ]; then echo "10.0.0.5"; fi
exit 0
"#,
        );
        write_executable(&stub_dir.join("script"), "#!/bin/sh\nexec bash -c \"$4\"\n");
        write_executable(&stub_dir.join("sleep"), "#!/bin/sh\nexit 0\n");

        let path_env = format!(
            "{}:{}",
            stub_dir.display(),
            std::env::var("PATH").unwrap_or_default()
        );

        for fail_at in ["image_copy", "launch", "device_add"] {
            let ws = base.join(format!("ws-{fail_at}"));
            let log_path = base.join(format!("incus-{fail_at}.log"));
            let script_path = base.join(format!("create-{fail_at}.sh"));
            let ws_str = ws.to_string_lossy().to_string();
            let cache_str = base
                .join("cache/aibox-archlinux")
                .to_string_lossy()
                .to_string();
            let script = build_create_environment_script(&CreateScriptSpec {
                environment_name: "rb-box",
                local_alias: "aibox-archlinux",
                remote_image: "images:archlinux",
                host_workspace_path: &ws_str,
                host_environment_root: &ws_str,
                container_workspace_path: "/home/workspace",
                cache_base_path: &cache_str,
                profile_flags: "-p default",
                quotas: ResourceQuotasSpec {
                    cpu_cores: 4,
                    ram_limit_spec: "6GiB",
                    disk_quota_spec: "35GiB",
                    process_limit: "",
                    io_limit: "",
                    swap_limit: "",
                },
                has_x11: false,
                is_vm: false,
                display_bridge: DisplayBridgeSetup::LegacyX11Socket,
                user_setup_snippet: "",
                tool_packs: &[],
            });
            fs::write(&script_path, script).unwrap();

            let output = Command::new("/bin/bash")
                .arg(&script_path)
                .env("PATH", &path_env)
                .env("AIBOX_STUB_LOG", &log_path)
                .env("FAIL_AT", fail_at)
                .env_remove("DISPLAY")
                .output()
                .unwrap();
            assert!(!output.status.success(), "expected failure at {fail_at}");
            assert!(
                !ws.exists(),
                "workspace should have been rolled back on failure at {fail_at}"
            );
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                stderr.contains("[rollback]"),
                "expected rollback log at {fail_at}, got: {stderr}"
            );
            let log = fs::read_to_string(&log_path).unwrap();
            if fail_at == "device_add" {
                assert!(log.contains("delete rb-box --force"), "log: {log}");
                assert!(
                    log.contains("network acl delete aibox-rb-box"),
                    "log: {log}"
                );
            } else {
                assert!(!log.contains("delete rb-box --force"), "log: {log}");
            }
        }

        // Pre-existing workspace must NOT be deleted on rollback.
        let preexisting_ws = base.join("ws-preexisting");
        fs::create_dir_all(&preexisting_ws).unwrap();
        let marker = preexisting_ws.join("keep.txt");
        fs::write(&marker, "keep").unwrap();
        let log_path = base.join("incus-preexisting.log");
        let script_path = base.join("create-preexisting.sh");
        let preexisting_str = preexisting_ws.to_string_lossy().to_string();
        let cache_str = base
            .join("cache/aibox-archlinux")
            .to_string_lossy()
            .to_string();
        let script = build_create_environment_script(&CreateScriptSpec {
            environment_name: "rb-box",
            local_alias: "aibox-archlinux",
            remote_image: "images:archlinux",
            host_workspace_path: &preexisting_str,
            host_environment_root: &preexisting_str,
            container_workspace_path: "/home/workspace",
            cache_base_path: &cache_str,
            profile_flags: "-p default",
            quotas: ResourceQuotasSpec {
                cpu_cores: 4,
                ram_limit_spec: "6GiB",
                disk_quota_spec: "35GiB",
                process_limit: "",
                io_limit: "",
                swap_limit: "",
            },
            has_x11: false,
            is_vm: false,
            display_bridge: DisplayBridgeSetup::LegacyX11Socket,
            user_setup_snippet: "",
            tool_packs: &[],
        });
        fs::write(&script_path, script).unwrap();
        let output = Command::new("/bin/bash")
            .arg(&script_path)
            .env("PATH", &path_env)
            .env("AIBOX_STUB_LOG", &log_path)
            .env("FAIL_AT", "launch")
            .env_remove("DISPLAY")
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(marker.exists(), "pre-existing workspace must be preserved");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn prepare_create_environment_includes_user_setup_before_done() {
        let os = vec![OsEntry {
            id: "arch".into(),
            alias: "archlinux".into(),
            name: "Arch".into(),
            badge: "Rolling".into(),
            description: "Arch Linux".into(),
            hidden: false,
        }];
        let presets = vec![Preset {
            id: "headless".into(),
            title: "Headless".into(),
            sub: "CLI".into(),
            flags: "-p default".into(),
            x11: false,
        }];
        let user = NewUserSpec {
            name: "dev".into(),
            has_sudo: true,
            preferred_uid: 1000,
        };
        let plan = prepare_create_environment(&CreateEnvironmentRequest {
            is_busy: false,
            raw_name: "user-box",
            existing_names: &[],
            os_id: "arch",
            os_catalog: &os,
            preset_id: "headless",
            default_preset_id: "headless",
            presets: &presets,
            quotas: ResourceQuotasSpec {
                cpu_cores: 4,
                ram_limit_spec: "6GiB",
                disk_quota_spec: "35GiB",
                process_limit: "",
                io_limit: "",
                swap_limit: "",
            },
            workspace_parent: "",
            workspace_base: "/tmp/ws",
            os_storage_path: "/tmp/os",
            new_user: Some(&user),
            tool_packs: &[],
        })
        .expect("plan");
        let user_at = plan.script.find("user.aibox.user=").expect("user config");
        let chown_at = plan
            .script
            .find("chown \"$AIBOX_UID:$AIBOX_GID\"")
            .expect("home chown");
        let seed_at = plan.script.find("/etc/skel").expect("home bootstrap");
        let done_at = plan.script.find("AIBOX_DONE=1").expect("done marker");
        assert!(user_at < chown_at);
        assert!(chown_at < seed_at);
        assert!(seed_at < done_at);
    }

    fn home_layout_plan(user: Option<&NewUserSpec>) -> CreateEnvironmentPlan {
        let os = vec![OsEntry {
            id: "arch".into(),
            alias: "archlinux".into(),
            name: "Arch".into(),
            badge: "Rolling".into(),
            description: "Arch Linux".into(),
            hidden: false,
        }];
        let presets = vec![Preset {
            id: "headless".into(),
            title: "Headless".into(),
            sub: "CLI".into(),
            flags: "-p default".into(),
            x11: false,
        }];
        prepare_create_environment(&CreateEnvironmentRequest {
            is_busy: false,
            raw_name: "home-box",
            existing_names: &[],
            os_id: "arch",
            os_catalog: &os,
            preset_id: "headless",
            default_preset_id: "headless",
            presets: &presets,
            quotas: ResourceQuotasSpec {
                cpu_cores: 2,
                ram_limit_spec: "4GiB",
                disk_quota_spec: "20GiB",
                process_limit: "",
                io_limit: "",
                swap_limit: "",
            },
            workspace_parent: "",
            workspace_base: "/tmp/ws",
            os_storage_path: "/tmp/os",
            new_user: user,
            tool_packs: &[],
        })
        .expect("plan")
    }

    #[test]
    fn create_script_mounts_the_home_folder_at_the_login_user_home() {
        let user = NewUserSpec {
            name: "dev".into(),
            has_sudo: true,
            preferred_uid: 1000,
        };
        let plan = home_layout_plan(Some(&user));
        assert!(
            plan.script.contains("WS_PATH='/home/dev'"),
            "{}",
            plan.script
        );
        assert!(plan.script.contains("WORKSPACE='/tmp/ws/home-box/home'"));
        assert!(plan.script.contains("user.aibox.layout home"));
        assert!(plan.script.contains("ROOT_DIR='/tmp/ws/home-box/root'"));
        assert!(plan.script.contains("'/home/dev/download'"));
        assert!(plan.script.contains("/etc/skel"));
        assert!(plan.script.contains("--env HOME='/home/dev' -- sh -c"));
    }

    #[test]
    fn root_only_environments_mount_the_shared_folder_at_root_home() {
        let plan = home_layout_plan(None);
        assert!(plan.script.contains("WS_PATH='/root'"), "{}", plan.script);
        assert!(plan.script.contains("'/root/download'"));
        assert!(plan.script.contains("/etc/skel"));
        assert!(plan.script.contains("--env HOME='/root' -- sh -c"));
    }
}
