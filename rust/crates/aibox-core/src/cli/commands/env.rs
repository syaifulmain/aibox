use std::fs::{self, OpenOptions};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

use chrono::{Local, Utc};
use serde_json::Value;

use crate::cli::commands::{require_environment, run_script_with_task_lock, to_json_qt_indented};
use crate::cli::{CliIo, ExitCode, ParsedArgs};
use crate::display::{
    combine_scripts, detect_host_dbus, stop_dbus_bridge_script_with, SessionBridgePlans,
};
use crate::engine::Engine;
use crate::history::{record_operation_history, RecordOperationParams};
use crate::incus::list::Environment;
use crate::network::acl::build_allowlist_refresh_if_needed;
use crate::network::allowlist::SystemResolver;
use crate::process::CommandRunner;
use crate::provision::capture::{
    build_capture_argv, build_capture_install_script, default_capture_path,
    map_capture_path_to_host, CaptureCommandSpec, DEFAULT_CAPTURE_WAIT_SECS,
};
use crate::provision::is_vm_environment_type;
use crate::provision::lifecycle::{
    build_enter_incus_exec_args, build_exec_incus_command_args, build_prepare_enter_script,
    build_start_environment_script, build_stop_environment_script, DesktopRefreshMode,
    EnterExecSpec, ExecCommandSpec, PrepareEnterScriptSpec,
};
use crate::provision::user::build_runtime_dir_owner_snippet;
use crate::secrets::inject::push_environment_secrets_to_container_redacting;
use crate::secrets::zeroize_string;
use crate::services::system_diff::{
    capture_system_state_script, diff_system_state, format_system_change_summary,
    parse_system_state,
};
use crate::session::{
    prepare_recorded_session_paths, prune_recorded_sessions, redact_session_log_file,
    sessions_dir_path, DEFAULT_PRUNE_MAX_PER_ENV, DEFAULT_PRUNE_MAX_TOTAL_BYTES,
};
use crate::snapshot::auto::{decide_auto_snapshot, AutoSnapshotRequest};
use crate::snapshot::workspace::container_workspace_path_for;
use crate::workspace::file_access::attach_file_access_fields;

fn build_auto_snapshot_if_needed(engine: &Engine, env: &Environment) -> String {
    let now = Local::now();
    let now_epoch = now.timestamp();
    let now_local_stamp = now.format("%Y%m%d-%H%M%S").to_string();
    decide_auto_snapshot(&AutoSnapshotRequest {
        environment_name: &env.name,
        is_template: env.is_template,
        is_auto_snapshot_enabled: env.auto_snapshot_enabled,
        snapshots: &env.snapshots,
        workspace_path: &env.workspace_path,
        is_workspace_snapshot_enabled: env.workspace_snapshot_enabled,
        keep_count: engine.config.auto_snapshot_keep,
        last_attempt_epoch: None,
        now_epoch,
        now_local_stamp: &now_local_stamp,
    })
    .unwrap_or_default()
}

fn build_allowlist_refresh_for_env(env: &Environment) -> String {
    let resolver = SystemResolver;
    build_allowlist_refresh_if_needed(
        &env.name,
        &env.network_mode,
        &env.network_allowlist,
        env.egress_recording,
        &resolver,
    )
}

fn prepare_environment_script_with_plans(
    engine: &Engine,
    env: &Environment,
    plans: &SessionBridgePlans,
) -> String {
    let auto_snap = build_auto_snapshot_if_needed(engine, env);
    let allow_refresh = build_allowlist_refresh_for_env(env);
    let mut session = plans.build_bridge_script();
    if let Some(user) = env.login_user() {
        let runtime_dir_snippet =
            build_runtime_dir_owner_snippet(&env.name, &user, &plans.session_env());
        if !runtime_dir_snippet.is_empty() {
            session = combine_scripts(&[session, runtime_dir_snippet]);
        }
    }
    build_prepare_enter_script(&PrepareEnterScriptSpec {
        environment_name: &env.name,
        auto_snapshot_snippet: &auto_snap,
        allowlist_refresh_snippet: &allow_refresh,
        desktop_refresh: DesktopRefreshMode::BridgeScript(&session),
    })
}

fn start_environment_script_for(engine: &Engine, env: &Environment) -> String {
    let auto_snap = build_auto_snapshot_if_needed(engine, env);
    let allow_refresh = build_allowlist_refresh_for_env(env);
    let session = SessionBridgePlans::for_environment(env).build_bridge_script();
    build_start_environment_script(&env.name, &auto_snap, &allow_refresh, &session)
}

fn stop_environment_script_for(
    engine: &Engine,
    env: &Environment,
    include_auto_snapshot: bool,
) -> String {
    let auto_snap = if include_auto_snapshot {
        build_auto_snapshot_if_needed(engine, env)
    } else {
        String::new()
    };
    let dbus_stop = if env.dbus_enabled && !crate::provision::is_vm_environment_type(&env.env_type)
    {
        stop_dbus_bridge_script_with(&env.name, &detect_host_dbus())
    } else {
        String::new()
    };
    build_stop_environment_script(&env.name, include_auto_snapshot, &auto_snap, &dbus_stop)
}

fn find_executable(name: &str) -> bool {
    crate::util::paths::find_executable_binary(name).is_some()
}

fn run_pre_steps_for_exec_with_plans(
    engine: &Engine,
    io: &mut dyn CliIo,
    runner: &dyn CommandRunner,
    env: &Environment,
    plans: &SessionBridgePlans,
    label: &str,
) -> i32 {
    if !engine.acquire_cli_task_lock(label, &env.name) {
        io.write_stderr(b"Error: Another AIBox background task is currently running.\n");
        return ExitCode::Busy.as_i32();
    }

    let script = prepare_environment_script_with_plans(engine, env, plans);
    let out = runner.run("/bin/bash", &["-c", &script]);
    let mut combined = String::new();
    combined.push_str(&out.std_out);
    if !out.std_err.is_empty() {
        combined.push_str(&out.std_err);
    }

    if combined.contains("Warning:") {
        let started_at = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let secret_vals = engine.secrets.all_secret_values();
        let _ = record_operation_history(&RecordOperationParams {
            state_dir: &engine.paths.state_dir,
            description: &format!("Auto-snapshot warning for '{}'", env.name),
            env_name: &env.name,
            status: "warning",
            exit_code: out.exit_code,
            started_at_iso: &started_at,
            log_bytes: combined.as_bytes(),
            secret_values: &secret_vals,
            reason: "",
            max_entries: 50,
        });
        io.write_stderr(combined.as_bytes());
    }
    engine.release_cli_task_lock();

    if out.exit_code != 0 {
        if !combined.is_empty() && !combined.contains("Warning:") {
            io.write_stderr(combined.as_bytes());
        }
        io.write_stderr(
            format!("Error: Failed to prepare environment '{}'.\n", env.name).as_bytes(),
        );
        return ExitCode::Failed.as_i32();
    }
    ExitCode::Ok.as_i32()
}

fn push_secrets_for_env(engine: &Engine, env: &Environment) -> Result<String, String> {
    let resolved =
        engine
            .secrets
            .resolve_environment_secrets(&env.name, &env.secret_names, false)?;
    let owner = env.login_user().map(|u| (u.uid, u.gid));
    // Redact every known value, not only the ones pushed: `incus` may echo a
    // secret that belongs to another environment.
    let mut known_values = engine.secrets.all_secret_values();
    let pushed =
        push_environment_secrets_to_container_redacting(&env.name, &resolved, owner, &known_values);
    for value in &mut known_values {
        zeroize_string(value);
    }
    Ok(pushed?.unwrap_or_default())
}

pub fn run_list(engine: &mut Engine, io: &mut dyn CliIo, runner: &dyn CommandRunner) -> i32 {
    if let Err(err) = engine.refresh_sync(runner) {
        io.write_stderr(format!("Error: {err}\n").as_bytes());
        return ExitCode::Failed.as_i32();
    }

    let mut rows: Vec<Value> = Vec::with_capacity(engine.environments.len());
    for (idx, env) in engine.environments.iter().enumerate() {
        let mut val = serde_json::to_value(env).unwrap_or(Value::Null);
        attach_file_access_fields(&mut val, engine.file_access.envs.get(idx));
        rows.push(val);
    }

    let json_text = to_json_qt_indented(&rows).unwrap_or_else(|_| "[\n]\n".to_string());
    io.write_stdout(json_text.as_bytes());
    ExitCode::Ok.as_i32()
}

pub fn run_enter(
    engine: &mut Engine,
    parsed: &ParsedArgs,
    io: &mut dyn CliIo,
    runner: &dyn CommandRunner,
) -> i32 {
    let env = match require_environment(engine, io, runner, &parsed.env_name, true) {
        Ok(e) => e,
        Err(rc) => return rc,
    };

    let plans = SessionBridgePlans::for_environment(&env);
    let pre_rc = run_pre_steps_for_exec_with_plans(
        engine,
        io,
        runner,
        &env,
        &plans,
        &format!("Entering '{}' (CLI)", parsed.env_name),
    );
    if pre_rc != 0 {
        return pre_rc;
    }

    let remote_env_path = match push_secrets_for_env(engine, &env) {
        Ok(p) => p,
        Err(err) => {
            io.write_stderr(format!("Error: {err}\n").as_bytes());
            return ExitCode::Failed.as_i32();
        }
    };

    let term = std::env::var("TERM").unwrap_or_default();
    let c_ws_path = container_workspace_path_for(&parsed.env_name, false);
    let session_env = plans.session_env();
    let login_user = env.login_user();
    // The plan owns DISPLAY when desktop integration is on; passing an empty
    // display keeps Off purely headless instead of falling back to `:0`.
    let exec_args = build_enter_incus_exec_args(&EnterExecSpec {
        environment_name: &parsed.env_name,
        remote_env_path: &remote_env_path,
        container_workspace_path: &c_ws_path,
        display: "",
        term: &term,
        extra_env: &session_env,
        login_user: login_user.as_ref(),
        use_legacy_display_fallback: false,
    });

    if env.record_enabled && find_executable("script") {
        if let Some((log_file, timing_file)) =
            prepare_recorded_session_paths(&engine.paths.state_dir, &parsed.env_name)
        {
            for path in [&log_file, &timing_file] {
                if OpenOptions::new()
                    .create(true)
                    .write(true)
                    .truncate(false)
                    .mode(0o600)
                    .open(path)
                    .is_ok()
                {
                    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
                }
            }
            let mut quoted_cmd = String::from("incus");
            for arg in &exec_args {
                let q = arg.replace('\'', "'\\''");
                quoted_cmd.push_str(&format!(" '{q}'"));
            }
            let script_args = vec![
                "-q".to_string(),
                "-f".to_string(),
                "--log-out".to_string(),
                log_file.clone(),
                "--log-timing".to_string(),
                timing_file,
                "-c".to_string(),
                quoted_cmd,
            ];
            let exit_code = io.run_forwarded("script", &script_args);
            redact_session_log_file(&log_file, &engine.secrets.all_secret_values());
            let _ = fs::set_permissions(&log_file, fs::Permissions::from_mode(0o600));
            prune_recorded_sessions(
                &sessions_dir_path(&engine.paths.state_dir),
                DEFAULT_PRUNE_MAX_PER_ENV,
                DEFAULT_PRUNE_MAX_TOTAL_BYTES,
            );
            return exit_code;
        }
    }

    io.exec_replace("incus", &exec_args)
}

pub fn run_exec(
    engine: &mut Engine,
    parsed: &ParsedArgs,
    io: &mut dyn CliIo,
    runner: &dyn CommandRunner,
) -> i32 {
    let env = match require_environment(engine, io, runner, &parsed.env_name, true) {
        Ok(e) => e,
        Err(rc) => return rc,
    };

    let plans = SessionBridgePlans::for_environment(&env);
    let pre_rc = run_pre_steps_for_exec_with_plans(
        engine,
        io,
        runner,
        &env,
        &plans,
        &format!("Executing command in '{}' (CLI)", parsed.env_name),
    );
    if pre_rc != 0 {
        return pre_rc;
    }

    let remote_env_path = match push_secrets_for_env(engine, &env) {
        Ok(p) => p,
        Err(err) => {
            io.write_stderr(format!("Error: {err}\n").as_bytes());
            return ExitCode::Failed.as_i32();
        }
    };

    let c_ws_path = container_workspace_path_for(&parsed.env_name, false);
    let session_env = plans.session_env();
    let login_user = env.login_user();
    let args = build_exec_incus_command_args(&ExecCommandSpec {
        environment_name: &parsed.env_name,
        command: &parsed.exec_command,
        remote_env_path: &remote_env_path,
        container_workspace_path: &c_ws_path,
        extra_env: &session_env,
        login_user: login_user.as_ref(),
    });
    let before_state = if parsed.summary {
        let probe = capture_system_state_script(&parsed.env_name);
        let out = runner.run("/bin/bash", &["-c", &probe]);
        if out.exit_code == 0 {
            Some(parse_system_state(&out.std_out))
        } else {
            io.write_stderr(
                b"Warning: Could not capture pre-execution system state for --summary.\n",
            );
            None
        }
    } else {
        None
    };

    let rc = if let Some(secs) = parsed.timeout_secs {
        let mut timeout_args = vec![
            "--signal=TERM".to_string(),
            "--kill-after=10s".to_string(),
            format!("{secs}s"),
            "incus".to_string(),
        ];
        timeout_args.extend(args);
        let rc = io.run_forwarded("timeout", &timeout_args);
        if rc == 124 || rc == 137 {
            io.write_stderr(format!("Warning: Command timed out after {secs}s.\n").as_bytes());
        }
        rc
    } else {
        io.run_forwarded("incus", &args)
    };

    if let Some(before) = before_state {
        let probe = capture_system_state_script(&parsed.env_name);
        let out = runner.run("/bin/bash", &["-c", &probe]);
        if out.exit_code != 0 {
            io.write_stderr(
                b"Warning: Could not capture post-execution system state for --summary.\n",
            );
        } else {
            let after = parse_system_state(&out.std_out);
            let _ = engine.refresh_sync(runner);
            let latest_snapshots = engine
                .environments
                .iter()
                .find(|e| e.name == parsed.env_name)
                .map(|e| &e.snapshots)
                .unwrap_or(&env.snapshots);
            let rollback_snap = latest_snapshots
                .iter()
                .rev()
                .find(|s| s.starts_with("auto-"))
                .or_else(|| latest_snapshots.last())
                .map(String::as_str)
                .unwrap_or("");
            let summary = diff_system_state(&before, &after, rollback_snap);
            let text = format_system_change_summary(&parsed.env_name, &summary);
            io.write_stderr(text.as_bytes());
        }
    }
    rc
}

/// Screenshots a GUI app on a display created inside the container, so the image
/// never depends on the host session and never captures other windows.
pub fn run_capture(
    engine: &mut Engine,
    parsed: &ParsedArgs,
    io: &mut dyn CliIo,
    runner: &dyn CommandRunner,
) -> i32 {
    let env = match require_environment(engine, io, runner, &parsed.env_name, true) {
        Ok(e) => e,
        Err(rc) => return rc,
    };
    if is_vm_environment_type(&env.env_type) {
        io.write_stderr(
            b"Error: 'capture' needs a container; GUI apps are not bridged into VMs.\n",
        );
        return ExitCode::Failed.as_i32();
    }

    let plans = SessionBridgePlans::for_environment(&env);
    let pre_rc = run_pre_steps_for_exec_with_plans(
        engine,
        io,
        runner,
        &env,
        &plans,
        &format!("Capturing screen in '{}' (CLI)", parsed.env_name),
    );
    if pre_rc != 0 {
        return pre_rc;
    }

    let c_ws_path = container_workspace_path_for(&parsed.env_name, false);
    if parsed.capture_install {
        let args = vec![
            "exec".to_string(),
            parsed.env_name.clone(),
            "--".to_string(),
            "sh".to_string(),
            "-c".to_string(),
            build_capture_install_script(&c_ws_path),
        ];
        let rc = io.run_forwarded("incus", &args);
        if rc != 0 || parsed.exec_command.is_empty() {
            return rc;
        }
    }

    let default_out = default_capture_path(&c_ws_path);
    let out_path = if parsed.capture_out_path.is_empty() {
        default_out.as_str()
    } else {
        parsed.capture_out_path.as_str()
    };
    let helper_argv = build_capture_argv(&CaptureCommandSpec {
        out_path,
        capture_window: parsed.capture_window,
        wayland: parsed.capture_wayland,
        wait_secs: parsed
            .capture_wait_secs
            .unwrap_or(DEFAULT_CAPTURE_WAIT_SECS),
        app_command: &parsed.exec_command,
    });

    let c_ws_path = container_workspace_path_for(&parsed.env_name, false);
    let session_env = plans.session_env();
    let args = build_exec_incus_command_args(&ExecCommandSpec {
        environment_name: &parsed.env_name,
        command: &helper_argv,
        remote_env_path: "",
        container_workspace_path: &c_ws_path,
        extra_env: &session_env,
        // Capture is tooling: run as root so the private display never depends
        // on a login user's runtime directory.
        login_user: None,
    });
    let rc = io.run_forwarded("incus", &args);
    if rc == 0 {
        if let Some(host_path) = map_capture_path_to_host(&env.workspace_path, &c_ws_path, out_path)
        {
            io.write_stdout(format!("Saved: {host_path}\n").as_bytes());
        }
        return ExitCode::Ok.as_i32();
    }
    // The helper uses 2/3/4 for usage, missing tool, and blank frame. Collapse
    // them into 1 so they cannot be mistaken for AIBox's own exit codes.
    io.write_stderr(
        match rc {
            3 => "Error: Capture tooling is missing; run 'aibox capture --install <env>'.\n",
            4 => "Error: The captured frame was blank; the app never rendered.\n",
            _ => "Error: Screenshot capture failed.\n",
        }
        .as_bytes(),
    );
    ExitCode::Failed.as_i32()
}

pub fn run_start(
    engine: &mut Engine,
    parsed: &ParsedArgs,
    io: &mut dyn CliIo,
    runner: &dyn CommandRunner,
) -> i32 {
    let env = match require_environment(engine, io, runner, &parsed.env_name, true) {
        Ok(e) => e,
        Err(rc) => return rc,
    };
    if engine.is_task_lock_active().0 {
        io.write_stderr(b"Error: Another AIBox background task is currently running.\n");
        return ExitCode::Busy.as_i32();
    }
    if env.running {
        io.write_stdout(
            format!("Environment '{}' is already running.\n", parsed.env_name).as_bytes(),
        );
        return ExitCode::Ok.as_i32();
    }
    let script = start_environment_script_for(engine, &env);
    run_script_with_task_lock(
        engine,
        io,
        runner,
        &format!("Starting '{}'", parsed.env_name),
        &parsed.env_name,
        &script,
        true,
    )
}

pub fn run_stop(
    engine: &mut Engine,
    parsed: &ParsedArgs,
    io: &mut dyn CliIo,
    runner: &dyn CommandRunner,
) -> i32 {
    let env = match require_environment(engine, io, runner, &parsed.env_name, true) {
        Ok(e) => e,
        Err(rc) => return rc,
    };
    if engine.is_task_lock_active().0 {
        io.write_stderr(b"Error: Another AIBox background task is currently running.\n");
        return ExitCode::Busy.as_i32();
    }
    if !env.running {
        io.write_stdout(
            format!("Environment '{}' is already stopped.\n", parsed.env_name).as_bytes(),
        );
        return ExitCode::Ok.as_i32();
    }
    let script = stop_environment_script_for(engine, &env, false);
    run_script_with_task_lock(
        engine,
        io,
        runner,
        &format!("Stopping '{}'", parsed.env_name),
        &parsed.env_name,
        &script,
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display::{
        build_dbus_plan, build_extra_devices_plan, session_bridge_script, AppearancePlan,
        AudioMode, AudioPlan, DbusMode, DbusPlan, DesktopMode, DeviceSpec, DisplayPlan,
        ExtraDeviceToggles, ExtraDevicesPlan, SessionBridgeSpec,
    };
    use crate::provision::lifecycle::{
        build_enter_incus_exec_args, build_exec_incus_command_args, EnterExecSpec, ExecCommandSpec,
    };

    fn appearance_plan() -> AppearancePlan {
        AppearancePlan {
            devices: vec![DeviceSpec {
                name: "fonts-system".to_string(),
                kind: "disk".to_string(),
                options: vec![
                    ("source".to_string(), "/usr/share/fonts".to_string()),
                    ("path".to_string(), "/usr/share/fonts".to_string()),
                    ("readonly".to_string(), "true".to_string()),
                ],
            }],
            env: vec![
                ("XCURSOR_THEME".to_string(), "Bibata".to_string()),
                ("XCURSOR_SIZE".to_string(), "32".to_string()),
                ("GTK_THEME".to_string(), "Adwaita:dark".to_string()),
            ],
            warnings: Vec::new(),
        }
    }

    fn desktop_plan() -> DisplayPlan {
        DisplayPlan {
            mode: DesktopMode::On,
            devices: Vec::new(),
            env: vec![
                ("DISPLAY".to_string(), ":0".to_string()),
                ("WAYLAND_DISPLAY".to_string(), "wayland-0".to_string()),
            ],
            warnings: Vec::new(),
        }
    }

    fn empty_audio_plan() -> AudioPlan {
        AudioPlan {
            mode: AudioMode::Off,
            devices: Vec::new(),
            env: Vec::new(),
            warnings: Vec::new(),
        }
    }

    fn empty_dbus_plan() -> DbusPlan {
        let host = crate::display::HostDbus {
            uid: 1000,
            gid: 1000,
            runtime_dir: "/run/user/1000".to_string(),
            bus_address: "unix:path=/run/user/1000/bus".to_string(),
            aibox_bin: "aibox".to_string(),
            xdg_dbus_proxy_bin: "/usr/bin/xdg-dbus-proxy".to_string(),
        };
        build_dbus_plan(DbusMode::Off, &host, "box")
    }

    fn empty_extra_plan() -> ExtraDevicesPlan {
        build_extra_devices_plan(
            ExtraDeviceToggles::from_envs(false, false, false),
            &crate::display::HostDevices::default(),
        )
    }

    #[test]
    fn session_environment_adds_appearance_env_after_the_other_bridges() {
        let plans = SessionBridgePlans {
            environment_name: "box".to_string(),
            container_workspace_path: "/home/workspace".to_string(),
            desktop: desktop_plan(),
            audio: AudioPlan {
                mode: AudioMode::Off,
                devices: Vec::new(),
                env: vec![("DISPLAY".to_string(), ":99".to_string())],
                warnings: Vec::new(),
            },
            appearance: appearance_plan(),
            dbus: empty_dbus_plan(),
            extra_devices: empty_extra_plan(),
        };
        let env = plans.session_env();

        assert_eq!(
            env.iter()
                .find(|(key, _)| key == "DISPLAY")
                .map(|(_, value)| value.as_str()),
            Some(":0"),
            "display still wins over a later duplicate"
        );
        for (key, value) in [
            ("XCURSOR_THEME", "Bibata"),
            ("XCURSOR_SIZE", "32"),
            ("GTK_THEME", "Adwaita:dark"),
        ] {
            assert_eq!(
                env.iter()
                    .find(|(name, _)| name == key)
                    .map(|(_, value)| value.as_str()),
                Some(value),
                "env {key}"
            );
        }
    }

    #[test]
    fn enter_and_exec_args_carry_appearance_environment_when_desktop_is_on() {
        let env = SessionBridgePlans {
            environment_name: "box".to_string(),
            container_workspace_path: "/home/workspace".to_string(),
            desktop: desktop_plan(),
            audio: empty_audio_plan(),
            appearance: appearance_plan(),
            dbus: empty_dbus_plan(),
            extra_devices: empty_extra_plan(),
        }
        .session_env();
        for args in [
            build_enter_incus_exec_args(&EnterExecSpec {
                environment_name: "box",
                remote_env_path: "",
                container_workspace_path: "/home/workspace",
                display: "",
                term: "",
                extra_env: &env,
                login_user: None,
                use_legacy_display_fallback: false,
            }),
            build_exec_incus_command_args(&ExecCommandSpec {
                environment_name: "box",
                command: &["firefox".to_string()],
                remote_env_path: "",
                container_workspace_path: "/home/workspace",
                extra_env: &env,
                login_user: None,
            }),
        ] {
            for pair in [
                "XCURSOR_THEME=Bibata",
                "XCURSOR_SIZE=32",
                "GTK_THEME=Adwaita:dark",
            ] {
                assert!(
                    args.iter().any(|arg| arg == pair),
                    "missing {pair} in {args:?}"
                );
            }
        }
    }

    #[test]
    fn session_bridge_script_includes_appearance_devices() {
        let script = session_bridge_script(
            "box",
            &desktop_plan(),
            &empty_audio_plan(),
            &appearance_plan(),
            &empty_dbus_plan(),
            &empty_extra_plan(),
            "/home/workspace",
        );
        assert!(script.contains("incus config device add 'box' 'fonts-system' 'disk'"));
        assert!(script.contains("readonly='true'"));
        assert!(script.contains("incus config device show 'box'"));
        assert!(script.contains("fonts-system"));
    }

    #[test]
    fn session_bridge_script_and_env_carry_extra_devices() {
        let extra = build_extra_devices_plan(
            ExtraDeviceToggles::from_envs(true, false, true),
            &crate::display::HostDevices {
                video_nodes: vec!["/dev/video0".to_string()],
                input_nodes: Vec::new(),
                cups_socket: "/run/cups/cups.sock".to_string(),
            },
        );
        let script = session_bridge_script(
            "box",
            &desktop_plan(),
            &empty_audio_plan(),
            &appearance_plan(),
            &empty_dbus_plan(),
            &extra,
            "/home/workspace",
        );
        assert!(script.contains("incus config device add 'box' 'camera-video0' 'unix-char'"));
        assert!(script.contains("incus config device add 'box' 'printer' 'proxy'"));
        assert!(script.contains("required='false'"));

        let env = SessionBridgePlans {
            environment_name: "box".to_string(),
            container_workspace_path: "/home/workspace".to_string(),
            desktop: desktop_plan(),
            audio: empty_audio_plan(),
            appearance: appearance_plan(),
            dbus: empty_dbus_plan(),
            extra_devices: extra,
        }
        .session_env();
        assert!(env
            .iter()
            .any(|(key, value)| { key == "CUPS_SERVER" && value == "/run/cups/cups.sock" }));
    }

    #[test]
    fn appearance_plan_is_empty_when_desktop_is_off() {
        let off = SessionBridgePlans::for_spec(&SessionBridgeSpec {
            environment_name: "vm".to_string(),
            is_vm: true,
            is_desktop_enabled: true,
            ..SessionBridgeSpec::default()
        });
        assert_eq!(off.appearance, AppearancePlan::default());
        let on = SessionBridgePlans::for_spec(&SessionBridgeSpec {
            environment_name: "box".to_string(),
            is_vm: false,
            is_desktop_enabled: true,
            ..SessionBridgeSpec::default()
        });
        assert!(
            !on.appearance.env.is_empty(),
            "an on plan always carries cursor defaults"
        );
    }
}
