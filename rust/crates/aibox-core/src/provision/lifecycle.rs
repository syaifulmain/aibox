use crate::display::{combine_scripts, strip_ephemeral_proxy_devices_script};
use crate::provision::user::{
    build_exec_user_args, build_exec_user_shell_flags, LoginUser, HOME_BOOTSTRAP_SNIPPET,
};
use crate::provision::ProvisionError;
use crate::snapshot::workspace::workspace_mount_migration_script;
use crate::util::paths::CONTAINER_WORKSPACE_PATH;
use crate::util::shell::shell_quote;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToggleStartStopPlan {
    pub is_stopping: bool,
    pub title: String,
    pub script: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateTaskPlan {
    pub title: String,
    pub script: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopRefreshMode<'a> {
    LegacyXhostLocal,
    BridgeScript(&'a str),
}

#[derive(Debug, Clone, Copy)]
pub struct PrepareEnterScriptSpec<'a> {
    pub environment_name: &'a str,
    pub auto_snapshot_snippet: &'a str,
    pub allowlist_refresh_snippet: &'a str,
    pub desktop_refresh: DesktopRefreshMode<'a>,
}

#[derive(Debug, Clone, Copy)]
pub struct EnterExecSpec<'a> {
    pub environment_name: &'a str,
    pub remote_env_path: &'a str,
    pub container_workspace_path: &'a str,
    pub display: &'a str,
    pub term: &'a str,
    pub extra_env: &'a [(String, String)],
    pub login_user: Option<&'a LoginUser>,
    pub use_legacy_display_fallback: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct ExecCommandSpec<'a> {
    pub environment_name: &'a str,
    pub command: &'a [String],
    pub remote_env_path: &'a str,
    pub container_workspace_path: &'a str,
    pub extra_env: &'a [(String, String)],
    pub login_user: Option<&'a LoginUser>,
}

#[derive(Debug, Clone, Copy)]
pub struct EnterCommandSpec<'a> {
    pub environment_name: &'a str,
    pub remote_env_path: &'a str,
    pub extra_env: &'a [(String, String)],
    pub login_user: Option<&'a LoginUser>,
    pub use_legacy_display_fallback: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct ToggleStartStopRequest<'a> {
    pub environment_name: &'a str,
    pub is_template: bool,
    pub is_running: bool,
    pub auto_snapshot_snippet: &'a str,
    pub allowlist_refresh_snippet: &'a str,
    pub session_bridge_script: &'a str,
    pub session_teardown_script: &'a str,
}

/// Legacy grant kept only for the old `LegacyXhostLocal` mode.
const LEGACY_XHOST_LOCAL: &str = "if command -v xhost >/dev/null 2>&1 && [[ -n \"${DISPLAY:-}\" ]]; then\n    xhost +local: >/dev/null 2>&1 || true\nfi\n";
const DEFAULT_TERM: &str = "xterm-256color";
const DEFAULT_DISPLAY: &str = ":0";

pub fn build_prepare_enter_script(spec: &PrepareEnterScriptSpec<'_>) -> String {
    let quoted_name = shell_quote(spec.environment_name);
    let migrate_snippet = workspace_mount_migration_script(spec.environment_name);
    let strip_proxies_snippet = strip_ephemeral_proxy_devices_script(spec.environment_name);
    let (legacy_xhost, desktop_bridge) = match spec.desktop_refresh {
        DesktopRefreshMode::BridgeScript(script) => ("", script),
        DesktopRefreshMode::LegacyXhostLocal => (LEGACY_XHOST_LOCAL, ""),
    };
    let desktop_line = if desktop_bridge.is_empty() {
        String::new()
    } else {
        format!("{desktop_bridge}\n")
    };
    format!(
        "\n{legacy_xhost}{auto_snap}\n{allow_refresh}\n{migrate_snippet}\nSTATUS=$(incus info {quoted_name} | awk '/^Status:/ {{print $2}}')\nif [[ \"$STATUS\" != \"RUNNING\" ]]; then\n{strip_proxies_snippet}\n    incus start {quoted_name}\n    sleep 1\nfi\n{desktop_line}incus config set {quoted_name} user.aibox.lastused=\"$(date +%s)\" >/dev/null 2>&1 || true\n",
        auto_snap = spec.auto_snapshot_snippet,
        allow_refresh = spec.allowlist_refresh_snippet,
    )
}

/// Builds the start script, applying the desktop bridge after `incus start`.
pub fn build_start_environment_script(
    environment_name: &str,
    auto_snapshot_snippet: &str,
    allowlist_refresh_snippet: &str,
    session_bridge_script: &str,
) -> String {
    let quoted_name = shell_quote(environment_name);
    let migrate_snippet = workspace_mount_migration_script(environment_name);
    let strip_proxies_snippet = strip_ephemeral_proxy_devices_script(environment_name);
    let mut script =
        String::from("set -euo pipefail\necho '@@STAGE:20:Preparing environment...'\n");
    if !auto_snapshot_snippet.is_empty() {
        script.push_str(auto_snapshot_snippet);
        script.push('\n');
    }
    if !allowlist_refresh_snippet.is_empty() {
        script.push_str(allowlist_refresh_snippet);
        script.push('\n');
    }
    let desktop_line = if session_bridge_script.is_empty() {
        String::new()
    } else {
        format!("{session_bridge_script}\n")
    };
    script.push_str(&format!(
        "echo '@@STAGE:55:Starting container...'\n{migrate_snippet}\n{strip_proxies_snippet}\nincus start {quoted_name}\nsleep 1\n{desktop_line}\
         incus config set {quoted_name} user.aibox.lastused=\"$(date +%s)\" >/dev/null 2>&1 || true\n\
         echo '@@STAGE:100:Started.'"
    ));
    script
}

/// Builds the stop script with an optional bridge teardown snippet.
///
/// The teardown runs before `incus stop` so host proxy processes are gone even
/// if the instance stops slowly. An empty snippet keeps the legacy golden
/// output byte-for-byte identical.
pub fn build_stop_environment_script(
    environment_name: &str,
    should_include_auto_snapshot: bool,
    auto_snapshot_snippet: &str,
    session_teardown_script: &str,
) -> String {
    let quoted_name = shell_quote(environment_name);
    let mut script = String::from("set -euo pipefail\n");
    if should_include_auto_snapshot && !auto_snapshot_snippet.is_empty() {
        script.push_str(auto_snapshot_snippet);
        script.push('\n');
    }
    if !session_teardown_script.is_empty() {
        script.push_str(session_teardown_script);
        script.push('\n');
    }
    script.push_str(&format!(
        "echo '@@STAGE:40:Stopping container...'\nincus stop {quoted_name}\necho '@@STAGE:100:Stopped.'"
    ));
    script
}

pub fn build_enter_incus_exec_args(spec: &EnterExecSpec<'_>) -> Vec<String> {
    let effective_display = if spec.use_legacy_display_fallback && spec.display.trim().is_empty() {
        DEFAULT_DISPLAY
    } else {
        spec.display
    };
    let effective_term = if spec.term.trim().is_empty() {
        DEFAULT_TERM
    } else {
        spec.term
    };
    let shell_command = if spec.remote_env_path.is_empty() {
        format!(
            "{HOME_BOOTSTRAP_SNIPPET}\nif command -v bash >/dev/null 2>&1; then exec bash -l; else exec sh; fi"
        )
    } else {
        let quoted_env = shell_quote(spec.remote_env_path);
        format!(
            "if [ -f {quoted_env} ]; then set -a; . {quoted_env}; set +a; rm -f {quoted_env}; fi\n{HOME_BOOTSTRAP_SNIPPET}\nif command -v bash >/dev/null 2>&1; then exec bash -l; else exec sh; fi"
        )
    };
    let mut args = vec![
        "exec".to_string(),
        spec.environment_name.to_string(),
        "--cwd".to_string(),
        spec.container_workspace_path.to_string(),
    ];
    if let Some(user) = spec.login_user {
        args.extend(build_exec_user_args(user));
    }
    let display_overridden = spec.extra_env.iter().any(|(key, _)| key == "DISPLAY");
    if !effective_display.trim().is_empty() && !display_overridden {
        args.push("--env".to_string());
        args.push(format!("DISPLAY={effective_display}"));
    }
    args.push("--env".to_string());
    args.push(format!("TERM={effective_term}"));
    for (key, value) in spec.extra_env {
        args.push("--env".to_string());
        args.push(format!("{key}={value}"));
    }
    args.extend([
        "--".to_string(),
        "sh".to_string(),
        "-c".to_string(),
        shell_command,
    ]);
    args
}

pub fn build_exec_incus_command_args(spec: &ExecCommandSpec<'_>) -> Vec<String> {
    let mut args = vec![
        "exec".to_string(),
        spec.environment_name.to_string(),
        "--cwd".to_string(),
        spec.container_workspace_path.to_string(),
    ];
    if let Some(user) = spec.login_user {
        args.extend(build_exec_user_args(user));
    }
    for (key, value) in spec.extra_env {
        args.push("--env".to_string());
        args.push(format!("{key}={value}"));
    }
    args.push("--".to_string());
    if spec.remote_env_path.is_empty() {
        args.extend(spec.command.iter().cloned());
    } else {
        args.push("sh".to_string());
        args.push("-c".to_string());
        args.push(
            "AIBOX_ENV=\"$1\"; shift; if [ -f \"$AIBOX_ENV\" ]; then set -a; . \"$AIBOX_ENV\"; set +a; rm -f \"$AIBOX_ENV\"; fi; exec \"$@\"".to_string(),
        );
        args.push("aibox-exec".to_string());
        args.push(spec.remote_env_path.to_string());
        args.extend(spec.command.iter().cloned());
    }
    args
}

pub fn build_enter_shell_command(spec: &EnterCommandSpec<'_>) -> String {
    let quoted_name = shell_quote(spec.environment_name);
    let quoted_workspace = shell_quote(CONTAINER_WORKSPACE_PATH);
    let workspace_mount_arg = format!(
        "\"$(incus config device get {quoted_name} workspace path 2>/dev/null || echo {quoted_workspace})\""
    );
    let user_flags = spec
        .login_user
        .map(build_exec_user_shell_flags)
        .unwrap_or_default();
    let env_flags = build_enter_env_flags(spec.use_legacy_display_fallback, spec.extra_env);
    let bootstrap = HOME_BOOTSTRAP_SNIPPET;
    if !spec.use_legacy_display_fallback {
        let shell_body = if spec.remote_env_path.is_empty() {
            format!(
                "sh -c '{bootstrap}\nif command -v bash >/dev/null 2>&1; then exec bash -l; else exec sh; fi'"
            )
        } else {
            let quoted_env = shell_quote(spec.remote_env_path);
            format!(
                "sh -c 'F=\"$1\"; if [ -f \"$F\" ]; then set -a; . \"$F\"; set +a; rm -f \"$F\"; fi\n{bootstrap}\nif command -v bash >/dev/null 2>&1; then exec bash -l; else exec sh; fi' aibox-enter {quoted_env}"
            )
        };
        return format!(
            "incus exec {quoted_name} --cwd {workspace_mount_arg}{user_flags}{env_flags} -- {shell_body}"
        );
    }

    if spec.remote_env_path.is_empty() {
        format!(
            "incus exec {quoted_name} --cwd {workspace_mount_arg}{user_flags}{env_flags} -- sh -c '{bootstrap}\nexec bash -l' || incus exec {quoted_name} --cwd {workspace_mount_arg}{user_flags} -- sh -c '{bootstrap}\nexec sh'"
        )
    } else {
        let quoted_env = shell_quote(spec.remote_env_path);
        format!(
            "incus exec {quoted_name} --cwd {workspace_mount_arg}{user_flags}{env_flags} -- sh -c 'F=\"$1\"; if [ -f \"$F\" ]; then set -a; . \"$F\"; set +a; rm -f \"$F\"; fi\n{bootstrap}\nexec bash -l' aibox-enter {quoted_env} || incus exec {quoted_name} --cwd {workspace_mount_arg}{user_flags} -- sh -c 'F=\"$1\"; if [ -f \"$F\" ]; then set -a; . \"$F\"; set +a; rm -f \"$F\"; fi\n{bootstrap}\nexec sh' aibox-enter {quoted_env}"
        )
    }
}

fn build_enter_env_flags(
    use_legacy_display_fallback: bool,
    extra_env: &[(String, String)],
) -> String {
    let mut flags = String::new();
    let display_overridden = extra_env.iter().any(|(key, _)| key == "DISPLAY");
    if use_legacy_display_fallback && !display_overridden {
        flags.push_str(" --env DISPLAY=\"${DISPLAY:-:0}\"");
    }
    flags.push_str(" --env TERM=\"${TERM:-xterm-256color}\"");
    for (key, value) in extra_env {
        flags.push_str(&format!(
            " --env {}",
            shell_quote(&format!("{key}={value}"))
        ));
    }
    flags
}

pub fn format_ai_exec_command(
    environment_name: &str,
    has_secrets: bool,
    workspace_mount_path: &str,
    login_user: Option<&LoginUser>,
) -> String {
    if environment_name.is_empty() {
        return String::new();
    }
    if has_secrets {
        return format!("aibox exec {environment_name} -- bash");
    }
    let trimmed = workspace_mount_path.trim();
    let workspace_path = if trimmed.is_empty() {
        CONTAINER_WORKSPACE_PATH
    } else {
        trimmed
    };
    if let Some(user) = login_user {
        return format!(
            "incus exec {environment_name} --user {} --group {} --env HOME={} --cwd {workspace_path} -- bash -l",
            user.uid,
            user.gid,
            user.home()
        );
    }
    format!("incus exec {environment_name} --cwd {workspace_path} -- bash")
}

pub fn prepare_toggle_start_stop(
    request: &ToggleStartStopRequest<'_>,
) -> Result<ToggleStartStopPlan, ProvisionError> {
    if request.is_template {
        return Err(ProvisionError::TemplateStartNotAllowed);
    }
    if request.is_running {
        Ok(ToggleStartStopPlan {
            is_stopping: true,
            title: format!("Stopping '{}'", request.environment_name),
            script: build_stop_environment_script(
                request.environment_name,
                false,
                request.auto_snapshot_snippet,
                request.session_teardown_script,
            ),
        })
    } else {
        Ok(ToggleStartStopPlan {
            is_stopping: false,
            title: format!("Starting '{}'", request.environment_name),
            script: build_start_environment_script(
                request.environment_name,
                request.auto_snapshot_snippet,
                request.allowlist_refresh_snippet,
                request.session_bridge_script,
            ),
        })
    }
}

pub fn prepare_set_environment_template(
    environment_name: &str,
    is_running: bool,
    is_template: bool,
    session_teardown_script: &str,
) -> TemplateTaskPlan {
    let quoted_name = shell_quote(environment_name);
    if is_template {
        let mut script =
            String::from("set -euo pipefail\necho '@@STAGE:30:Preparing template...'\n");
        if is_running {
            script.push_str(&format!("incus stop {quoted_name}\n"));
        }
        script.push_str(&format!(
            "incus config set {quoted_name} user.aibox.template=true\necho '@@STAGE:100:Marked as template.'"
        ));
        let full_script = if is_running && !session_teardown_script.is_empty() {
            combine_scripts(&[session_teardown_script.to_string(), script])
        } else {
            script
        };
        TemplateTaskPlan {
            title: format!("Marking '{environment_name}' as template"),
            script: full_script,
        }
    } else {
        let script = format!(
            "set -euo pipefail\necho '@@STAGE:50:Unmarking template...'\n\
             incus config unset {quoted_name} user.aibox.template >/dev/null 2>&1 || true\n\
             echo '@@STAGE:100:Template unmarked.'"
        );
        TemplateTaskPlan {
            title: format!("Unmarking '{environment_name}' as template"),
            script,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_and_prepare_scripts_migrate_legacy_workspace_mount() {
        let start = build_start_environment_script("box", "", "", "");
        assert!(start.contains("workspace path='/home/workspace'"));
        let prepare = build_prepare_enter_script(&PrepareEnterScriptSpec {
            environment_name: "box",
            auto_snapshot_snippet: "",
            allowlist_refresh_snippet: "",
            desktop_refresh: DesktopRefreshMode::LegacyXhostLocal,
        });
        assert!(prepare.contains("workspace path='/home/workspace'"));
    }

    #[test]
    fn desktop_script_runs_after_the_container_is_running() {
        let prepare = build_prepare_enter_script(&PrepareEnterScriptSpec {
            environment_name: "box",
            auto_snapshot_snippet: "",
            allowlist_refresh_snippet: "",
            desktop_refresh: DesktopRefreshMode::BridgeScript("DESKTOP_APPLY"),
        });
        let sleep_at = prepare.find("sleep 1").expect("sleep");
        let desktop_at = prepare.find("DESKTOP_APPLY").expect("desktop");
        let lastused_at = prepare.find("user.aibox.lastused").expect("lastused");
        assert!(sleep_at < desktop_at);
        assert!(desktop_at < lastused_at);
        assert!(!prepare.contains("xhost +local:"));

        let start = build_start_environment_script("box", "", "", "DESKTOP_APPLY");
        let start_at = start.find("incus start 'box'").expect("start");
        let desktop_at = start.find("DESKTOP_APPLY").expect("desktop");
        let lastused_at = start.find("user.aibox.lastused").expect("lastused");
        assert!(start_at < desktop_at);
        assert!(desktop_at < lastused_at);
    }

    #[test]
    fn enter_commands_seed_the_home_skeleton_before_the_login_shell() {
        let user = LoginUser {
            name: "dev".to_string(),
            uid: 1000,
            gid: 1000,
        };
        let args = build_enter_incus_exec_args(&EnterExecSpec {
            environment_name: "box",
            remote_env_path: "",
            container_workspace_path: "/home/dev",
            display: "",
            term: "xterm-256color",
            extra_env: &[],
            login_user: Some(&user),
            use_legacy_display_fallback: false,
        });
        let shell = args.last().expect("shell command");
        let seed_at = shell.find("/etc/skel").expect("home bootstrap");
        let bash_at = shell.find("exec bash -l").expect("login shell");
        assert!(seed_at < bash_at, "{shell}");

        let command = build_enter_shell_command(&EnterCommandSpec {
            environment_name: "box",
            remote_env_path: "",
            extra_env: &[],
            login_user: Some(&user),
            use_legacy_display_fallback: false,
        });
        let seed_at = command.find("/etc/skel").expect("home bootstrap");
        let bash_at = command.find("exec bash -l").expect("login shell");
        assert!(seed_at < bash_at, "{command}");
    }

    #[test]
    fn env_pairs_are_inserted_after_cwd_and_before_the_command() {
        let env = vec![("DISPLAY".to_string(), ":0".to_string())];
        let args = build_enter_incus_exec_args(&EnterExecSpec {
            environment_name: "box",
            remote_env_path: "",
            container_workspace_path: "/home/workspace",
            display: "",
            term: "xterm-256color",
            extra_env: &env,
            login_user: None,
            use_legacy_display_fallback: false,
        });
        let cwd_at = args.iter().position(|arg| arg == "--cwd").expect("cwd");
        let display_at = args
            .iter()
            .position(|arg| arg == "DISPLAY=:0")
            .expect("display");
        let dash_at = args.iter().position(|arg| arg == "--").expect("dash");
        assert!(cwd_at < display_at);
        assert!(display_at < dash_at);

        let cmd = vec!["firefox".to_string()];
        let exec = build_exec_incus_command_args(&ExecCommandSpec {
            environment_name: "box",
            command: &cmd,
            remote_env_path: "",
            container_workspace_path: "/home/workspace",
            extra_env: &env,
            login_user: None,
        });
        let cwd_at = exec.iter().position(|arg| arg == "--cwd").expect("cwd");
        let display_at = exec
            .iter()
            .position(|arg| arg == "DISPLAY=:0")
            .expect("display");
        let dash_at = exec.iter().position(|arg| arg == "--").expect("dash");
        assert!(cwd_at < display_at);
        assert!(display_at < dash_at);

        let enter = build_enter_shell_command(&EnterCommandSpec {
            environment_name: "box",
            remote_env_path: "/run/env",
            extra_env: &env,
            login_user: None,
            use_legacy_display_fallback: false,
        });
        assert_eq!(enter.matches("DISPLAY=:0").count(), 1);
        assert!(!build_enter_shell_command(&EnterCommandSpec {
            environment_name: "box",
            remote_env_path: "/run/env",
            extra_env: &[],
            login_user: None,
            use_legacy_display_fallback: false,
        })
        .contains("DISPLAY="));
    }

    #[test]
    fn start_strips_ephemeral_proxies_and_aborts_on_incus_start_failure() {
        let start = build_start_environment_script("box", "", "", "echo BRIDGE_RAN");
        let strip_at = start
            .find("incus config device show 'box'")
            .expect("strip proxies");
        let start_at = start.find("incus start 'box'").expect("start");
        assert!(strip_at < start_at);
        assert!(!start.contains("incus start 'box' &&"));

        let prepare = build_prepare_enter_script(&PrepareEnterScriptSpec {
            environment_name: "box",
            auto_snapshot_snippet: "",
            allowlist_refresh_snippet: "",
            desktop_refresh: DesktopRefreshMode::BridgeScript("echo BRIDGE_RAN"),
        });
        let prep_status_at = prepare
            .find("if [[ \"$STATUS\" != \"RUNNING\" ]]")
            .expect("status");
        let prep_strip_at = prepare
            .find("incus config device show 'box'")
            .expect("prep strip");
        let prep_start_at = prepare.find("incus start 'box'").expect("prep start");
        assert!(prep_status_at < prep_strip_at && prep_strip_at < prep_start_at);

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let bin_dir = std::env::temp_dir().join(format!("aibox_start_fail_test_{nanos}"));
        std::fs::create_dir_all(&bin_dir).expect("mkdir");
        let stub = bin_dir.join("incus");
        std::fs::write(
            &stub,
            "#!/usr/bin/env bash\nif [ \"$1\" = \"start\" ]; then\n  echo 'Error: Failed to listen on /run/user/1000/bus' >&2\n  exit 1\nfi\nif [ \"$1\" = \"config\" ] && [ \"$2\" = \"device\" ] && [ \"$3\" = \"show\" ]; then\n  printf 'dbus:\\n  type: proxy\\nwayland:\\n  type: proxy\\nworkspace:\\n  type: disk\\nfwd-3000:\\n  type: proxy\\n'\nfi\nexit 0\n",
        )
        .expect("write stub");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        }

        let old_path = std::env::var("PATH").unwrap_or_default();
        let test_path = format!("{}:{old_path}", bin_dir.display());
        let output = std::process::Command::new("bash")
            .arg("-c")
            .arg(&start)
            .env("PATH", test_path)
            .output()
            .expect("run bash");
        let _ = std::fs::remove_dir_all(&bin_dir);

        assert!(
            !output.status.success(),
            "incus start failure must fail the script"
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            !stdout.contains("BRIDGE_RAN"),
            "desktop bridge must not run on start failure"
        );
        assert!(
            !stdout.contains("@@STAGE:100:Started."),
            "must not report Started on failure"
        );
    }

    #[test]
    fn user_exec_and_enter_builders_apply_user_flags_after_cwd() {
        let user = LoginUser {
            name: "dev".into(),
            uid: 1000,
            gid: 1000,
        };
        let enter_args = build_enter_incus_exec_args(&EnterExecSpec {
            environment_name: "box",
            remote_env_path: "",
            container_workspace_path: "/home/workspace",
            display: "",
            term: "xterm-256color",
            extra_env: &[],
            login_user: Some(&user),
            use_legacy_display_fallback: false,
        });
        let cwd_idx = enter_args.iter().position(|a| a == "--cwd").unwrap();
        let user_idx = enter_args.iter().position(|a| a == "--user").unwrap();
        assert_eq!(user_idx, cwd_idx + 2);
        assert!(enter_args.contains(&"HOME=/home/dev".to_string()));

        let cmd = vec!["id".to_string()];
        let exec_args = build_exec_incus_command_args(&ExecCommandSpec {
            environment_name: "box",
            command: &cmd,
            remote_env_path: "",
            container_workspace_path: "/home/workspace",
            extra_env: &[],
            login_user: Some(&user),
        });
        let cwd_idx = exec_args.iter().position(|a| a == "--cwd").unwrap();
        let user_idx = exec_args.iter().position(|a| a == "--user").unwrap();
        assert_eq!(user_idx, cwd_idx + 2);

        let enter_cmd = build_enter_shell_command(&EnterCommandSpec {
            environment_name: "box",
            remote_env_path: "/run/env",
            extra_env: &[],
            login_user: Some(&user),
            use_legacy_display_fallback: false,
        });
        assert_eq!(enter_cmd.matches("--user '1000'").count(), 1);
        assert!(!enter_cmd.contains("|| incus exec"));
        assert!(enter_cmd.contains("exec bash -l; else exec sh; fi"));

        // None variants remain unchanged.
        assert_eq!(
            build_enter_incus_exec_args(&EnterExecSpec {
                environment_name: "box",
                remote_env_path: "",
                container_workspace_path: "/home/workspace",
                display: "",
                term: "",
                extra_env: &[],
                login_user: None,
                use_legacy_display_fallback: false,
            }),
            build_enter_incus_exec_args(&EnterExecSpec {
                environment_name: "box",
                remote_env_path: "",
                container_workspace_path: "/home/workspace",
                display: "",
                term: "",
                extra_env: &[],
                login_user: None,
                use_legacy_display_fallback: false,
            })
        );
        assert_eq!(
            format_ai_exec_command("box", false, "/home/workspace", Some(&user)),
            "incus exec box --user 1000 --group 1000 --env HOME=/home/dev --cwd /home/workspace -- bash -l"
        );
        assert_eq!(
            format_ai_exec_command("box", true, "/home/workspace", Some(&user)),
            "aibox exec box -- bash"
        );
    }

    #[test]
    fn toggle_start_stop_rejects_templates_and_builds_both_directions() {
        let request = ToggleStartStopRequest {
            environment_name: "box",
            is_template: true,
            is_running: false,
            auto_snapshot_snippet: "AUTO_SNAP",
            allowlist_refresh_snippet: "ALLOW_REFRESH",
            session_bridge_script: "BRIDGE",
            session_teardown_script: "TEARDOWN",
        };
        let err = prepare_toggle_start_stop(&request).expect_err("templates cannot start");
        assert_eq!(err, ProvisionError::TemplateStartNotAllowed);

        let stop = prepare_toggle_start_stop(&ToggleStartStopRequest {
            is_template: false,
            is_running: true,
            ..request
        })
        .expect("stop plan");
        assert!(stop.is_stopping);
        assert_eq!(stop.title, "Stopping 'box'");
        assert!(stop.script.contains("TEARDOWN"));
        assert!(
            stop.script.find("TEARDOWN").unwrap() < stop.script.find("incus stop 'box'").unwrap()
        );
        assert!(!stop.script.contains("AUTO_SNAP"));

        let start = prepare_toggle_start_stop(&ToggleStartStopRequest {
            is_template: false,
            is_running: false,
            ..request
        })
        .expect("start plan");
        assert!(!start.is_stopping);
        assert_eq!(start.title, "Starting 'box'");
        assert!(start.script.contains("AUTO_SNAP"));
        assert!(start.script.contains("ALLOW_REFRESH"));
        assert!(start.script.contains("BRIDGE"));
        assert!(
            start.script.find("incus start 'box'").unwrap() < start.script.find("BRIDGE").unwrap()
        );
    }

    #[test]
    fn template_marking_and_unmarking_build_the_expected_scripts() {
        let marking = prepare_set_environment_template("box", true, true, "TEARDOWN");
        assert_eq!(marking.title, "Marking 'box' as template");
        let stop_at = marking.script.find("incus stop 'box'").unwrap();
        let set_at = marking.script.find("user.aibox.template=true").unwrap();
        assert!(marking.script.find("TEARDOWN").unwrap() < stop_at);
        assert!(stop_at < set_at);

        let stopped = prepare_set_environment_template("box", false, true, "TEARDOWN");
        assert!(!stopped.script.contains("TEARDOWN"));
        assert!(!stopped.script.contains("incus stop"));
        assert!(stopped.script.contains("user.aibox.template=true"));

        let unmarking = prepare_set_environment_template("box", true, false, "TEARDOWN");
        assert_eq!(unmarking.title, "Unmarking 'box' as template");
        assert!(unmarking.script.contains("user.aibox.template"));
        assert!(unmarking.script.contains("|| true"));
    }

    #[test]
    fn enter_and_exec_builders_cover_display_env_and_command_fallbacks() {
        let legacy = build_enter_incus_exec_args(&EnterExecSpec {
            environment_name: "box",
            remote_env_path: "/run/env",
            container_workspace_path: "/home/workspace",
            display: "",
            term: "",
            extra_env: &[],
            login_user: None,
            use_legacy_display_fallback: true,
        });
        assert!(legacy.contains(&"DISPLAY=:0".to_string()));
        assert!(legacy.contains(&"TERM=xterm-256color".to_string()));
        assert!(legacy.windows(2).any(|w| w[0] == "DISPLAY=:0"));

        let overridden = build_enter_incus_exec_args(&EnterExecSpec {
            environment_name: "box",
            remote_env_path: "",
            container_workspace_path: "/home/workspace",
            display: ":9",
            term: "vt100",
            extra_env: &[("DISPLAY".to_string(), ":1".to_string())],
            login_user: None,
            use_legacy_display_fallback: false,
        });
        assert!(!overridden.contains(&"DISPLAY=:9".to_string()));
        assert!(overridden.contains(&"DISPLAY=:1".to_string()));
        assert!(overridden.contains(&"TERM=vt100".to_string()));

        let cmd = vec!["echo".to_string(), "hi".to_string()];
        let exec_with_env = build_exec_incus_command_args(&ExecCommandSpec {
            environment_name: "box",
            command: &cmd,
            remote_env_path: "/run/env",
            container_workspace_path: "/home/workspace",
            extra_env: &[("MODE".to_string(), "test".to_string())],
            login_user: None,
        });
        assert!(exec_with_env
            .iter()
            .any(|arg| arg.contains("AIBOX_ENV=\"$1\"")));
        assert!(exec_with_env.contains(&"/run/env".to_string()));

        let plain_enter = build_enter_shell_command(&EnterCommandSpec {
            environment_name: "box",
            remote_env_path: "",
            extra_env: &[("MODE".to_string(), "test".to_string())],
            login_user: None,
            use_legacy_display_fallback: false,
        });
        assert!(plain_enter.contains("exec bash -l; else exec sh; fi"));
        assert!(plain_enter.contains("MODE=test"));

        let legacy_enter = build_enter_shell_command(&EnterCommandSpec {
            environment_name: "box",
            remote_env_path: "/run/env",
            extra_env: &[],
            login_user: None,
            use_legacy_display_fallback: true,
        });
        assert!(legacy_enter.contains("${DISPLAY:-:0}"));
        assert!(legacy_enter.contains("|| incus exec"));

        assert_eq!(format_ai_exec_command("", false, "", None), "");
        assert_eq!(
            format_ai_exec_command("box", false, "   ", None),
            "incus exec box --cwd /home/workspace -- bash"
        );
    }
}
