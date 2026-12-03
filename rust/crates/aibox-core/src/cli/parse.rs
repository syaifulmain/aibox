use crate::cli::commands::completions::ShellKind;
use crate::cli::{Command, ExitCode, ParsedArgs};
use crate::provision::capture::{validate_capture_out_path, validate_capture_wait_secs};
use crate::util::names::sanitize_name;

pub fn parse_command_name(token: &str) -> Command {
    match token {
        "help" => Command::Help,
        "backup-schedule" => Command::BackupSchedule,
        "list" => Command::List,
        "check" => Command::Check,
        "enter" => Command::Enter,
        "exec" => Command::Exec,
        "capture" => Command::Capture,
        "start" => Command::Start,
        "stop" => Command::Stop,
        "snapshot" => Command::Snapshot,
        "snapshots" => Command::Snapshots,
        "restore" => Command::Restore,
        "diff" => Command::Diff,
        "export-config" => Command::ExportConfig,
        "healthcheck" => Command::Healthcheck,
        "run" => Command::Run,
        "ssh-config" => Command::SshConfig,
        "svc" => Command::Svc,
        "theme" => Command::Theme,
        "up" => Command::Up,
        "completions" => Command::Completions,
        _ => Command::None,
    }
}

pub fn make_usage_error(message: impl Into<String>, target: Command) -> ParsedArgs {
    ParsedArgs {
        valid: false,
        exit_code: ExitCode::Usage.as_i32(),
        error_message: message.into(),
        command: target,
        ..ParsedArgs::default()
    }
}

const MAX_EXEC_TIMEOUT_SECS: u64 = 86_400;

/// Parses a duration such as `90`, `30s`, `5m`, `2h`, or `1h30m` into seconds (`1..=86400`).
pub fn parse_duration_secs(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return Err("Timeout duration cannot be empty.".to_string());
    }
    if let Ok(plain_secs) = trimmed.parse::<u64>() {
        if plain_secs == 0 || plain_secs > MAX_EXEC_TIMEOUT_SECS {
            return Err(format!(
                "Timeout must be between 1s and {MAX_EXEC_TIMEOUT_SECS}s."
            ));
        }
        return Ok(plain_secs);
    }

    let mut total: u64 = 0;
    let mut num_buf = String::new();
    for ch in trimmed.chars() {
        if ch.is_ascii_digit() {
            num_buf.push(ch);
            continue;
        }
        if num_buf.is_empty() {
            return Err(format!("Invalid timeout duration: '{raw}'."));
        }
        let val = num_buf
            .parse::<u64>()
            .map_err(|_| format!("Invalid timeout duration: '{raw}'."))?;
        num_buf.clear();
        let mult = match ch {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            _ => return Err(format!("Invalid timeout unit '{ch}' in '{raw}'.")),
        };
        total = total.saturating_add(val.saturating_mul(mult));
    }
    if !num_buf.is_empty() || total == 0 || total > MAX_EXEC_TIMEOUT_SECS {
        return Err(format!(
            "Timeout must be between 1s and {MAX_EXEC_TIMEOUT_SECS}s (e.g. 30s, 15m, 1h30m)."
        ));
    }
    Ok(total)
}

pub fn argv_without_program(argv: &[String]) -> Vec<String> {
    if argv.len() <= 1 {
        Vec::new()
    } else {
        argv[1..].to_vec()
    }
}

pub fn parse_args(args: &[String]) -> ParsedArgs {
    let mut parsed = ParsedArgs::default();
    let mut positionals: Vec<String> = Vec::new();
    let mut parsing_exec_tail = false;
    let mut after_double_dash = false;
    let mut saw_double_dash = false;
    let mut saw_help = false;
    let mut saw_json = false;
    let mut saw_fix = false;
    let mut saw_system_only = false;
    let mut saw_workspace_only = false;
    let mut saw_yes = false;
    let mut saw_keep = false;
    let mut saw_lines = false;
    let mut saw_dry_run = false;

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];

        if parsing_exec_tail {
            parsed.exec_command.push(arg.clone());
            i += 1;
            continue;
        }

        if arg == "--" && !after_double_dash {
            saw_double_dash = true;
            if parsed.command == Command::Exec
                || parsed.command == Command::Run
                || parsed.command == Command::Capture
            {
                parsing_exec_tail = true;
            } else {
                after_double_dash = true;
            }
            i += 1;
            continue;
        }

        if !after_double_dash {
            if arg == "--project" {
                if i + 1 >= args.len() || args[i + 1].trim().is_empty() {
                    return make_usage_error("--project requires a directory path.", Command::None);
                }
                i += 1;
                parsed.project_dir = args[i].clone();
                i += 1;
                continue;
            }
            if let Some(val) = arg.strip_prefix("--project=") {
                if val.trim().is_empty() {
                    return make_usage_error("--project requires a directory path.", Command::None);
                }
                parsed.project_dir = val.to_string();
                i += 1;
                continue;
            }
            if arg == "--output" {
                if i + 1 >= args.len() || args[i + 1].trim().is_empty() {
                    return make_usage_error("--output requires a file path.", Command::Theme);
                }
                i += 1;
                parsed.output_path = args[i].clone();
                i += 1;
                continue;
            }
            if let Some(val) = arg.strip_prefix("--output=") {
                if val.trim().is_empty() {
                    return make_usage_error("--output requires a file path.", Command::Theme);
                }
                parsed.output_path = val.to_string();
                i += 1;
                continue;
            }
            if arg == "--theme-dir" {
                if i + 1 >= args.len() || args[i + 1].trim().is_empty() {
                    return make_usage_error(
                        "--theme-dir requires a directory path.",
                        Command::Theme,
                    );
                }
                i += 1;
                parsed.theme_path = args[i].clone();
                i += 1;
                continue;
            }
            if let Some(val) = arg.strip_prefix("--theme-dir=") {
                if val.trim().is_empty() {
                    return make_usage_error(
                        "--theme-dir requires a directory path.",
                        Command::Theme,
                    );
                }
                parsed.theme_path = val.to_string();
                i += 1;
                continue;
            }
            if arg == "--out" {
                if i + 1 >= args.len() || args[i + 1].trim().is_empty() {
                    return make_usage_error("--out requires a file path.", Command::Capture);
                }
                i += 1;
                match validate_capture_out_path(&args[i]) {
                    Ok(path) => parsed.capture_out_path = path,
                    Err(msg) => return make_usage_error(msg, Command::Capture),
                }
                i += 1;
                continue;
            }
            if let Some(val) = arg.strip_prefix("--out=") {
                match validate_capture_out_path(val) {
                    Ok(path) => parsed.capture_out_path = path,
                    Err(msg) => return make_usage_error(msg, Command::Capture),
                }
                i += 1;
                continue;
            }
            if arg == "--wait" {
                if i + 1 >= args.len() || args[i + 1].trim().is_empty() {
                    return make_usage_error(
                        "--wait requires a number of seconds.",
                        Command::Capture,
                    );
                }
                i += 1;
                match validate_capture_wait_secs(&args[i]) {
                    Ok(secs) => parsed.capture_wait_secs = Some(secs),
                    Err(msg) => return make_usage_error(msg, Command::Capture),
                }
                i += 1;
                continue;
            }
            if let Some(val) = arg.strip_prefix("--wait=") {
                match validate_capture_wait_secs(val) {
                    Ok(secs) => parsed.capture_wait_secs = Some(secs),
                    Err(msg) => return make_usage_error(msg, Command::Capture),
                }
                i += 1;
                continue;
            }
            if arg == "--window" {
                parsed.capture_window = true;
                i += 1;
                continue;
            }
            if arg == "--wayland" {
                parsed.capture_wayland = true;
                i += 1;
                continue;
            }
            if arg == "--install" {
                parsed.capture_install = true;
                i += 1;
                continue;
            }
            if arg == "--timeout" {
                if i + 1 >= args.len() || args[i + 1].trim().is_empty() {
                    return make_usage_error(
                        "--timeout requires a duration (e.g. 30m).",
                        Command::Exec,
                    );
                }
                i += 1;
                match parse_duration_secs(&args[i]) {
                    Ok(secs) => parsed.timeout_secs = Some(secs),
                    Err(msg) => return make_usage_error(msg, Command::Exec),
                }
                i += 1;
                continue;
            }
            if let Some(val) = arg.strip_prefix("--timeout=") {
                match parse_duration_secs(val) {
                    Ok(secs) => parsed.timeout_secs = Some(secs),
                    Err(msg) => return make_usage_error(msg, Command::Exec),
                }
                i += 1;
                continue;
            }
            if arg == "--summary" {
                parsed.summary = true;
                i += 1;
                continue;
            }
            if arg == "--url" {
                if i + 1 >= args.len() || args[i + 1].trim().is_empty() {
                    return make_usage_error("--url requires a URL or port.", Command::Healthcheck);
                }
                i += 1;
                parsed.health_url = args[i].clone();
                i += 1;
                continue;
            }
            if let Some(val) = arg.strip_prefix("--url=") {
                if val.trim().is_empty() {
                    return make_usage_error("--url requires a URL or port.", Command::Healthcheck);
                }
                parsed.health_url = val.to_string();
                i += 1;
                continue;
            }
            if arg == "--set" {
                if i + 1 >= args.len() || args[i + 1].trim().is_empty() {
                    return make_usage_error("--set requires a URL or port.", Command::Healthcheck);
                }
                i += 1;
                parsed.health_url = args[i].clone();
                parsed.health_set = true;
                i += 1;
                continue;
            }
            if let Some(val) = arg.strip_prefix("--set=") {
                if val.trim().is_empty() {
                    return make_usage_error("--set requires a URL or port.", Command::Healthcheck);
                }
                parsed.health_url = val.to_string();
                parsed.health_set = true;
                i += 1;
                continue;
            }
            if arg == "--off" {
                parsed.health_off = true;
                i += 1;
                continue;
            }
            if arg == "--auto-restart" {
                parsed.auto_restart = true;
                i += 1;
                continue;
            }
            if arg == "--dry-run" {
                saw_dry_run = true;
                i += 1;
                continue;
            }
            if arg == "--keep" {
                saw_keep = true;
                if i + 1 >= args.len() {
                    return make_usage_error(
                        "--keep requires an integer between 1 and 365.",
                        Command::BackupSchedule,
                    );
                }
                i += 1;
                match args[i].trim().parse::<usize>() {
                    Ok(n) if (1..=365).contains(&n) => parsed.backup_keep = n,
                    _ => {
                        return make_usage_error(
                            "--keep requires an integer between 1 and 365.",
                            Command::BackupSchedule,
                        );
                    }
                }
                i += 1;
                continue;
            }
            if let Some(val) = arg.strip_prefix("--keep=") {
                saw_keep = true;
                match val.trim().parse::<usize>() {
                    Ok(n) if (1..=365).contains(&n) => parsed.backup_keep = n,
                    _ => {
                        return make_usage_error(
                            "--keep requires an integer between 1 and 365.",
                            Command::BackupSchedule,
                        );
                    }
                }
                i += 1;
                continue;
            }
            if arg == "--lines" {
                saw_lines = true;
                if i + 1 >= args.len() {
                    return make_usage_error("--lines requires a positive integer.", Command::Svc);
                }
                i += 1;
                match args[i].trim().parse::<usize>() {
                    Ok(n) if n > 0 => parsed.log_lines = n,
                    _ => {
                        return make_usage_error(
                            "--lines requires a positive integer.",
                            Command::Svc,
                        );
                    }
                }
                i += 1;
                continue;
            }
            if let Some(val) = arg.strip_prefix("--lines=") {
                saw_lines = true;
                match val.trim().parse::<usize>() {
                    Ok(n) if n > 0 => parsed.log_lines = n,
                    _ => {
                        return make_usage_error(
                            "--lines requires a positive integer.",
                            Command::Svc,
                        );
                    }
                }
                i += 1;
                continue;
            }
            if arg == "--ephemeral" {
                parsed.ephemeral = true;
                i += 1;
                continue;
            }
            if arg == "--keep-on-fail" {
                parsed.keep_on_fail = true;
                i += 1;
                continue;
            }
            if arg == "--from" {
                if i + 1 >= args.len() || args[i + 1].trim().is_empty() {
                    return make_usage_error(
                        "--from requires a template or environment name.",
                        Command::Run,
                    );
                }
                i += 1;
                parsed.from_template = args[i].clone();
                i += 1;
                continue;
            }
            if let Some(val) = arg.strip_prefix("--from=") {
                if val.trim().is_empty() {
                    return make_usage_error(
                        "--from requires a template or environment name.",
                        Command::Run,
                    );
                }
                parsed.from_template = val.to_string();
                i += 1;
                continue;
            }
            if arg == "-h" || arg == "--help" {
                saw_help = true;
                i += 1;
                continue;
            }
            if arg == "--json" {
                saw_json = true;
                i += 1;
                continue;
            }
            if arg == "--fix" {
                saw_fix = true;
                i += 1;
                continue;
            }
            if arg == "--system-only" {
                saw_system_only = true;
                i += 1;
                continue;
            }
            if arg == "--workspace-only" {
                saw_workspace_only = true;
                i += 1;
                continue;
            }
            if arg == "--yes" || arg == "-y" {
                saw_yes = true;
                i += 1;
                continue;
            }
            if arg.starts_with('-') {
                return make_usage_error(format!("Unknown option: {arg}"), parsed.command);
            }
        }

        if parsed.command == Command::None {
            let cmd = parse_command_name(arg);
            if cmd == Command::None {
                return make_usage_error(format!("Unknown command: {arg}"), Command::None);
            }
            parsed.command = cmd;
        } else if parsed.command == Command::Help {
            if parsed.help_target != Command::None {
                return make_usage_error(format!("Unexpected argument: {arg}"), Command::Help);
            }
            let target = parse_command_name(arg);
            if target == Command::None {
                return make_usage_error(format!("Unknown help topic: {arg}"), Command::Help);
            }
            parsed.help_target = target;
        } else {
            positionals.push(arg.clone());
        }

        i += 1;
    }

    if saw_help {
        parsed.help_target = if parsed.command == Command::Help {
            parsed.help_target
        } else {
            parsed.command
        };
        parsed.command = Command::Help;
        return parsed;
    }

    let has_subcommand_flags = saw_json
        || saw_fix
        || saw_system_only
        || saw_workspace_only
        || saw_yes
        || saw_keep
        || saw_lines
        || parsed.timeout_secs.is_some()
        || parsed.summary
        || !parsed.health_url.is_empty()
        || parsed.health_set
        || parsed.health_off
        || parsed.auto_restart
        || parsed.ephemeral
        || saw_dry_run
        || !parsed.from_template.is_empty()
        || parsed.keep_on_fail
        || !parsed.output_path.is_empty()
        || !parsed.capture_out_path.is_empty()
        || parsed.capture_window
        || parsed.capture_wayland
        || parsed.capture_install
        || parsed.capture_wait_secs.is_some()
        || !parsed.theme_path.is_empty();

    if parsed.command == Command::Help {
        if has_subcommand_flags {
            return make_usage_error("Invalid option for help.", Command::Help);
        }
        return parsed;
    }

    if parsed.command == Command::None {
        if has_subcommand_flags || saw_double_dash {
            return make_usage_error("Missing subcommand.", Command::None);
        }
        return parsed;
    }

    if saw_json
        && !matches!(
            parsed.command,
            Command::List
                | Command::Check
                | Command::Snapshots
                | Command::Diff
                | Command::Healthcheck
                | Command::Svc
                | Command::Theme
        )
    {
        return make_usage_error("--json is not supported for this command.", parsed.command);
    }
    if saw_fix && parsed.command != Command::Check {
        return make_usage_error("--fix is only supported for 'check'.", parsed.command);
    }
    if (saw_system_only || saw_workspace_only || saw_yes) && parsed.command != Command::Restore {
        return make_usage_error(
            "Restore flags require the 'restore' command.",
            parsed.command,
        );
    }
    if saw_system_only && saw_workspace_only {
        return make_usage_error(
            "Cannot combine --system-only and --workspace-only.",
            Command::Restore,
        );
    }

    if !parsed.output_path.is_empty()
        && !matches!(parsed.command, Command::Theme | Command::ExportConfig)
    {
        return make_usage_error(
            "--output is only supported for 'theme' and 'export-config'.",
            parsed.command,
        );
    }
    if !parsed.theme_path.is_empty() && parsed.command != Command::Theme {
        return make_usage_error("--theme-dir is only supported for 'theme'.", parsed.command);
    }
    if (!parsed.capture_out_path.is_empty()
        || parsed.capture_window
        || parsed.capture_wayland
        || parsed.capture_install
        || parsed.capture_wait_secs.is_some())
        && parsed.command != Command::Capture
    {
        return make_usage_error(
            "--out, --window, --wayland, --wait, and --install are only supported for 'capture'.",
            parsed.command,
        );
    }
    if parsed.timeout_secs.is_some() && parsed.command != Command::Exec {
        return make_usage_error("--timeout is only supported for 'exec'.", parsed.command);
    }
    if parsed.summary && parsed.command != Command::Exec {
        return make_usage_error("--summary is only supported for 'exec'.", parsed.command);
    }
    if (!parsed.health_url.is_empty()
        || parsed.health_set
        || parsed.health_off
        || parsed.auto_restart)
        && parsed.command != Command::Healthcheck
    {
        return make_usage_error(
            "--url, --set, --off, and --auto-restart are only supported for 'healthcheck'.",
            parsed.command,
        );
    }
    if parsed.health_set && parsed.health_off {
        return make_usage_error("Cannot combine --set and --off.", Command::Healthcheck);
    }
    if saw_keep && parsed.command != Command::BackupSchedule {
        return make_usage_error(
            "--keep is only supported for 'backup-schedule'.",
            parsed.command,
        );
    }
    if saw_lines && parsed.command != Command::Svc {
        return make_usage_error("--lines is only supported for 'svc'.", parsed.command);
    }
    if (parsed.ephemeral || !parsed.from_template.is_empty() || parsed.keep_on_fail)
        && parsed.command != Command::Run
    {
        return make_usage_error(
            "--ephemeral, --from, and --keep-on-fail are only supported for 'run'.",
            parsed.command,
        );
    }
    if saw_dry_run && parsed.command != Command::Up {
        return make_usage_error("--dry-run is only supported for 'up'.", parsed.command);
    }

    parsed.json_output = saw_json;
    parsed.fix = saw_fix;
    parsed.system_only = saw_system_only;
    parsed.workspace_only = saw_workspace_only;
    parsed.yes = saw_yes;
    parsed.dry_run = saw_dry_run;

    match parsed.command {
        Command::List | Command::Check => {
            if let Some(first) = positionals.first() {
                return make_usage_error(format!("Unexpected argument: {first}"), parsed.command);
            }
        }
        Command::Enter | Command::Start | Command::Stop | Command::Snapshots => {
            if positionals.len() != 1 {
                return make_usage_error("Expected exactly <env>.", parsed.command);
            }
            parsed.env_name = positionals[0].clone();
        }
        Command::Exec => {
            if positionals.is_empty() {
                return make_usage_error("exec requires <env> and '-- <cmd...>'.", Command::Exec);
            }
            if positionals.len() > 1 || !saw_double_dash {
                return make_usage_error(
                    "exec requires '--' before the command: aibox exec <env> -- <cmd...>",
                    Command::Exec,
                );
            }
            if parsed.exec_command.is_empty() {
                return make_usage_error("Missing command after '--'.", Command::Exec);
            }
            parsed.env_name = positionals[0].clone();
        }
        Command::Capture => {
            if positionals.is_empty() || positionals.len() > 1 {
                return make_usage_error(
                    "capture requires <env> and '-- <app...>' (or --install alone).",
                    Command::Capture,
                );
            }
            parsed.env_name = positionals[0].clone();
            if saw_double_dash {
                if parsed.exec_command.is_empty() {
                    return make_usage_error("Missing command after '--'.", Command::Capture);
                }
            } else if !parsed.capture_install {
                return make_usage_error(
                    "capture requires '--' before the app command: aibox capture <env> -- <app...>",
                    Command::Capture,
                );
            }
        }
        Command::Run => {
            if !parsed.ephemeral || parsed.from_template.is_empty() {
                return make_usage_error(
                    "run requires '--ephemeral --from <template> -- <cmd...>'.",
                    Command::Run,
                );
            }
            if !positionals.is_empty() || !saw_double_dash || parsed.exec_command.is_empty() {
                return make_usage_error(
                    "run requires '-- <cmd...>' with a command to execute.",
                    Command::Run,
                );
            }
        }
        Command::Snapshot => {
            if positionals.is_empty() || positionals.len() > 2 {
                return make_usage_error("Expected <env> [name].", Command::Snapshot);
            }
            parsed.env_name = positionals[0].clone();
            if positionals.len() == 2 {
                parsed.snapshot_name = sanitize_name(&positionals[1]);
                if parsed.snapshot_name.is_empty() {
                    return make_usage_error(
                        format!("Invalid snapshot name: {}", positionals[1]),
                        Command::Snapshot,
                    );
                }
            }
        }
        Command::Restore => {
            if positionals.len() != 2 {
                return make_usage_error("Expected <env> <snap>.", Command::Restore);
            }
            parsed.env_name = positionals[0].clone();
            parsed.snapshot_name = positionals[1].clone();
        }
        Command::Diff => {
            if positionals.is_empty() || positionals.len() > 2 {
                return make_usage_error("Expected <env> [snap].", Command::Diff);
            }
            parsed.env_name = positionals[0].clone();
            if positionals.len() == 2 {
                parsed.snapshot_name = positionals[1].clone();
            }
        }
        Command::ExportConfig => {
            if positionals.len() != 1 {
                return make_usage_error("Expected <env>.", Command::ExportConfig);
            }
            parsed.env_name = positionals[0].clone();
        }
        Command::Up => {
            if positionals.len() > 1 {
                return make_usage_error("Expected [aibox.toml].", Command::Up);
            }
            if let Some(path) = positionals.first() {
                parsed.manifest_path = path.clone();
            }
        }
        Command::Healthcheck => {
            if positionals.len() != 1 {
                return make_usage_error("Expected <env>.", Command::Healthcheck);
            }
            parsed.env_name = positionals[0].clone();
        }
        Command::BackupSchedule => {
            if positionals.len() != 2 {
                return make_usage_error(
                    "Expected <env> <daily|weekly|off>.",
                    Command::BackupSchedule,
                );
            }
            let cadence = positionals[1].trim().to_ascii_lowercase();
            if !matches!(cadence.as_str(), "daily" | "weekly" | "off") {
                return make_usage_error(
                    "Cadence must be 'daily', 'weekly', or 'off'.",
                    Command::BackupSchedule,
                );
            }
            parsed.env_name = positionals[0].clone();
            parsed.schedule_cadence = cadence;
        }
        Command::SshConfig => {
            if positionals.len() > 1 {
                return make_usage_error("Expected [env].", Command::SshConfig);
            }
            if let Some(env) = positionals.first() {
                parsed.env_name = env.clone();
            }
        }
        Command::Svc => {
            if positionals.len() < 2 || positionals.len() > 3 {
                return make_usage_error(
                    "Expected <env> <list|logs|start|stop|restart|enable|disable> [unit].",
                    Command::Svc,
                );
            }
            parsed.env_name = positionals[0].clone();
            let action = positionals[1].trim().to_ascii_lowercase();
            if !matches!(
                action.as_str(),
                "list" | "logs" | "start" | "stop" | "restart" | "enable" | "disable"
            ) {
                return make_usage_error(
                    format!("Unknown svc action: {}", positionals[1]),
                    Command::Svc,
                );
            }
            if action == "list" {
                if positionals.len() != 2 {
                    return make_usage_error("'svc <env> list' takes no unit.", Command::Svc);
                }
            } else {
                if positionals.len() != 3 {
                    return make_usage_error(
                        format!("'svc <env> {action}' requires <unit>."),
                        Command::Svc,
                    );
                }
                if saw_json {
                    return make_usage_error(
                        "--json is only supported for 'svc <env> list'.",
                        Command::Svc,
                    );
                }
                parsed.svc_unit = positionals[2].clone();
            }
            parsed.svc_action = action;
        }
        Command::Theme => match positionals.first().map(String::as_str) {
            Some("dump") => {
                if positionals.len() > 2 || !parsed.output_path.is_empty() {
                    return make_usage_error("Expected 'dump [path] [--json]'.", Command::Theme);
                }
                parsed.theme_subcommand = "dump".to_string();
                if positionals.len() == 2 {
                    parsed.theme_path = positionals[1].clone();
                }
            }
            Some("render-icon") => {
                if positionals.len() != 1 || saw_json {
                    return make_usage_error(
                        "Expected 'render-icon [--output PATH] [--theme-dir DIR]'.",
                        Command::Theme,
                    );
                }
                parsed.theme_subcommand = "render-icon".to_string();
            }
            _ => {
                return make_usage_error(
                    "Expected 'dump [path]' or 'render-icon [--output PATH] [--theme-dir DIR]'.",
                    Command::Theme,
                );
            }
        },
        Command::Completions => {
            if positionals.len() != 1 || ShellKind::parse(&positionals[0]).is_none() {
                return make_usage_error("Expected <bash|zsh|fish>.", Command::Completions);
            }
            parsed.shell = positionals[0].clone();
        }
        Command::None | Command::Help => {}
    }

    parsed
}

pub fn is_cli_invocation(args_without_program: &[String]) -> bool {
    if args_without_program.is_empty() {
        return false;
    }
    let parsed = parse_args(args_without_program);
    if !parsed.valid {
        return true;
    }
    parsed.command != Command::None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn svec(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn exec_and_run_forward_keep_and_lines_after_double_dash() {
        let p1 = parse_args(&svec(&[
            "exec",
            "dev",
            "--",
            "tail",
            "--lines=20",
            "/var/log/syslog",
        ]));
        assert!(p1.valid);
        assert_eq!(p1.command, Command::Exec);
        assert_eq!(
            p1.exec_command,
            svec(&["tail", "--lines=20", "/var/log/syslog"])
        );

        let p2 = parse_args(&svec(&[
            "run",
            "--ephemeral",
            "--from",
            "tpl",
            "--",
            "git",
            "gc",
            "--keep",
        ]));
        assert!(p2.valid);
        assert_eq!(p2.command, Command::Run);
        assert_eq!(p2.exec_command, svec(&["git", "gc", "--keep"]));
    }

    #[test]
    fn capture_parses_flags_env_and_app_command() {
        let parsed = parse_args(&svec(&[
            "capture",
            "--out",
            "/home/workspace/download/a.png",
            "--window",
            "--wait",
            "90",
            "box",
            "--",
            "zenity",
            "--info",
        ]));
        assert!(parsed.valid, "{}", parsed.error_message);
        assert_eq!(parsed.command, Command::Capture);
        assert_eq!(parsed.env_name, "box");
        assert_eq!(parsed.capture_out_path, "/home/workspace/download/a.png");
        assert!(parsed.capture_window);
        assert!(!parsed.capture_wayland);
        assert_eq!(parsed.capture_wait_secs, Some(90));
        assert_eq!(parsed.exec_command, svec(&["zenity", "--info"]));

        let wayland = parse_args(&svec(&[
            "capture",
            "--wayland",
            "--wait=30",
            "box",
            "--",
            "foot",
        ]));
        assert!(wayland.valid, "{}", wayland.error_message);
        assert!(wayland.capture_wayland);
        assert_eq!(wayland.capture_wait_secs, Some(30));
        assert_eq!(wayland.capture_out_path, "");
    }

    #[test]
    fn capture_install_alone_needs_no_app_command() {
        let parsed = parse_args(&svec(&["capture", "--install", "box"]));
        assert!(parsed.valid, "{}", parsed.error_message);
        assert!(parsed.capture_install);
        assert_eq!(parsed.env_name, "box");
        assert!(parsed.exec_command.is_empty());
    }

    #[test]
    fn capture_rejects_missing_env_double_dash_and_bad_values() {
        for argv in [
            vec!["capture"],
            vec!["capture", "box"],
            vec!["capture", "box", "--"],
            vec!["capture", "a", "b", "--", "x"],
            vec!["capture", "--out", "relative.png", "box", "--", "x"],
            vec!["capture", "--wait", "0", "box", "--", "x"],
            vec!["capture", "--wait", "601", "box", "--", "x"],
        ] {
            let parsed = parse_args(&svec(&argv));
            assert!(!parsed.valid, "expected usage error for {argv:?}");
            assert_eq!(parsed.exit_code, ExitCode::Usage.as_i32());
        }
    }

    #[test]
    fn capture_flags_are_rejected_for_other_commands() {
        for argv in [
            vec!["list", "--window"],
            vec!["exec", "--wayland", "box", "--", "true"],
            vec!["capture", "--install", "box"],
        ] {
            let parsed = parse_args(&svec(&argv));
            if argv[0] == "capture" {
                assert!(parsed.valid);
                continue;
            }
            assert!(!parsed.valid, "expected usage error for {argv:?}");
            assert_eq!(parsed.exit_code, ExitCode::Usage.as_i32());
        }
    }

    #[test]
    fn subcommandless_new_flags_return_usage_error() {
        for flag in ["--ephemeral", "--summary", "--off", "--auto-restart"] {
            let p = parse_args(&svec(&[flag]));
            assert!(!p.valid, "expected usage error for {flag}");
            assert_eq!(p.exit_code, ExitCode::Usage.as_i32());
        }
    }

    #[test]
    fn parse_duration_accepts_units_and_rejects_invalid_bounds() {
        for (raw, secs) in [
            ("90", 90),
            (" 30s ", 30),
            ("5m", 300),
            ("2H", 7200),
            ("1h30m", 5400),
            ("1m30s", 90),
            ("86400", 86_400),
        ] {
            assert_eq!(parse_duration_secs(raw), Ok(secs), "raw={raw}");
        }
        for raw in [
            "",
            "   ",
            "0",
            "86401",
            "25h",
            "abc",
            "5x",
            "m",
            "-1",
            "s5",
            "1h2x",
            "99999999999999999999h",
        ] {
            assert!(parse_duration_secs(raw).is_err(), "raw={raw}");
        }
    }

    #[test]
    fn parse_helpers_cover_argv_names_and_cli_detection() {
        assert!(argv_without_program(&[]).is_empty());
        assert!(argv_without_program(&["aibox".to_string()]).is_empty());
        assert_eq!(
            argv_without_program(&svec(&["aibox", "list", "--json"])),
            svec(&["list", "--json"])
        );

        for (token, expected) in [
            ("help", Command::Help),
            ("backup-schedule", Command::BackupSchedule),
            ("list", Command::List),
            ("check", Command::Check),
            ("enter", Command::Enter),
            ("exec", Command::Exec),
            ("start", Command::Start),
            ("stop", Command::Stop),
            ("snapshot", Command::Snapshot),
            ("snapshots", Command::Snapshots),
            ("restore", Command::Restore),
            ("diff", Command::Diff),
            ("export-config", Command::ExportConfig),
            ("healthcheck", Command::Healthcheck),
            ("run", Command::Run),
            ("ssh-config", Command::SshConfig),
            ("svc", Command::Svc),
            ("theme", Command::Theme),
            ("up", Command::Up),
            ("completions", Command::Completions),
        ] {
            assert_eq!(parse_command_name(token), expected, "token={token}");
        }
        assert_eq!(parse_command_name("bogus"), Command::None);
        assert_eq!(parse_command_name("LIST"), Command::None);

        let err = make_usage_error("bad option", Command::List);
        assert!(!err.valid);
        assert_eq!(err.exit_code, ExitCode::Usage.as_i32());
        assert_eq!(err.error_message, "bad option");
        assert_eq!(err.command, Command::List);

        assert!(!is_cli_invocation(&[]));
        assert!(!is_cli_invocation(&svec(&["--project", "/tmp/proj"])));
        assert!(is_cli_invocation(&svec(&["list"])));
        assert!(is_cli_invocation(&svec(&["--bogus"])));
    }

    #[test]
    fn missing_and_malformed_option_values_return_usage_errors() {
        let cases: Vec<Vec<String>> = vec![
            svec(&["--project"]),
            svec(&["--project", " "]),
            svec(&["--project="]),
            svec(&["--output"]),
            svec(&["--output="]),
            svec(&["--theme-dir"]),
            svec(&["--theme-dir="]),
            svec(&["--timeout"]),
            svec(&["--timeout="]),
            svec(&["--url"]),
            svec(&["--url="]),
            svec(&["--set"]),
            svec(&["--set="]),
            svec(&["--from"]),
            svec(&["--from="]),
            svec(&["--keep"]),
            svec(&["--keep="]),
            svec(&["--keep", "0"]),
            svec(&["--keep=366"]),
            svec(&["--lines"]),
            svec(&["--lines="]),
            svec(&["--lines", "0"]),
            svec(&["--lines=abc"]),
            svec(&["--bogus"]),
            svec(&["list", "-x"]),
        ];
        for args in cases {
            let parsed = parse_args(&args);
            assert!(!parsed.valid, "expected invalid for {args:?}");
            assert_eq!(parsed.exit_code, ExitCode::Usage.as_i32());
            assert!(!parsed.error_message.is_empty(), "empty error for {args:?}");
        }
    }

    #[test]
    fn flags_are_rejected_for_commands_that_do_not_support_them() {
        let cases: Vec<(Vec<String>, &str)> = vec![
            (svec(&["start", "dev", "--json"]), "--json is not supported"),
            (svec(&["list", "--fix"]), "--fix is only supported"),
            (svec(&["start", "dev", "--system-only"]), "Restore flags"),
            (svec(&["start", "dev", "--workspace-only"]), "Restore flags"),
            (svec(&["start", "dev", "--yes"]), "Restore flags"),
            (
                svec(&["list", "--theme-dir", "/tmp"]),
                "--theme-dir is only",
            ),
            (svec(&["list", "--timeout", "5s"]), "--timeout is only"),
            (svec(&["list", "--summary"]), "--summary is only"),
            (
                svec(&["list", "--url", "80"]),
                "only supported for 'healthcheck'",
            ),
            (
                svec(&["list", "--set", "80"]),
                "only supported for 'healthcheck'",
            ),
            (svec(&["list", "--off"]), "only supported for 'healthcheck'"),
            (
                svec(&["list", "--auto-restart"]),
                "only supported for 'healthcheck'",
            ),
            (svec(&["list", "--keep", "3"]), "--keep is only"),
            (svec(&["list", "--lines", "3"]), "--lines is only"),
            (svec(&["list", "--ephemeral"]), "only supported for 'run'"),
            (svec(&["list", "--from", "tpl"]), "only supported for 'run'"),
            (
                svec(&["list", "--keep-on-fail"]),
                "only supported for 'run'",
            ),
            (svec(&["list", "--dry-run"]), "--dry-run is only"),
            (svec(&["help", "--json"]), "Invalid option for help."),
            (svec(&["--json"]), "Missing subcommand."),
            (svec(&["--"]), "Missing subcommand."),
            (svec(&["--bogus"]), "Unknown option"),
            (svec(&["bogus"]), "Unknown command"),
            (svec(&["help", "bogus"]), "Unknown help topic"),
            (svec(&["help", "list", "check"]), "Unexpected argument"),
        ];
        for (args, needle) in cases {
            let parsed = parse_args(&args);
            assert!(
                !parsed.valid && parsed.error_message.contains(needle),
                "args={args:?} message={}",
                parsed.error_message
            );
        }
    }

    #[test]
    fn positional_arity_errors_cover_every_subcommand() {
        let cases: Vec<Vec<String>> = vec![
            svec(&["list", "extra"]),
            svec(&["check", "extra"]),
            svec(&["enter"]),
            svec(&["enter", "a", "b"]),
            svec(&["start"]),
            svec(&["stop"]),
            svec(&["snapshots"]),
            svec(&["exec"]),
            svec(&["exec", "dev", "ls"]),
            svec(&["exec", "dev", "--"]),
            svec(&["snapshot"]),
            svec(&["snapshot", "dev", "a", "b"]),
            svec(&["restore", "dev"]),
            svec(&["diff"]),
            svec(&["diff", "dev", "a", "b"]),
            svec(&["export-config"]),
            svec(&["export-config", "a", "b"]),
            svec(&["up", "a", "b"]),
            svec(&["healthcheck"]),
            svec(&["healthcheck", "a", "b"]),
            svec(&["backup-schedule", "dev"]),
            svec(&["backup-schedule", "dev", "weekly", "extra"]),
            svec(&["backup-schedule", "dev", "hourly"]),
            svec(&["ssh-config", "a", "b"]),
            svec(&["svc"]),
            svec(&["svc", "web"]),
            svec(&["svc", "web", "list", "unit"]),
            svec(&["svc", "web", "logs"]),
            svec(&["svc", "web", "logs", "unit", "--json"]),
            svec(&["theme"]),
            svec(&["theme", "bogus"]),
            svec(&["theme", "dump", "a", "b"]),
            svec(&["theme", "render-icon", "extra"]),
            svec(&["completions"]),
            svec(&["completions", "powershell"]),
            svec(&["list", "--", "--json"]),
        ];
        for args in cases {
            assert!(!parse_args(&args).valid, "expected invalid for {args:?}");
        }
    }

    #[test]
    fn duplicate_options_take_the_last_value_and_short_aliases_work() {
        let parsed = parse_args(&svec(&["--project", "/first", "--project=/second", "list"]));
        assert!(parsed.valid);
        assert_eq!(parsed.project_dir, "/second");

        let parsed = parse_args(&svec(&[
            "exec",
            "--timeout",
            "1m",
            "--timeout=2m",
            "dev",
            "--",
            "true",
        ]));
        assert!(parsed.valid);
        assert_eq!(parsed.timeout_secs, Some(120));

        let parsed = parse_args(&svec(&["restore", "dev", "s", "-y", "--yes"]));
        assert!(parsed.valid);
        assert!(parsed.yes);

        let parsed = parse_args(&svec(&["list", "-h"]));
        assert_eq!(parsed.command, Command::Help);
        assert_eq!(parsed.help_target, Command::List);

        let parsed = parse_args(&svec(&["--help"]));
        assert_eq!(parsed.command, Command::Help);
        assert_eq!(parsed.help_target, Command::None);

        let parsed = parse_args(&svec(&["help", "restore"]));
        assert_eq!(parsed.help_target, Command::Restore);
    }
}
