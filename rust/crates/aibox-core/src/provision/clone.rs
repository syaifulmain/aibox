use crate::display::strip_ephemeral_proxy_devices_script;
use crate::network::acl::acl_apply_shell_snippet;
use crate::network::allowlist::{parse_allowlist_entries, resolve_allowlist_cidrs, HostResolver};
use crate::provision::templates::{
    build_rollback_trap_snippet, render_template, CLONE_SCRIPT_TEMPLATE,
};
use crate::provision::{
    is_host_swap_value, is_valid_size_spec, is_vm_environment_type, swap_config_value,
    validate_limits, validate_new_environment_name, validate_swap_limit, ProvisionError,
    ResourceQuotasSpec, MAX_CPU_CORES,
};
use crate::snapshot::workspace::workspace_create_snippet;
use crate::util::paths::{
    home_layout_workspace_path, resolve_workspace_path, root_layout_workspace_path,
};
use crate::util::shell::shell_quote;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloneEnvironmentPlan {
    pub new_name: String,
    pub title: String,
    pub script: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloneScriptSpec<'a> {
    pub source_name: &'a str,
    pub new_name: &'a str,
    pub host_workspace_path: &'a str,
    /// Host `<env>` folder that holds `home` and `root`; empty for legacy clones.
    pub host_environment_root: &'a str,
    pub container_workspace_path: &'a str,
    pub source_workspace_path: &'a str,
    pub quotas: ResourceQuotasSpec<'a>,
    pub should_start_after: bool,
    pub network_mode: &'a str,
    pub network_allowlist: &'a str,
    pub resolved_cidrs: &'a [String],
    pub is_vm: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct CloneEnvironmentRequest<'a> {
    pub is_busy: bool,
    pub source_name: &'a str,
    pub does_source_exist: bool,
    pub source_network_mode: &'a str,
    pub source_network_allowlist: &'a str,
    pub source_environment_type: &'a str,
    pub source_workspace_path: &'a str,
    pub source_container_workspace_path: &'a str,
    pub source_is_home_layout: bool,
    pub raw_new_name: &'a str,
    pub existing_names: &'a [String],
    pub quotas: ResourceQuotasSpec<'a>,
    pub should_start_after: bool,
    pub workspace_parent: &'a str,
    pub workspace_base: &'a str,
}

fn build_clone_quota_lines(
    quoted_new_name: &str,
    quotas: &ResourceQuotasSpec<'_>,
    is_vm: bool,
) -> String {
    let mut quota_lines = String::new();
    if quotas.cpu_cores > 0 {
        quota_lines.push_str(&format!(
            "incus config set {quoted_new_name} limits.cpu={}\n",
            shell_quote(&quotas.cpu_cores.to_string())
        ));
    }
    let trimmed_ram = quotas.ram_limit_spec.trim();
    if !trimmed_ram.is_empty() {
        quota_lines.push_str(&format!(
            "incus config set {quoted_new_name} limits.memory={}\n",
            shell_quote(trimmed_ram)
        ));
    }
    let clean_process_limit = quotas.process_limit.trim();
    if !is_vm
        && !clean_process_limit.is_empty()
        && !clean_process_limit.eq_ignore_ascii_case("unlimited")
    {
        quota_lines.push_str(&format!(
            "incus config set {quoted_new_name} limits.processes={}\n",
            shell_quote(clean_process_limit)
        ));
    }
    let clean_swap_limit = quotas.swap_limit.trim();
    if !is_vm && !clean_swap_limit.is_empty() {
        if is_host_swap_value(clean_swap_limit) {
            quota_lines.push_str(&format!(
                "incus config unset {quoted_new_name} limits.memory.swap\n"
            ));
        } else if let Some(swap_value) = swap_config_value(clean_swap_limit) {
            quota_lines.push_str(&format!(
                "incus config set {quoted_new_name} limits.memory.swap={}\n",
                shell_quote(&swap_value)
            ));
        }
    }
    let trimmed_disk = quotas.disk_quota_spec.trim();
    if !trimmed_disk.is_empty() {
        let quoted_disk = shell_quote(trimmed_disk);
        quota_lines.push_str(&format!(
            "incus config device set {quoted_new_name} root size={quoted_disk} >/dev/null 2>&1 || incus config device override {quoted_new_name} root size={quoted_disk}\n"
        ));
    }
    let clean_io_limit = quotas.io_limit.trim();
    if !clean_io_limit.is_empty() && !clean_io_limit.eq_ignore_ascii_case("unlimited") {
        let quoted_io = shell_quote(clean_io_limit);
        quota_lines.push_str(&format!(
            "incus config device set {quoted_new_name} root limits.read={quoted_io} limits.write={quoted_io} >/dev/null 2>&1 || incus config device override {quoted_new_name} root limits.read={quoted_io} limits.write={quoted_io}\n"
        ));
    }
    quota_lines
}

fn build_clone_network_snippet(
    quoted_new_name: &str,
    new_name: &str,
    network_mode: &str,
    network_allowlist: &str,
    resolved_cidrs: &[String],
) -> String {
    let mut net_snippet = if network_mode == "allowlist" {
        acl_apply_shell_snippet(new_name, network_allowlist, resolved_cidrs, false)
    } else if network_mode == "offline" {
        format!(
            "incus config device remove {quoted_new_name} eth0 >/dev/null 2>&1 || true\nincus config device add {quoted_new_name} eth0 none >/dev/null 2>&1 || true"
        )
    } else {
        format!("incus config device remove {quoted_new_name} eth0 >/dev/null 2>&1 || true")
    };
    net_snippet.push_str(&format!(
        "\nincus config unset {quoted_new_name} user.aibox.egresslog >/dev/null 2>&1 || true"
    ));
    net_snippet
}

pub fn build_clone_environment_script(spec: &CloneScriptSpec<'_>) -> String {
    let quoted_new_name = shell_quote(spec.new_name);
    let quota_lines = build_clone_quota_lines(&quoted_new_name, &spec.quotas, spec.is_vm);
    let net_snippet = build_clone_network_snippet(
        &quoted_new_name,
        spec.new_name,
        spec.network_mode,
        spec.network_allowlist,
        spec.resolved_cidrs,
    );

    let start_snippet = if spec.should_start_after {
        // A clone inherits the template's container-bound proxy devices. The
        // template was stopped when the host session sockets went away (or its
        // `/run/user` path changed), so `incus start` would fail while binding
        // them. Drop the ephemeral proxies first; Start/Enter re-adds the ones
        // that match the current host session.
        let strip_proxies = strip_ephemeral_proxy_devices_script(spec.new_name);
        format!(
            "\necho \"@@STAGE:85:Starting cloned environment...\"\n{strip_proxies}\nincus start \"$DST\"\nfor _ in 1 2 3 4 5; do\n    if incus list \"$DST\" -f csv -c 4 | grep -q \"[0-9]\"; then\n        break\n    fi\n    sleep 1\ndone\n"
        )
    } else {
        String::new()
    };

    let rollback_trap = build_rollback_trap_snippet("DST");
    let workspace_snippet = workspace_create_snippet(spec.host_workspace_path);
    let root_dir_setup = if spec.host_environment_root.is_empty() {
        String::new()
    } else {
        format!(
            "ROOT_DIR={}\nmkdir -p \"$ROOT_DIR\"",
            shell_quote(&root_layout_workspace_path(spec.host_environment_root))
        )
    };

    render_template(
        CLONE_SCRIPT_TEMPLATE,
        &[
            ("SRC", &shell_quote(spec.source_name)),
            ("DST", &quoted_new_name),
            ("WORKSPACE", &shell_quote(spec.host_workspace_path)),
            ("SRC_WORKSPACE", &shell_quote(spec.source_workspace_path)),
            ("WS_PATH", &shell_quote(spec.container_workspace_path)),
            ("ROOT_DIR_SETUP", &root_dir_setup),
            ("ROLLBACK_TRAP", &rollback_trap),
            ("WORKSPACE_CREATE", &workspace_snippet),
            ("QUOTA_LINES", quota_lines.trim()),
            ("NET_SNIPPET", &net_snippet),
            ("START_SNIPPET", &start_snippet),
        ],
    )
}

pub fn prepare_clone_environment<R: HostResolver>(
    request: &CloneEnvironmentRequest<'_>,
    resolver: &R,
) -> Result<CloneEnvironmentPlan, ProvisionError> {
    if request.is_busy {
        return Err(ProvisionError::Busy);
    }
    if !request.does_source_exist {
        return Err(ProvisionError::SourceNotFound(
            request.source_name.to_string(),
        ));
    }
    let new_name = validate_new_environment_name(request.raw_new_name, request.existing_names)?;

    if !(0..=MAX_CPU_CORES).contains(&request.quotas.cpu_cores) {
        return Err(ProvisionError::InvalidCpuCores);
    }
    if !request.quotas.disk_quota_spec.trim().is_empty()
        && !is_valid_size_spec(request.quotas.disk_quota_spec)
    {
        return Err(ProvisionError::InvalidDiskQuota);
    }
    if !request.quotas.ram_limit_spec.trim().is_empty()
        && !is_valid_size_spec(request.quotas.ram_limit_spec)
    {
        return Err(ProvisionError::InvalidRamLimit);
    }

    let (clean_process_limit, clean_io_limit) =
        validate_limits(request.quotas.process_limit, request.quotas.io_limit)?;
    validate_swap_limit(request.quotas.swap_limit)?;

    let resolved_cidrs = if request.source_network_mode == "allowlist" {
        let entries = parse_allowlist_entries(request.source_network_allowlist);
        resolve_allowlist_cidrs(&entries, resolver).0
    } else {
        Vec::new()
    };

    let is_vm = is_vm_environment_type(request.source_environment_type);
    let environment_root =
        resolve_workspace_path(request.workspace_parent, &new_name, request.workspace_base)
            .map_err(ProvisionError::InvalidWorkspacePath)?;
    // A clone of a `home`-layout environment keeps that layout for its own
    // `<env>/home` folder; legacy sources stay on `/home/workspace`.
    let host_workspace_path = if request.source_is_home_layout {
        home_layout_workspace_path(&environment_root)
    } else {
        environment_root.clone()
    };
    let host_environment_root = if request.source_is_home_layout {
        environment_root.as_str()
    } else {
        ""
    };
    let script = build_clone_environment_script(&CloneScriptSpec {
        source_name: request.source_name,
        new_name: &new_name,
        host_workspace_path: &host_workspace_path,
        host_environment_root,
        container_workspace_path: request.source_container_workspace_path,
        source_workspace_path: request.source_workspace_path,
        quotas: ResourceQuotasSpec {
            cpu_cores: request.quotas.cpu_cores,
            ram_limit_spec: request.quotas.ram_limit_spec,
            disk_quota_spec: request.quotas.disk_quota_spec,
            process_limit: &clean_process_limit,
            io_limit: &clean_io_limit,
            swap_limit: request.quotas.swap_limit,
        },
        should_start_after: request.should_start_after,
        network_mode: request.source_network_mode,
        network_allowlist: request.source_network_allowlist,
        resolved_cidrs: &resolved_cidrs,
        is_vm,
    });

    Ok(CloneEnvironmentPlan {
        title: format!("Cloning '{}' to '{new_name}'", request.source_name),
        new_name,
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

    #[test]
    fn clone_environment_script_isolates_workspace_and_unsets_template_match_qt_test() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("aibox-prov-clone-{nanos}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let stub_dir = dir.join("stubs");
        fs::create_dir_all(&stub_dir).unwrap();
        let log_path = dir.join("incus.log");

        write_executable(
            &stub_dir.join("incus"),
            "#!/bin/sh\necho \"$@\" >> \"$AIBOX_STUB_LOG\"\n\
if [ \"$1\" = \"config\" ] && [ \"$2\" = \"get\" ]; then\n\
    case \"$4\" in\n\
        user.aibox.user) echo demo ;;\n\
        user.aibox.uid) echo 1000 ;;\n\
        user.aibox.gid) echo 1001 ;;\n\
    esac\n\
fi\nexit 0\n",
        );
        write_executable(&stub_dir.join("script"), "#!/bin/sh\nexec bash -c \"$4\"\n");
        write_executable(&stub_dir.join("sleep"), "#!/bin/sh\nexit 0\n");

        let workspace = dir.join("ws/cloned-box");
        let workspace_str = workspace.to_string_lossy().to_string();
        let script_path = dir.join("clone.sh");
        let script = build_clone_environment_script(&CloneScriptSpec {
            source_name: "node-tpl",
            new_name: "cloned-box",
            host_workspace_path: &workspace_str,
            host_environment_root: "",
            container_workspace_path: "/home/workspace",
            source_workspace_path: "",
            quotas: ResourceQuotasSpec {
                cpu_cores: 4,
                ram_limit_spec: "8GiB",
                disk_quota_spec: "40GiB",
                process_limit: "",
                io_limit: "",
                swap_limit: "",
            },
            should_start_after: false,
            network_mode: "online",
            network_allowlist: "",
            resolved_cidrs: &[],
            is_vm: false,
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
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");

        let log = fs::read_to_string(&log_path).unwrap();
        assert!(log.contains("copy node-tpl cloned-box --instance-only --stateless"));
        assert!(log.contains("config get node-tpl user.aibox.user"));
        assert!(log.contains(
            "config set cloned-box user.aibox.user=demo user.aibox.uid=1000 user.aibox.gid=1001"
        ));
        assert!(log.contains("config unset cloned-box user.aibox.template"));
        assert!(log.contains("config device remove cloned-box workspace"));
        assert!(log.contains(&format!(
            "config device add cloned-box workspace disk source={workspace_str} path=/home/workspace shift=true"
        )));
        assert!(log.contains("config set cloned-box limits.cpu=4"));
        assert!(log.contains("config set cloned-box limits.memory=8GiB"));
        assert!(workspace.is_dir());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clone_home_layout_snapshots_source_home_from_a_missing_parent() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("aibox-prov-clone-home-{nanos}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let stub_dir = dir.join("stubs");
        fs::create_dir_all(&stub_dir).unwrap();
        let log_path = dir.join("incus.log");
        let btrfs_log_path = dir.join("btrfs.log");

        write_executable(
            &stub_dir.join("incus"),
            "#!/bin/sh\necho \"$@\" >> \"$AIBOX_STUB_LOG\"\nexit 0\n",
        );
        write_executable(&stub_dir.join("script"), "#!/bin/sh\nexec bash -c \"$4\"\n");
        write_executable(&stub_dir.join("sleep"), "#!/bin/sh\nexit 0\n");
        // `stat -f` must fail for a path that does not exist, like the real
        // command, so the clone cannot probe the workspace parent too early.
        write_executable(
            &stub_dir.join("stat"),
            "#!/bin/sh\n\
             if [ \"$1\" = \"-f\" ] && [ \"$2\" = \"-c\" ] && [ \"$3\" = \"%T\" ]; then\n\
                 [ -e \"$4\" ] || exit 1\n\
                 echo btrfs\n\
                 exit 0\n\
             fi\n\
             if [ \"$1\" = \"-c\" ] && [ \"$2\" = \"%i\" ]; then\n\
                 [ -e \"$3\" ] || exit 1\n\
                 echo 256\n\
                 exit 0\n\
             fi\n\
             exec /usr/bin/stat \"$@\"\n",
        );
        write_executable(
            &stub_dir.join("btrfs"),
            "#!/bin/sh\necho \"$@\" >> \"$AIBOX_BTRFS_LOG\"\n\
             if [ \"$1\" = \"subvolume\" ] && [ \"$2\" = \"snapshot\" ]; then\n\
                 mkdir -p \"$(dirname \"$4\")\"\n\
                 cp -a \"$3/.\" \"$4/\"\n\
             fi\n\
             exit 0\n",
        );

        let environment_root = dir.join("ws/cloned-box");
        let environment_root_str = environment_root.to_string_lossy().to_string();
        let workspace = environment_root.join("home");
        let workspace_str = workspace.to_string_lossy().to_string();
        let source_workspace = dir.join("ws/template-box/home");
        fs::create_dir_all(&source_workspace).unwrap();
        fs::write(source_workspace.join(".bashrc"), "export AIBOX_SETUP=1\n").unwrap();
        let source_workspace_str = source_workspace.to_string_lossy().to_string();
        let script_path = dir.join("clone.sh");
        let script = build_clone_environment_script(&CloneScriptSpec {
            source_name: "template-box",
            new_name: "cloned-box",
            host_workspace_path: &workspace_str,
            host_environment_root: &environment_root_str,
            container_workspace_path: "/home/user",
            source_workspace_path: &source_workspace_str,
            quotas: ResourceQuotasSpec::default(),
            should_start_after: false,
            network_mode: "online",
            network_allowlist: "",
            resolved_cidrs: &[],
            is_vm: false,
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
            .env("AIBOX_BTRFS_LOG", &btrfs_log_path)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");

        let btrfs_log = fs::read_to_string(&btrfs_log_path).unwrap();
        assert!(
            btrfs_log.contains(&format!(
                "subvolume snapshot {source_workspace_str} {workspace_str}"
            )),
            "the clone must snapshot the template home, not create an empty one: {btrfs_log}"
        );
        assert_eq!(
            fs::read_to_string(workspace.join(".bashrc")).unwrap(),
            "export AIBOX_SETUP=1\n",
            "the cloned home must keep the template's shell setup"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clone_start_drops_stale_session_proxies_before_start() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("aibox-prov-clone-proxies-{nanos}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let stub_dir = dir.join("stubs");
        fs::create_dir_all(&stub_dir).unwrap();
        let log_path = dir.join("incus.log");

        // The template still carries the container-bound proxies from its last
        // session; their host sockets may be gone by the time the clone starts.
        write_executable(
            &stub_dir.join("incus"),
            r#"#!/bin/sh
echo "$@" >> "$AIBOX_STUB_LOG"
if [ "$1" = config ] && [ "$2" = device ] && [ "$3" = show ]; then
    printf 'pulse:\n  type: proxy\nx11:\n  type: proxy\nworkspace:\n  type: disk\n'
fi
if [ "$1" = list ]; then echo "10.0.0.5"; fi
exit 0
"#,
        );
        write_executable(&stub_dir.join("script"), "#!/bin/sh\nexec bash -c \"$4\"\n");
        write_executable(&stub_dir.join("sleep"), "#!/bin/sh\nexit 0\n");

        let workspace = dir.join("ws/cloned-box");
        let workspace_str = workspace.to_string_lossy().to_string();
        let script_path = dir.join("clone.sh");
        let script = build_clone_environment_script(&CloneScriptSpec {
            source_name: "node-tpl",
            new_name: "cloned-box",
            host_workspace_path: &workspace_str,
            host_environment_root: "",
            container_workspace_path: "/home/workspace",
            source_workspace_path: "",
            quotas: ResourceQuotasSpec {
                cpu_cores: 0,
                ram_limit_spec: "",
                disk_quota_spec: "",
                process_limit: "",
                io_limit: "",
                swap_limit: "",
            },
            should_start_after: true,
            network_mode: "online",
            network_allowlist: "",
            resolved_cidrs: &[],
            is_vm: false,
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
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");

        let log = fs::read_to_string(&log_path).unwrap();
        let start_at = log.find("start cloned-box").expect("clone must start");
        for stale in ["pulse", "x11"] {
            let remove = format!("config device remove cloned-box {stale}");
            let remove_at = log
                .find(&remove)
                .unwrap_or_else(|| panic!("expected {remove:?} in log: {log}"));
            assert!(
                remove_at < start_at,
                "stale proxy {stale} must be removed before starting: {log}"
            );
        }
        assert!(
            !log.split("config device show cloned-box")
                .nth(1)
                .unwrap_or_default()
                .contains("config device remove cloned-box workspace"),
            "the cloned workspace mount must survive the proxy cleanup: {log}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn runaway_limits_clone_script() {
        let clone_script = build_clone_environment_script(&CloneScriptSpec {
            source_name: "src",
            new_name: "dst",
            host_workspace_path: "/tmp/ws",
            host_environment_root: "",
            container_workspace_path: "/home/workspace",
            source_workspace_path: "",
            quotas: ResourceQuotasSpec {
                cpu_cores: 4,
                ram_limit_spec: "8GiB",
                disk_quota_spec: "40GiB",
                process_limit: "1024",
                io_limit: "100MB",
                swap_limit: "Off",
            },
            should_start_after: false,
            network_mode: "online",
            network_allowlist: "",
            resolved_cidrs: &[],
            is_vm: false,
        });
        assert!(clone_script.contains("limits.processes='1024'"));
        assert!(clone_script.contains("limits.read='100MB' limits.write='100MB'"));
        assert!(clone_script.contains("limits.memory.swap='false'"));
    }

    #[test]
    fn prepare_clone_environment_validates_inputs_with_typed_errors() {
        struct NoopResolver;
        impl HostResolver for NoopResolver {
            fn resolve_ipv4(&self, _host: &str) -> Vec<String> {
                Vec::new()
            }
        }
        let resolver = NoopResolver;
        let existing = vec!["taken".to_string()];

        let base_request = CloneEnvironmentRequest {
            is_busy: false,
            source_name: "src",
            does_source_exist: true,
            source_network_mode: "online",
            source_network_allowlist: "",
            source_environment_type: "CT",
            source_workspace_path: "/tmp/ws/src",
            source_container_workspace_path: "/home/workspace",
            source_is_home_layout: false,
            raw_new_name: "dst",
            existing_names: &existing,
            quotas: ResourceQuotasSpec {
                cpu_cores: 4,
                ram_limit_spec: "8GiB",
                disk_quota_spec: "40GiB",
                process_limit: "512",
                io_limit: "100MB",
                swap_limit: "",
            },
            should_start_after: false,
            workspace_parent: "",
            workspace_base: "/tmp/ws",
        };

        assert_eq!(
            prepare_clone_environment(
                &CloneEnvironmentRequest {
                    is_busy: true,
                    ..base_request
                },
                &resolver,
            )
            .unwrap_err(),
            ProvisionError::Busy
        );
        assert_eq!(
            prepare_clone_environment(
                &CloneEnvironmentRequest {
                    source_name: "missing",
                    does_source_exist: false,
                    ..base_request
                },
                &resolver,
            )
            .unwrap_err(),
            ProvisionError::SourceNotFound("missing".into())
        );
        assert_eq!(
            prepare_clone_environment(
                &CloneEnvironmentRequest {
                    raw_new_name: "!!!",
                    ..base_request
                },
                &resolver,
            )
            .unwrap_err(),
            ProvisionError::InvalidName
        );
        assert_eq!(
            prepare_clone_environment(
                &CloneEnvironmentRequest {
                    raw_new_name: "taken",
                    ..base_request
                },
                &resolver,
            )
            .unwrap_err(),
            ProvisionError::AlreadyExists("taken".into())
        );
        assert_eq!(
            prepare_clone_environment(
                &CloneEnvironmentRequest {
                    quotas: ResourceQuotasSpec {
                        cpu_cores: -1,
                        ..base_request.quotas
                    },
                    ..base_request
                },
                &resolver,
            )
            .unwrap_err(),
            ProvisionError::InvalidCpuCores
        );
        assert_eq!(
            prepare_clone_environment(
                &CloneEnvironmentRequest {
                    quotas: ResourceQuotasSpec {
                        disk_quota_spec: "bad",
                        ..base_request.quotas
                    },
                    ..base_request
                },
                &resolver,
            )
            .unwrap_err(),
            ProvisionError::InvalidDiskQuota
        );
        assert_eq!(
            prepare_clone_environment(
                &CloneEnvironmentRequest {
                    quotas: ResourceQuotasSpec {
                        ram_limit_spec: "bad",
                        ..base_request.quotas
                    },
                    ..base_request
                },
                &resolver,
            )
            .unwrap_err(),
            ProvisionError::InvalidRamLimit
        );
        assert_eq!(
            prepare_clone_environment(
                &CloneEnvironmentRequest {
                    quotas: ResourceQuotasSpec {
                        swap_limit: "bogus",
                        ..base_request.quotas
                    },
                    ..base_request
                },
                &resolver,
            )
            .unwrap_err(),
            ProvisionError::InvalidSwapLimit
        );

        // Empty size specs mean "inherit from the source", but zero, malformed,
        // and overflowing values must be rejected before the clone script runs.
        assert!(prepare_clone_environment(
            &CloneEnvironmentRequest {
                quotas: ResourceQuotasSpec {
                    disk_quota_spec: "",
                    ram_limit_spec: "",
                    ..base_request.quotas
                },
                ..base_request
            },
            &resolver,
        )
        .is_ok());
        for spec in ["0GiB", "-1GiB", "40G", "99999999999999999999GiB"] {
            assert_eq!(
                prepare_clone_environment(
                    &CloneEnvironmentRequest {
                        quotas: ResourceQuotasSpec {
                            disk_quota_spec: spec,
                            ..base_request.quotas
                        },
                        ..base_request
                    },
                    &resolver,
                )
                .unwrap_err(),
                ProvisionError::InvalidDiskQuota,
                "disk quota {spec:?} must be rejected"
            );
            assert_eq!(
                prepare_clone_environment(
                    &CloneEnvironmentRequest {
                        quotas: ResourceQuotasSpec {
                            ram_limit_spec: spec,
                            ..base_request.quotas
                        },
                        ..base_request
                    },
                    &resolver,
                )
                .unwrap_err(),
                ProvisionError::InvalidRamLimit,
                "RAM limit {spec:?} must be rejected"
            );
        }
    }

    #[test]
    fn clone_environment_script_uses_btrfs_snapshot_when_supported() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("aibox-prov-btrfs-clone-{nanos}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let stub_dir = dir.join("stubs");
        fs::create_dir_all(&stub_dir).unwrap();
        let src_ws = dir.join("ws/src-box");
        let dst_ws = dir.join("ws/dst-box");
        fs::create_dir_all(&src_ws).unwrap();
        let btrfs_log = dir.join("btrfs.log");

        write_executable(&stub_dir.join("incus"), "#!/bin/sh\nexit 0\n");
        write_executable(&stub_dir.join("script"), "#!/bin/sh\nexec bash -c \"$4\"\n");
        write_executable(&stub_dir.join("sleep"), "#!/bin/sh\nexit 0\n");
        write_executable(
            &stub_dir.join("stat"),
            "#!/bin/sh\ncase \"$*\" in\n    *%T*) echo btrfs; exit 0;;\n    *%i*) echo 256; exit 0;;\nesac\nexec /usr/bin/stat \"$@\"\n",
        );
        write_executable(
            &stub_dir.join("btrfs"),
            "#!/bin/sh\necho \"$@\" >> \"$AIBOX_BTRFS_LOG\"\nif [ \"$1\" = subvolume ] && [ \"$2\" = snapshot ]; then mkdir -p \"$4\"; fi\nexit 0\n",
        );

        let script_path = dir.join("clone.sh");
        let dst_ws_str = dst_ws.to_string_lossy().to_string();
        let src_ws_str = src_ws.to_string_lossy().to_string();
        let script = build_clone_environment_script(&CloneScriptSpec {
            source_name: "src-box",
            new_name: "dst-box",
            host_workspace_path: &dst_ws_str,
            host_environment_root: "",
            container_workspace_path: "/home/workspace",
            source_workspace_path: &src_ws_str,
            quotas: ResourceQuotasSpec {
                cpu_cores: 4,
                ram_limit_spec: "8GiB",
                disk_quota_spec: "40GiB",
                process_limit: "",
                io_limit: "",
                swap_limit: "",
            },
            should_start_after: false,
            network_mode: "online",
            network_allowlist: "",
            resolved_cidrs: &[],
            is_vm: false,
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
            .env("AIBOX_BTRFS_LOG", &btrfs_log)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");

        let log = fs::read_to_string(&btrfs_log).unwrap();
        assert!(
            log.contains(&format!(
                "subvolume snapshot {} {}",
                src_ws.display(),
                dst_ws.display()
            )),
            "expected btrfs subvolume snapshot, got: {log}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clone_environment_script_rolls_back_at_every_stage() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("aibox-prov-clone-rb-{nanos}"));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let stub_dir = base.join("stubs");
        fs::create_dir_all(&stub_dir).unwrap();

        write_executable(
            &stub_dir.join("incus"),
            r#"#!/bin/sh
echo "$@" >> "$AIBOX_STUB_LOG"
if [ "$1" = copy ] && [ "$FAIL_AT" = "copy" ]; then exit 2; fi
if [ "$1" = config ] && [ "$2" = device ] && [ "$3" = add ] && [ "$FAIL_AT" = "device_add" ]; then exit 3; fi
if [ "$1" = start ] && [ "$FAIL_AT" = "start" ]; then exit 4; fi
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

        for fail_at in ["copy", "device_add", "start"] {
            let ws = base.join(format!("ws-{fail_at}"));
            let log_path = base.join(format!("incus-{fail_at}.log"));
            let script_path = base.join(format!("clone-{fail_at}.sh"));
            let ws_str = ws.to_string_lossy().to_string();
            let script = build_clone_environment_script(&CloneScriptSpec {
                source_name: "src-tpl",
                new_name: "dst-rb",
                host_workspace_path: &ws_str,
                host_environment_root: "",
                container_workspace_path: "/home/workspace",
                source_workspace_path: "",
                quotas: ResourceQuotasSpec {
                    cpu_cores: 4,
                    ram_limit_spec: "8GiB",
                    disk_quota_spec: "40GiB",
                    process_limit: "",
                    io_limit: "",
                    swap_limit: "",
                },
                should_start_after: fail_at == "start",
                network_mode: "online",
                network_allowlist: "",
                resolved_cidrs: &[],
                is_vm: false,
            });
            fs::write(&script_path, script).unwrap();

            let output = Command::new("/bin/bash")
                .arg(&script_path)
                .env("PATH", &path_env)
                .env("AIBOX_STUB_LOG", &log_path)
                .env("FAIL_AT", fail_at)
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
            if fail_at == "copy" {
                assert!(!log.contains("delete dst-rb --force"), "log: {log}");
            } else {
                assert!(log.contains("delete dst-rb --force"), "log: {log}");
                assert!(
                    log.contains("network acl delete aibox-dst-rb"),
                    "log: {log}"
                );
            }
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn prepare_clone_treats_virtual_machine_type_as_vm() {
        let resolver = crate::network::allowlist::StaticResolver::default();
        let existing = vec!["vm-src".to_string()];
        let plan = prepare_clone_environment(
            &CloneEnvironmentRequest {
                is_busy: false,
                source_name: "vm-src",
                does_source_exist: true,
                source_network_mode: "online",
                source_network_allowlist: "",
                source_environment_type: "VIRTUAL-MACHINE",
                source_workspace_path: "/tmp/ws/vm-src",
                source_container_workspace_path: "/home/workspace",
                source_is_home_layout: false,
                raw_new_name: "vm-copy",
                existing_names: &existing,
                quotas: ResourceQuotasSpec {
                    cpu_cores: 2,
                    ram_limit_spec: "4GiB",
                    disk_quota_spec: "40GiB",
                    process_limit: "100",
                    io_limit: "10MiB",
                    swap_limit: "2GiB",
                },
                should_start_after: false,
                workspace_parent: "",
                workspace_base: "/tmp/ws",
            },
            &resolver,
        )
        .expect("vm clone plan");
        assert!(!plan.script.contains("limits.processes"));
        assert!(!plan.script.contains("limits.memory.swap"));
    }
}
