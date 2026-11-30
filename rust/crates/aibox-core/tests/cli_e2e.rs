//! End-to-end CLI tests: manifest `up`, ephemeral `run`, `exec`/`enter`
//! forwarding, `svc`, `snapshot`, `healthcheck`, and completions/help.
//!
//! Every external command resolves through the stateful fake `incus` support
//! module or a canned override, so the tests never touch a real Incus daemon,
//! btrfs, network, or desktop session. Process-wide environment variables are
//! serialized with a mutex because `Engine` reads `HOME`/`XDG_CONFIG_HOME` and
//! the secrets store path from the test process.

mod common;
mod support;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::rc::Rc;

use aibox_core::cli::{execute_with, parse_args, CliIo};
use aibox_core::history::load_operation_history;
use aibox_core::process::{CommandOutput, CommandRunner};
use aibox_core::snapshot::delete_snapshot_script;
use aibox_core::util::shell::shell_quote;

use support::cli_harness::EnvGuard;
use support::fake_incus::FakeIncus;

// ---------------------------------------------------------------------------
// Captured CLI I/O
// ---------------------------------------------------------------------------

#[derive(Default)]
struct CaptureIo {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    stdin: VecDeque<String>,
    forwarded: Vec<(String, Vec<String>)>,
    forwarded_exit: i32,
    exec_calls: Vec<(String, Vec<String>)>,
}

impl CaptureIo {
    fn new() -> Self {
        Self::default()
    }

    fn stdout_str(&self) -> String {
        String::from_utf8_lossy(&self.stdout).to_string()
    }

    fn stderr_str(&self) -> String {
        String::from_utf8_lossy(&self.stderr).to_string()
    }

    fn with_stdin(mut self, line: &str) -> Self {
        self.stdin.push_back(line.to_string());
        self
    }
}

impl CliIo for CaptureIo {
    fn write_stdout(&mut self, data: &[u8]) {
        self.stdout.extend_from_slice(data);
    }

    fn write_stderr(&mut self, data: &[u8]) {
        self.stderr.extend_from_slice(data);
    }

    fn read_line(&mut self) -> Option<String> {
        self.stdin.pop_front()
    }

    fn run_forwarded(&mut self, program: &str, args: &[String]) -> i32 {
        self.forwarded.push((program.to_string(), args.to_vec()));
        self.forwarded_exit
    }

    fn exec_replace(&mut self, program: &str, args: &[String]) -> i32 {
        self.exec_calls.push((program.to_string(), args.to_vec()));
        0
    }
}

// ---------------------------------------------------------------------------
// Command runner backed by the fake incus host
// ---------------------------------------------------------------------------

type BashHook = Box<dyn Fn(&str) -> Option<CommandOutput>>;

/// Runs every command inside the fake host environment, with optional canned
/// program outputs (`id`, `systemctl`, `findmnt`) and a hook for probe scripts.
struct FakeRunner<'a> {
    fake: &'a FakeIncus,
    overrides: Vec<(String, CommandOutput)>,
    bash_hook: Option<BashHook>,
    calls: RefCell<Vec<(String, Vec<String>)>>,
    socket_writable: bool,
}

impl<'a> FakeRunner<'a> {
    fn new(fake: &'a FakeIncus) -> Self {
        Self {
            fake,
            overrides: Vec::new(),
            bash_hook: None,
            calls: RefCell::new(Vec::new()),
            socket_writable: false,
        }
    }

    fn with_program(mut self, program: &str, output: CommandOutput) -> Self {
        self.overrides.push((program.to_string(), output));
        self
    }

    fn with_bash_hook(mut self, hook: impl Fn(&str) -> Option<CommandOutput> + 'static) -> Self {
        self.bash_hook = Some(Box::new(hook));
        self
    }

    fn calls(&self) -> Vec<(String, Vec<String>)> {
        self.calls.borrow().clone()
    }

    fn bash_script_count(&self) -> usize {
        self.calls
            .borrow()
            .iter()
            .filter(|(program, args)| program == "/bin/bash" && !args.is_empty())
            .count()
    }
}

impl CommandRunner for FakeRunner<'_> {
    fn run(&self, program: &str, args: &[&str]) -> CommandOutput {
        self.calls.borrow_mut().push((
            program.to_string(),
            args.iter().map(|a| (*a).to_string()).collect(),
        ));

        if let Some(hook) = &self.bash_hook {
            if program == "/bin/bash" && args.first() == Some(&"-c") {
                if let Some(result) = hook(args.get(1).copied().unwrap_or("")) {
                    return result;
                }
            }
        }

        if let Some((_, output)) = self.overrides.iter().find(|(name, _)| name == program) {
            return output.clone();
        }

        run_in_fake_host(self.fake, program, args)
    }

    fn socket_writable(&self, _path: &str) -> bool {
        self.socket_writable
    }
}

fn run_in_fake_host(fake: &FakeIncus, program: &str, args: &[&str]) -> CommandOutput {
    // `fake.command()` already carries PATH/HOME/XDG/FAKE_INCUS_* and the fake
    // project working directory; `exec "$@"` keeps the caller's argv intact.
    let mut command = fake.command();
    command
        .arg("-c")
        .arg("exec \"$@\"")
        .arg("sh")
        .arg(program)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match command.output() {
        Ok(output) => CommandOutput {
            exit_code: output.status.code().unwrap_or(-1),
            std_out: String::from_utf8_lossy(&output.stdout).into_owned(),
            std_err: String::from_utf8_lossy(&output.stderr).into_owned(),
        },
        Err(err) => CommandOutput {
            exit_code: -1,
            std_out: String::new(),
            std_err: err.to_string(),
        },
    }
}

fn ok_output(stdout: &str) -> CommandOutput {
    CommandOutput {
        exit_code: 0,
        std_out: stdout.to_string(),
        std_err: String::new(),
    }
}

// ---------------------------------------------------------------------------
// Fake project helpers
// ---------------------------------------------------------------------------

fn svec(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

fn cwd(fake: &FakeIncus) -> String {
    fake.project_dir().to_string_lossy().to_string()
}

/// Creates `<project>/aibox/config.json` pointing at the fake workspace tree.
fn project_config(fake: &FakeIncus) -> PathBuf {
    let system = fake.project_dir().join("aibox");
    fs::create_dir_all(system.join("state")).expect("create project state");
    fs::create_dir_all(fake.workspace_base()).expect("create workspace base");
    let config = serde_json::json!({
        "version": 1,
        "schemaVersion": 2,
        "firstRunCompleted": true,
        "workspaceBase": fake.workspace_base().to_string_lossy(),
        "osStoragePath": fake.root().join("os-images").to_string_lossy(),
        "autoSnapshotEnabled": false,
        "autoSnapshotKeep": 3,
        "diffExcludes": [".git/"],
    });
    fs::write(
        system.join("config.json"),
        serde_json::to_string_pretty(&config).expect("serialize config"),
    )
    .expect("write project config");
    system
}

fn seed_environment(
    fake: &FakeIncus,
    name: &str,
    running: bool,
    workspace: &Path,
    configs: &[(&str, &str)],
) {
    fs::create_dir_all(workspace).expect("create workspace");
    let quoted_workspace = shell_quote(&workspace.to_string_lossy());
    let mut script = format!(
        "incus launch images:archlinux {name} -s default -p default -d root,size=20GiB \
         && incus config device add {name} workspace disk source={quoted_workspace} path=/home/workspace shift=true"
    );
    for (key, value) in configs {
        script.push_str(&format!(" && incus config set {name} {key}={value}"));
    }
    if !running {
        script.push_str(&format!(" && incus stop {name}"));
    }
    let output = fake.run_script(&script);
    assert!(
        output.status.success(),
        "seed {name} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn seed_default_environment(fake: &FakeIncus, name: &str, running: bool) {
    seed_environment(fake, name, running, &fake.workspace_base().join(name), &[]);
}

fn seed_template(fake: &FakeIncus, name: &str) {
    seed_environment(
        fake,
        name,
        false,
        &fake.workspace_base().join(name),
        &[("user.aibox.template", "true")],
    );
}

fn write_manifest(path: &Path, name: &str, autostart: bool, extra_network: &str) {
    let body = format!(
        "[environment]\n\
         name = \"{name}\"\n\
         os = \"archlinux\"\n\
         preset = \"headless\"\n\
         \n\
         [resources]\n\
         cpu = 2\n\
         memory = \"2GiB\"\n\
         disk = \"10GiB\"\n\
         swap = \"Off\"\n\
         \n\
         [boot]\n\
         autostart = {autostart}\n\
         \n\
         [integration]\n\
         desktop = false\n\
         audio = \"off\"\n\
         dbus = false\n\
         camera = false\n\
         usb = false\n\
         printer = false\n\
         \n\
         [network]\n\
         mode = \"online\"\n\
         {extra_network}"
    );
    fs::write(path, body).expect("write manifest");
}

fn run_cli(fake: &FakeIncus, runner: &dyn CommandRunner, io: &mut CaptureIo, argv: &[&str]) -> i32 {
    execute_with(&parse_args(&svec(argv)), io, runner, &cwd(fake))
}

// ---------------------------------------------------------------------------
// `aibox up`
// ---------------------------------------------------------------------------

#[test]
fn up_creates_reconciles_and_leaves_unrelated_environments_alone() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    let manifest = fake.project_dir().join("aibox.toml");
    write_manifest(&manifest, "web", false, "");
    seed_default_environment(&fake, "other", false);
    let runner = FakeRunner::new(&fake);

    let mut create_io = CaptureIo::new();
    assert_eq!(run_cli(&fake, &runner, &mut create_io, &["up"]), 0);
    assert!(
        fake.instance_exists("web"),
        "stderr: {}",
        create_io.stderr_str()
    );
    assert_eq!(fake.instance_status("web").as_deref(), Some("RUNNING"));
    let config = fake.instance_config("web");
    assert!(config.contains("limits.cpu=2"), "{config}");
    assert!(config.contains("limits.memory=2GiB"), "{config}");
    assert!(config.contains("boot.autostart=false"), "{config}");
    assert!(fake.workspace_base().join("web").is_dir());
    assert!(create_io.stdout_str().contains("[100%] Environment ready!"));

    // The manifest only names `web`; `other` must survive untouched.
    assert!(fake.instance_exists("other"));
    let other_marker = fake.state_dir().join("instances/other/keep-me");
    fs::write(&other_marker, b"marker").expect("write marker");
    assert!(fake.workspace_base().join("other").is_dir());

    // A second `up` reconciles in place instead of recreating the instance.
    let instance_marker = fake.state_dir().join("instances/web/keep-me");
    fs::write(&instance_marker, b"marker").expect("write marker");
    let workspace_marker = fake.workspace_base().join("web/sentinel");
    fs::write(&workspace_marker, b"sentinel").expect("write sentinel");

    write_manifest(&manifest, "web", true, "");
    let mut update_io = CaptureIo::new();
    assert_eq!(run_cli(&fake, &runner, &mut update_io, &["up"]), 0);
    let updated = fake.instance_config("web");
    assert!(updated.contains("boot.autostart=true"), "{updated}");
    assert!(instance_marker.exists(), "instance was recreated");
    assert!(workspace_marker.exists(), "workspace was recreated");
    assert!(update_io.stdout_str().contains("[100%]"));
    assert!(fake.instance_exists("other"));
}

#[test]
fn up_dry_run_prints_the_script_without_changing_state() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    let manifest = fake.project_dir().join("aibox.toml");
    write_manifest(&manifest, "web", false, "");
    let runner = FakeRunner::new(&fake);

    let mut io = CaptureIo::new();
    assert_eq!(run_cli(&fake, &runner, &mut io, &["up", "--dry-run"]), 0);
    let stdout = io.stdout_str();
    assert!(stdout.contains("# dry-run: provision 'web'"), "{stdout}");
    assert!(stdout.contains("incus launch"), "{stdout}");
    assert!(!fake.instance_exists("web"));
    assert!(!fake.workspace_base().join("web").exists());
    assert!(!fake
        .state_dir()
        .join("instances")
        .read_dir()
        .map(|mut d| d.next().is_some())
        .unwrap_or(false));

    // Reconcile dry-run for an existing environment also leaves state alone.
    assert_eq!(run_cli(&fake, &runner, &mut CaptureIo::new(), &["up"]), 0);
    let before = fake.instance_config("web");
    write_manifest(&manifest, "web", true, "");
    let mut update_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &runner, &mut update_io, &["up", "--dry-run"]),
        0
    );
    assert!(update_io
        .stdout_str()
        .contains("# dry-run: reconcile 'web'"));
    assert_eq!(fake.instance_config("web"), before);
}

#[test]
fn up_rejects_invalid_or_duplicate_manifest_keys() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    let manifest = fake.project_dir().join("aibox.toml");
    let runner = FakeRunner::new(&fake);

    let cases: [(&str, i32, &str); 7] = [
        (
            "[environment]\nname = \"web\"\nbogus = 1\n",
            2,
            "unknown key 'bogus'",
        ),
        (
            "[environment]\nname = \"web\"\n[boot]\nautostart = \"yes\"\n",
            2,
            "Expected boolean",
        ),
        (
            "[environment]\nname = \"web\"\n[resources]\ncpu = \"four\"\n",
            2,
            "Invalid cpu integer",
        ),
        (
            "[environment]\nname = \"web\"\nname = \"other\"\n",
            2,
            "duplicate key 'name'",
        ),
        ("[environment]\nname = \"\"\n", 2, "name cannot be empty"),
        ("[environment]\nname = \"-bad\"\n", 2, "alphanumeric/hyphen"),
        (
            "[environment]\nname = \"web\"\n[network]\nports = [\"80\"]\n",
            2,
            "Host port 80",
        ),
    ];

    for (body, expected_rc, needle) in cases {
        fs::write(&manifest, body).expect("write manifest");
        let mut io = CaptureIo::new();
        let rc = run_cli(
            &fake,
            &runner,
            &mut io,
            &["up", &manifest.to_string_lossy()],
        );
        assert_eq!(rc, expected_rc, "body {body:?} stderr {}", io.stderr_str());
        assert!(
            io.stderr_str().contains(needle),
            "body {body:?} missing {needle:?}: {}",
            io.stderr_str()
        );
        assert!(!fake.instance_exists("web"));
    }

    // A missing manifest is an operational failure, not a usage error.
    let mut missing_io = CaptureIo::new();
    let missing = fake.project_dir().join("missing.toml");
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut missing_io,
            &["up", &missing.to_string_lossy()]
        ),
        1
    );
    assert!(missing_io.stderr_str().contains("Failed to read"));
}

#[test]
fn up_rolls_back_a_partially_created_environment() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    let manifest = fake.project_dir().join("aibox.toml");
    write_manifest(&manifest, "web", false, "");
    let runner = FakeRunner::new(&fake);

    // The launch succeeds and records rollback state, then the workspace
    // device add fails, which must remove both the instance and workspace.
    fake.set_fail_on("config.device.add");
    let mut io = CaptureIo::new();
    assert_eq!(run_cli(&fake, &runner, &mut io, &["up"]), 1);
    assert!(!fake.instance_exists("web"));
    assert!(
        !fake.workspace_base().join("web").exists(),
        "workspace rollback left files behind"
    );
    assert!(
        io.stdout_str().contains("[rollback]"),
        "missing rollback output: {}",
        io.stdout_str()
    );
}

// ---------------------------------------------------------------------------
// `aibox run --ephemeral --from`
// ---------------------------------------------------------------------------

fn ephemeral_instances(fake: &FakeIncus) -> Vec<String> {
    fake.instance_names()
        .into_iter()
        .filter(|name| name.starts_with("eph-"))
        .collect()
}

#[test]
fn run_ephemeral_cleans_up_on_success_and_signal_like_exit() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    seed_template(&fake, "base-tpl");
    let template_marker = fake.state_dir().join("instances/base-tpl/keep-me");
    fs::write(&template_marker, b"marker").expect("write marker");
    let runner = FakeRunner::new(&fake);

    let mut success_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut success_io,
            &["run", "--ephemeral", "--from", "base-tpl", "--", "true"]
        ),
        0
    );
    assert!(
        ephemeral_instances(&fake).is_empty(),
        "left behind: {:?}\nincus log:\n{}",
        fake.instance_names(),
        fake.log()
    );
    assert!(fake.instance_exists("base-tpl"));
    assert!(template_marker.exists());

    // Exit 130 is the shell convention for Ctrl-C; cleanup must still run.
    let mut interrupted_io = CaptureIo::new();
    interrupted_io.forwarded_exit = 130;
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut interrupted_io,
            &[
                "run",
                "--ephemeral",
                "--from",
                "base-tpl",
                "--",
                "sleep",
                "999"
            ]
        ),
        130
    );
    assert!(ephemeral_instances(&fake).is_empty());
    assert!(fake.instance_exists("base-tpl"));
}

#[test]
fn run_ephemeral_keeps_the_clone_only_on_failure_with_keep_on_fail() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    seed_template(&fake, "base-tpl");
    let runner = FakeRunner::new(&fake);

    let mut keep_io = CaptureIo::new();
    keep_io.forwarded_exit = 2;
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut keep_io,
            &[
                "run",
                "--ephemeral",
                "--from",
                "base-tpl",
                "--keep-on-fail",
                "--",
                "false"
            ]
        ),
        2
    );
    assert_eq!(ephemeral_instances(&fake).len(), 1);
    assert!(keep_io
        .stderr_str()
        .contains("Kept failed ephemeral environment"));
    assert!(fake.instance_exists("base-tpl"));
}

#[test]
fn run_ephemeral_reports_clone_failure_and_missing_template() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    seed_template(&fake, "base-tpl");
    let runner = FakeRunner::new(&fake);

    fake.set_fail_on("copy");
    let mut clone_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut clone_io,
            &["run", "--ephemeral", "--from", "base-tpl", "--", "true"]
        ),
        1
    );
    assert!(ephemeral_instances(&fake).is_empty());
    assert!(fake.instance_exists("base-tpl"));

    fake.clear_fail_on();
    let mut missing_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut missing_io,
            &["run", "--ephemeral", "--from", "missing", "--", "true"]
        ),
        4
    );
    assert!(missing_io.stderr_str().contains("was not found"));
}

// ---------------------------------------------------------------------------
// `aibox exec` / `aibox enter`
// ---------------------------------------------------------------------------

#[test]
fn exec_forwards_argv_exit_codes_and_space_workspaces() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    let spaced_workspace = fake.project_dir().join("workspace with spaces/dev");
    seed_environment(&fake, "dev", true, &spaced_workspace, &[]);
    seed_environment(
        &fake,
        "tpl",
        false,
        &fake.workspace_base().join("tpl"),
        &[("user.aibox.template", "true")],
    );
    let runner = FakeRunner::new(&fake);

    let command = ["echo", "a b", "$(id)", "x'y", "--lines=9"];
    let mut argv = vec!["exec", "dev", "--"];
    argv.extend(command);
    let mut io = CaptureIo::new();
    let rc = run_cli(&fake, &runner, &mut io, &argv);
    assert_eq!(
        rc,
        0,
        "stdout:\n{}\nstderr:\n{}\nlist:\n{}",
        io.stdout_str(),
        io.stderr_str(),
        String::from_utf8_lossy(&fake.run_script("incus list --format=json").stdout)
    );
    assert_eq!(io.forwarded.len(), 1);
    let (program, args) = &io.forwarded[0];
    assert_eq!(program, "incus");
    assert_eq!(args[args.len() - command.len()..].to_vec(), svec(&command));
    assert!(args.contains(&"/home/workspace".to_string()));

    let mut fail_io = CaptureIo::new();
    fail_io.forwarded_exit = 42;
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut fail_io,
            &["exec", "dev", "--", "false"]
        ),
        42
    );

    let mut missing_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut missing_io,
            &["exec", "missing", "--", "true"]
        ),
        4
    );
    assert!(missing_io.stderr_str().contains("was not found"));

    let mut template_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut template_io,
            &["exec", "tpl", "--", "true"]
        ),
        4
    );
    assert!(template_io.stderr_str().contains("is a template"));
}

#[test]
fn enter_replaces_the_process_with_incus_exec() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    seed_default_environment(&fake, "dev", true);
    let runner = FakeRunner::new(&fake);

    let mut io = CaptureIo::new();
    assert_eq!(run_cli(&fake, &runner, &mut io, &["enter", "dev"]), 0);
    assert_eq!(io.exec_calls.len(), 1);
    let (program, args) = &io.exec_calls[0];
    assert_eq!(program, "incus");
    assert_eq!(args.first().map(String::as_str), Some("exec"));
    assert_eq!(args.get(1).map(String::as_str), Some("dev"));
    assert!(args.iter().any(|arg| arg == "--cwd"));
    assert!(args.iter().any(|arg| arg == "/home/workspace"));
    assert!(io.forwarded.is_empty());
}

// ---------------------------------------------------------------------------
// `aibox svc`
// ---------------------------------------------------------------------------

#[test]
fn svc_lists_systemd_and_openrc_units_and_tails_logs() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    seed_default_environment(&fake, "web", true);
    let runner = FakeRunner::new(&fake);

    fake.set_exec_output(
        "__MGR:systemd\nnginx.service loaded active running A high performance web server\nssh.service loaded active running OpenBSD Secure Shell server\n",
        "",
        0,
    );
    let mut text_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &runner, &mut text_io, &["svc", "web", "list"]),
        0
    );
    let text = text_io.stdout_str();
    assert!(text.contains("nginx.service"), "{text}");
    assert!(text.contains("OpenBSD Secure Shell server"), "{text}");

    let mut json_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut json_io,
            &["svc", "web", "list", "--json"]
        ),
        0
    );
    let rows: serde_json::Value =
        serde_json::from_str(&json_io.stdout_str()).expect("valid svc json");
    assert_eq!(rows[0]["unit"], "nginx.service");
    assert_eq!(rows[0]["manager"], "systemd");

    fake.set_exec_output(
        "__MGR:openrc\nRunlevel: default\nnginx                                 [started]\n",
        "",
        0,
    );
    let mut openrc_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut openrc_io,
            &["svc", "web", "list", "--json"]
        ),
        0
    );
    let openrc: serde_json::Value =
        serde_json::from_str(&openrc_io.stdout_str()).expect("valid openrc json");
    assert_eq!(openrc[0]["unit"], "nginx");
    assert_eq!(openrc[0]["manager"], "openrc");
    assert_eq!(openrc[0]["active"], "active");

    fake.set_exec_output("unit log line\n", "", 0);
    let mut logs_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut logs_io,
            &["svc", "web", "logs", "nginx", "--lines", "20"]
        ),
        0
    );
    assert_eq!(logs_io.stdout_str(), "unit log line\n");

    fake.set_exec_output("", "", 0);
    let mut empty_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &runner, &mut empty_io, &["svc", "web", "list"]),
        0
    );
    assert!(empty_io.stdout_str().contains("No services found."));
}

#[test]
fn svc_rejects_unsafe_units_and_unknown_actions_without_running_scripts() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    seed_default_environment(&fake, "web", true);
    seed_default_environment(&fake, "idle", false);
    let runner = FakeRunner::new(&fake);

    for argv in [
        vec!["svc", "web", "start", "nginx; rm -rf /"],
        vec!["svc", "web", "start", "../../etc/passwd"],
        vec!["svc", "web", "logs", "--", "--boot"],
        vec!["svc", "web", "restart", "$(id)"],
    ] {
        let scripts_before = runner.bash_script_count();
        let mut io = CaptureIo::new();
        assert_eq!(run_cli(&fake, &runner, &mut io, &argv), 2, "{argv:?}");
        assert!(
            io.stderr_str().contains("Invalid unit name"),
            "{argv:?}: {}",
            io.stderr_str()
        );
        assert_eq!(
            runner.bash_script_count(),
            scripts_before,
            "{argv:?} executed a shell script"
        );
    }

    let mut unknown_action_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut unknown_action_io,
            &["svc", "web", "bounce", "nginx"]
        ),
        2
    );
    assert!(unknown_action_io
        .stderr_str()
        .contains("Unknown svc action"));

    let mut missing_unit_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut missing_unit_io,
            &["svc", "web", "restart"]
        ),
        2
    );

    let mut stopped_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &runner, &mut stopped_io, &["svc", "idle", "list"]),
        1
    );
    assert!(stopped_io.stderr_str().contains("is not running"));
}

// ---------------------------------------------------------------------------
// `aibox snapshot` / `snapshots` / `restore`
// ---------------------------------------------------------------------------

#[test]
fn snapshot_create_list_restore_and_delete_round_trip() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    seed_environment(
        &fake,
        "dev",
        false,
        &fake.workspace_base().join("dev"),
        &[("user.aibox.wssnap", "false")],
    );
    let runner = FakeRunner::new(&fake);

    let mut create_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut create_io,
            &["snapshot", "dev", "Pre Edit!"]
        ),
        0
    );
    assert!(fake.snapshot_exists("dev", "pre-edit"));
    assert!(create_io.stdout_str().contains("[100%] Saved."));

    let mut list_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &runner, &mut list_io, &["snapshots", "dev"]),
        0
    );
    let list_text = list_io.stdout_str();
    assert!(list_text.contains("pre-edit"), "{list_text}");
    assert!(list_text.contains("system"), "{list_text}");

    let mut json_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut json_io,
            &["snapshots", "dev", "--json"]
        ),
        0
    );
    let rows: serde_json::Value =
        serde_json::from_str(&json_io.stdout_str()).expect("valid snapshots json");
    assert_eq!(rows[0]["name"], "pre-edit");
    assert_eq!(rows[0]["hasSystem"], true);
    assert_eq!(rows[0]["isAuto"], false);

    let mut missing_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut missing_io,
            &["restore", "dev", "nope", "--system-only"]
        ),
        1
    );
    assert!(missing_io
        .stderr_str()
        .contains("System snapshot 'nope' was not found"));

    let mut abort_io = CaptureIo::new().with_stdin("n\n");
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut abort_io,
            &["restore", "dev", "pre-edit"]
        ),
        1
    );
    assert!(abort_io.stderr_str().contains("Aborted."));

    let mut restore_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut restore_io,
            &["restore", "dev", "pre-edit", "--yes"]
        ),
        0
    );
    assert!(restore_io.stdout_str().contains("[100%] Restored."));

    let mut invalid_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &runner, &mut invalid_io, &["snapshot", "dev", "!!!"]),
        2
    );
    assert!(!invalid_io.stderr_str().is_empty());

    let mut not_found_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut not_found_io,
            &["snapshot", "missing", "snap"]
        ),
        4
    );

    // The CLI has no delete subcommand; the shared script used by the GUI must
    // still remove the Incus snapshot against the fake daemon.
    let workspace = fake.workspace_base().join("dev");
    let script =
        delete_snapshot_script("dev", "pre-edit", &workspace.to_string_lossy(), true, false);
    let output = fake.run_script(&script);
    assert!(
        output.status.success(),
        "delete failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!fake.snapshot_exists("dev", "pre-edit"));
}

#[test]
fn snapshot_refuses_to_run_while_a_background_task_holds_the_lock() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let system = project_config(&fake);
    seed_environment(
        &fake,
        "dev",
        false,
        &fake.workspace_base().join("dev"),
        &[("user.aibox.wssnap", "false")],
    );
    let runner = FakeRunner::new(&fake);

    fs::write(
        system.join("state/task.pid"),
        format!("{}\n", std::process::id()),
    )
    .expect("write task lock");
    let mut io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &runner, &mut io, &["snapshot", "dev", "blocked"]),
        3
    );
    assert!(io.stderr_str().contains("background task"));
    assert!(!fake.snapshot_exists("dev", "blocked"));
}

// ---------------------------------------------------------------------------
// `aibox healthcheck`
// ---------------------------------------------------------------------------

#[test]
fn healthcheck_probes_json_text_set_and_off() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    seed_default_environment(&fake, "web", true);
    let healthy = Rc::new(Cell::new(true));
    let hook_flag = Rc::clone(&healthy);
    let runner = FakeRunner::new(&fake).with_bash_hook(move |script| {
        if script.contains("curl") || script.contains("nc -z") {
            return Some(if hook_flag.get() {
                ok_output("")
            } else {
                CommandOutput {
                    exit_code: 1,
                    std_out: String::new(),
                    std_err: "connection refused".to_string(),
                }
            });
        }
        None
    });

    let mut set_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut set_io,
            &["healthcheck", "web", "--set", "8080"]
        ),
        0
    );
    assert!(set_io
        .stdout_str()
        .contains("Configured health check for 'web' -> 127.0.0.1:8080"));
    let config = fake.instance_config("web");
    assert!(
        config.contains("user.aibox.healthcheck=127.0.0.1:8080"),
        "{config}"
    );

    let mut text_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &runner, &mut text_io, &["healthcheck", "web"]),
        0
    );
    assert!(text_io
        .stdout_str()
        .contains("[OK] web (127.0.0.1:8080): OK"));

    let mut json_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut json_io,
            &["healthcheck", "web", "--json"]
        ),
        0
    );
    let healthy_json: serde_json::Value =
        serde_json::from_str(&json_io.stdout_str()).expect("valid health json");
    assert_eq!(healthy_json["healthy"], true);
    assert_eq!(healthy_json["restarted"], false);

    healthy.set(false);
    let mut down_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut down_io,
            &[
                "healthcheck",
                "web",
                "--url",
                "8080",
                "--auto-restart",
                "--json"
            ]
        ),
        1
    );
    let down_json: serde_json::Value =
        serde_json::from_str(&down_io.stdout_str()).expect("valid down json");
    assert_eq!(down_json["healthy"], false);
    assert_eq!(down_json["restarted"], true);
    assert_eq!(down_json["detail"], "connection refused");
    assert_eq!(fake.instance_status("web").as_deref(), Some("RUNNING"));

    let mut off_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut off_io,
            &["healthcheck", "web", "--off"]
        ),
        0
    );
    assert!(!fake
        .instance_config("web")
        .contains("user.aibox.healthcheck="));

    let mut invalid_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut invalid_io,
            &["healthcheck", "web", "--set", "bad target"]
        ),
        2
    );
    assert!(invalid_io.stderr_str().contains("whitespace"));

    seed_default_environment(&fake, "empty", true);
    let mut unset_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &runner, &mut unset_io, &["healthcheck", "empty"]),
        2
    );
    assert!(unset_io
        .stderr_str()
        .contains("No health check target configured"));
}

#[test]
fn check_fix_runs_only_safe_repairs_and_keeps_json_shape() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    let runner = FakeRunner::new(&fake)
        .with_program("id", ok_output("aibox-test incus-admin kvm render video\n"))
        .with_program("systemctl", ok_output("inactive\n"))
        .with_program(
            "findmnt",
            CommandOutput {
                exit_code: 1,
                std_out: String::new(),
                std_err: "not mounted".to_string(),
            },
        );

    let mut dry_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &runner, &mut dry_io, &["check", "--json"]),
        1
    );
    let dry_json: serde_json::Value =
        serde_json::from_str(&dry_io.stdout_str()).expect("valid check json");
    assert_eq!(dry_json["allOk"], false);
    assert_eq!(dry_json["checks"].as_array().map(Vec::len), Some(9));
    assert!(
        !fake.log().contains("network create incusbr0"),
        "dry check mutated the bridge"
    );

    let mut fix_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &runner, &mut fix_io, &["check", "--fix", "--json"]),
        1
    );
    let fix_json: serde_json::Value =
        serde_json::from_str(&fix_io.stdout_str()).expect("valid fix json");
    assert!(fix_json["checks"].is_array());
    let log = fake.log();
    assert!(log.contains("network create incusbr0"), "{log}");
    assert!(log.contains("profile create ai-gui"), "{log}");

    // Group and firewall repairs stay advisory: only bridge/profile repairs run.
    let mut executed_programs: Vec<String> = Vec::new();
    let mut executed_scripts: Vec<String> = Vec::new();
    for (program, args) in runner.calls() {
        executed_programs.push(program.clone());
        if program == "/bin/bash" {
            executed_scripts.push(args.join(" "));
        }
    }
    for forbidden in ["usermod", "ufw", "setfacl", "mount"] {
        assert!(
            !executed_programs.iter().any(|program| program == forbidden),
            "check --fix executed {forbidden}"
        );
        assert!(
            !executed_scripts
                .iter()
                .any(|script| script.contains(forbidden)),
            "check --fix ran a script containing {forbidden}"
        );
    }
}

// ---------------------------------------------------------------------------
// `aibox completions` and `--help`
// ---------------------------------------------------------------------------

#[test]
fn completions_and_help_cover_every_documented_option() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    let runner = FakeRunner::new(&fake);

    for (shell, marker) in [
        ("bash", "_aibox_completions()"),
        ("zsh", "#compdef aibox"),
        ("fish", "complete -c aibox"),
    ] {
        let mut io = CaptureIo::new();
        assert_eq!(run_cli(&fake, &runner, &mut io, &["completions", shell]), 0);
        let stdout = io.stdout_str();
        assert!(!stdout.trim().is_empty(), "{shell} produced no output");
        assert!(stdout.contains(marker), "{shell} missing {marker}");
        assert!(stdout.contains("dry-run"), "{shell} missing dry-run");
    }

    let mut unknown_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut unknown_io,
            &["completions", "powershell"]
        ),
        2
    );
    assert!(unknown_io.stdout_str().is_empty());
    assert!(unknown_io.stderr_str().contains("Error:"));

    let topics = [
        "list",
        "check",
        "enter",
        "exec",
        "start",
        "stop",
        "snapshot",
        "snapshots",
        "restore",
        "diff",
        "export-config",
        "up",
        "healthcheck",
        "backup-schedule",
        "run",
        "ssh-config",
        "svc",
        "theme",
        "completions",
        "help",
    ];
    for topic in topics {
        let mut io = CaptureIo::new();
        assert_eq!(
            run_cli(&fake, &runner, &mut io, &["help", topic]),
            0,
            "{topic}"
        );
        let stdout = io.stdout_str();
        assert!(stdout.starts_with("Usage: aibox"), "{topic}: {stdout}");
        assert!(!stdout.trim().is_empty());
    }

    let mut up_help_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &runner, &mut up_help_io, &["up", "--help"]),
        0
    );
    assert!(up_help_io.stdout_str().contains("--dry-run"));

    let mut bad_topic_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &runner, &mut bad_topic_io, &["help", "bogus"]),
        2
    );

    let mut bad_flag_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &runner, &mut bad_flag_io, &["list", "--dry-run"]),
        2
    );
    assert!(bad_flag_io
        .stderr_str()
        .contains("--dry-run is only supported for 'up'"));
}

// ---------------------------------------------------------------------------
// Session 27: env/snapshot/backup-schedule dispatch edges
// ---------------------------------------------------------------------------

#[test]
fn start_stop_and_list_cover_idle_missing_and_busy_paths() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    seed_default_environment(&fake, "dev", false);
    let runner = FakeRunner::new(&fake);

    let mut start_io = CaptureIo::new();
    assert_eq!(run_cli(&fake, &runner, &mut start_io, &["start", "dev"]), 0);
    assert_eq!(fake.instance_status("dev").as_deref(), Some("RUNNING"));

    let mut again_io = CaptureIo::new();
    assert_eq!(run_cli(&fake, &runner, &mut again_io, &["start", "dev"]), 0);
    assert!(again_io.stdout_str().contains("already running"));

    let mut stop_io = CaptureIo::new();
    assert_eq!(run_cli(&fake, &runner, &mut stop_io, &["stop", "dev"]), 0);
    assert_eq!(fake.instance_status("dev").as_deref(), Some("STOPPED"));
    let mut stopped_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &runner, &mut stopped_io, &["stop", "dev"]),
        0
    );
    assert!(stopped_io.stdout_str().contains("already stopped"));

    let mut list_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &runner, &mut list_io, &["list", "--json"]),
        0
    );
    let rows: serde_json::Value =
        serde_json::from_str(&list_io.stdout_str()).expect("valid list JSON");
    assert!(rows
        .as_array()
        .is_some_and(|arr| arr.iter().any(|row| row["name"] == "dev")));

    let mut missing_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &runner, &mut missing_io, &["start", "missing"]),
        4
    );
    assert!(missing_io.stderr_str().contains("was not found"));

    let task_pid = Path::new(&cwd(&fake)).join("aibox/state/task.pid");
    fs::write(&task_pid, format!("{}\n", std::process::id())).expect("write task lock");
    let mut busy_io = CaptureIo::new();
    assert_eq!(run_cli(&fake, &runner, &mut busy_io, &["start", "dev"]), 3);
    assert!(busy_io.stderr_str().contains("background task"));
    let mut busy_stop_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &runner, &mut busy_stop_io, &["stop", "dev"]),
        3
    );
    assert!(busy_stop_io.stderr_str().contains("background task"));
    fs::remove_file(&task_pid).expect("remove task lock");
}

#[test]
fn snapshots_and_restore_report_missing_names_and_scopes() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    seed_environment(
        &fake,
        "dev",
        false,
        &fake.workspace_base().join("dev"),
        &[("user.aibox.wssnap", "false")],
    );
    let runner = FakeRunner::new(&fake);

    let mut empty_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &runner, &mut empty_io, &["snapshots", "dev"]),
        0
    );
    assert!(empty_io.stdout_str().contains("No snapshots for 'dev'."));

    let mut missing_env_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &runner, &mut missing_env_io, &["snapshots", "nope"]),
        4
    );

    let mut ws_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut ws_io,
            &["restore", "dev", "nope", "--workspace-only"]
        ),
        1
    );
    assert!(ws_io
        .stderr_str()
        .contains("Workspace snapshot 'nope' was not found"));

    let mut both_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &runner, &mut both_io, &["restore", "dev", "nope"]),
        1
    );
    assert!(both_io
        .stderr_str()
        .contains("Snapshot 'nope' was not found."));

    let mut no_stdin_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut no_stdin_io,
            &["snapshot", "dev", "snap-a"]
        ),
        0
    );
    let mut abort_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &runner, &mut abort_io, &["restore", "dev", "snap-a"]),
        1
    );
    assert!(abort_io.stderr_str().contains("Aborted."));

    let mut diff_missing_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &runner, &mut diff_missing_io, &["diff", "dev"]),
        1
    );
    assert!(diff_missing_io
        .stderr_str()
        .contains("No workspace snapshots found"));

    let mut diff_unsafe_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut diff_unsafe_io,
            &["diff", "dev", "../escape"]
        ),
        1
    );
    assert!(diff_unsafe_io.stderr_str().contains("not found"));
}

/// Answers Incus size queries and `du` while delegating every other command to
/// the fake host, so size rendering is exercised without a real daemon.
struct SnapshotSizeRunner<'a> {
    inner: FakeRunner<'a>,
}

impl CommandRunner for SnapshotSizeRunner<'_> {
    fn run(&self, program: &str, args: &[&str]) -> CommandOutput {
        if program == "incus" && args.first() == Some(&"query") {
            return ok_output(
                r#"[{"name":"snap-a","size":1048576},{"name":"both","size":2097152}]"#,
            );
        }
        if program == "du" {
            return ok_output(
                "1048576\t/path/.snapshots/dev/snap-a\n\
                 2097152\t/path/.snapshots/dev/both\n\
                 2048\t/path/.snapshots/dev/ws-orphan\n",
            );
        }
        self.inner.run(program, args)
    }

    fn socket_writable(&self, path: &str) -> bool {
        self.inner.socket_writable(path)
    }
}

#[test]
fn snapshots_render_system_and_workspace_sizes_and_orphans() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    let workspace = fake.workspace_base().join("dev");
    seed_default_environment(&fake, "dev", false);
    let snap_parent = fake.workspace_base().join(".snapshots/dev");
    for name in ["both", "ws-orphan"] {
        fs::create_dir_all(snap_parent.join(name)).expect("create workspace snapshot");
    }
    let runner = SnapshotSizeRunner {
        inner: FakeRunner::new(&fake),
    };

    for name in ["snap-a", "both"] {
        let mut io = CaptureIo::new();
        assert_eq!(
            run_cli(&fake, &runner, &mut io, &["snapshot", "dev", name]),
            0
        );
    }

    let mut list_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &runner, &mut list_io, &["snapshots", "dev"]),
        0
    );
    let text = list_io.stdout_str();
    assert!(text.contains("NAME"), "{text}");
    assert!(text.contains("both"), "{text}");
    assert!(text.contains("workspace-only"), "{text}");
    assert!(text.contains("1 MiB"), "{text}");

    let mut json_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut json_io,
            &["snapshots", "dev", "--json"]
        ),
        0
    );
    let rows: serde_json::Value =
        serde_json::from_str(&json_io.stdout_str()).expect("valid snapshots JSON");
    let orphan = rows
        .as_array()
        .expect("array")
        .iter()
        .find(|row| row["name"] == "ws-orphan")
        .expect("orphan row");
    assert_eq!(orphan["isOrphanWorkspace"], true);
    assert_eq!(orphan["systemSize"], "");
    assert_eq!(orphan["workspaceSize"], "2 KiB");
    let both = rows
        .as_array()
        .expect("array")
        .iter()
        .find(|row| row["name"] == "both")
        .expect("both row");
    assert_eq!(both["hasSystem"], true);
    assert_eq!(both["workspaceSize"], "2 MiB");
    let _ = workspace;
}

#[test]
fn exec_summary_reports_state_or_a_probe_warning() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    seed_default_environment(&fake, "dev", true);
    let probe_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let calls = std::sync::Arc::clone(&probe_calls);
    let runner = FakeRunner::new(&fake).with_bash_hook(move |script| {
        if script.contains("__PKGS__") {
            let call = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let packages = if call == 0 {
                "curl 8.0"
            } else {
                "curl 8.0\nvim 9.1"
            };
            Some(ok_output(&format!(
                "__PKGS__\n{packages}\n__SVCS__\n__PORTS__\n"
            )))
        } else {
            None
        }
    });
    let mut io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut io,
            &["exec", "--summary", "dev", "--", "true"]
        ),
        0
    );
    assert!(io.stderr_str().contains("=== System Changes (dev) ==="));
    assert!(io.stderr_str().contains("+ Packages: vim 9.1"));

    let failing_runner = FakeRunner::new(&fake).with_bash_hook(|script| {
        if script.contains("__PKGS__") {
            Some(CommandOutput {
                exit_code: 1,
                std_out: String::new(),
                std_err: String::new(),
            })
        } else {
            None
        }
    });
    let mut warn_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &failing_runner,
            &mut warn_io,
            &["exec", "--summary", "dev", "--", "true"]
        ),
        0
    );
    assert!(warn_io
        .stderr_str()
        .contains("Could not capture pre-execution system state"));
}

#[test]
fn enter_uses_a_recorded_session_when_recording_is_enabled() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    seed_environment(
        &fake,
        "dev",
        true,
        &fake.workspace_base().join("dev"),
        &[("user.aibox.record", "true")],
    );
    let runner = FakeRunner::new(&fake);
    let mut io = CaptureIo::new();
    assert_eq!(run_cli(&fake, &runner, &mut io, &["enter", "dev"]), 0);
    assert!(io.exec_calls.is_empty());
    assert_eq!(io.forwarded.len(), 1);
    assert_eq!(io.forwarded[0].0, "script");
    assert!(io.forwarded[0]
        .1
        .iter()
        .any(|arg| arg == "--log-out" || arg.contains("timing")));
    assert!(io.forwarded[0].1.iter().any(|arg| arg.contains("incus")));
}

#[test]
fn exec_reports_a_busy_task_before_forwarding() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    seed_default_environment(&fake, "dev", true);
    let runner = FakeRunner::new(&fake);
    let task_pid = Path::new(&cwd(&fake)).join("aibox/state/task.pid");
    fs::write(&task_pid, format!("{}\n", std::process::id())).expect("write task lock");

    let mut io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &runner, &mut io, &["exec", "dev", "--", "true"]),
        3
    );
    assert!(io.forwarded.is_empty());
    assert!(io.stderr_str().contains("background task"));
    fs::remove_file(&task_pid).expect("remove task lock");
}

/// Returns canned rsync itemize output so workspace diffs can be exercised
/// without depending on the host's rsync version or file timestamps.
struct DiffRunner<'a> {
    inner: FakeRunner<'a>,
    exit_code: i32,
    stderr: String,
}

impl CommandRunner for DiffRunner<'_> {
    fn run(&self, program: &str, args: &[&str]) -> CommandOutput {
        if program == "rsync" {
            return CommandOutput {
                exit_code: self.exit_code,
                std_out: "\
                    .d..t...... 40 ./\n\
                    *deleting   0 gone.txt\n\
                    >f+++++++++ 128 added.txt\n\
                    >f.s....... 42 changed.txt\n"
                    .to_string(),
                std_err: self.stderr.clone(),
            };
        }
        self.inner.run(program, args)
    }

    fn socket_writable(&self, path: &str) -> bool {
        self.inner.socket_writable(path)
    }
}

#[test]
fn diff_renders_json_and_text_and_reports_rsync_failures() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    let workspace = fake.workspace_base().join("dev");
    let snap_dir = fake.workspace_base().join(".snapshots/dev/snap-a");
    fs::create_dir_all(&snap_dir).expect("create workspace snapshot");
    seed_environment(&fake, "dev", false, &workspace, &[]);
    let runner = DiffRunner {
        inner: FakeRunner::new(&fake),
        exit_code: 24,
        stderr: String::new(),
    };

    let mut json_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut json_io,
            &["diff", "dev", "snap-a", "--json"]
        ),
        0
    );
    let diff: serde_json::Value =
        serde_json::from_str(&json_io.stdout_str()).expect("valid diff JSON");
    assert_eq!(diff["summary"]["totalCount"], 3);
    assert_eq!(diff["summary"]["addedCount"], 1);
    assert_eq!(diff["summary"]["deletedCount"], 1);
    assert_eq!(diff["entries"].as_array().expect("entries").len(), 3);

    let mut text_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &runner, &mut text_io, &["diff", "dev", "snap-a"]),
        0
    );
    let text = text_io.stdout_str();
    assert!(text.contains("Snapshot: snap-a"), "{text}");
    assert!(
        text.contains("added.txt") && text.contains("gone.txt"),
        "{text}"
    );
    assert!(text.contains("A ") && text.contains("D "), "{text}");

    let failing = DiffRunner {
        inner: FakeRunner::new(&fake),
        exit_code: 1,
        stderr: "rsync: permission denied".to_string(),
    };
    let mut fail_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &failing, &mut fail_io, &["diff", "dev", "snap-a"]),
        1
    );
    assert!(fail_io.stderr_str().contains("rsync: permission denied"));

    let silent = DiffRunner {
        inner: FakeRunner::new(&fake),
        exit_code: 1,
        stderr: String::new(),
    };
    let mut silent_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &silent, &mut silent_io, &["diff", "dev", "snap-a"]),
        1
    );
    assert!(silent_io
        .stderr_str()
        .contains("Failed to compare workspace with snapshot."));
}

#[test]
fn restore_falls_back_to_workspace_only_when_no_system_snapshot_exists() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    let workspace = fake.workspace_base().join("dev");
    let snap_dir = fake.workspace_base().join(".snapshots/dev/ws-only");
    fs::create_dir_all(&snap_dir).expect("create workspace snapshot");
    seed_environment(&fake, "dev", false, &workspace, &[]);
    let runner = FakeRunner::new(&fake);

    let mut io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut io,
            &["restore", "dev", "ws-only", "--yes"]
        ),
        0
    );
    assert!(io.stdout_str().contains("[100%] Restored."));
    let script = runner
        .calls()
        .into_iter()
        .find(|(program, args)| {
            program == "/bin/bash" && args.first().map(String::as_str) == Some("-c")
        })
        .map(|(_, args)| args.get(1).cloned().unwrap_or_default())
        .expect("restore script");
    assert!(script.contains("ws-only"));
    assert!(script.contains("workspace"));
}

#[test]
fn backup_schedule_cli_dispatch_reports_cadence_errors() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    seed_default_environment(&fake, "dev", false);
    let runner = FakeRunner::new(&fake);

    let mut bad_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut bad_io,
            &["backup-schedule", "dev", "hourly"]
        ),
        2
    );
    assert!(bad_io.stderr_str().contains("Cadence must be"));
    assert_eq!(runner.bash_script_count(), 0);

    let mut ok_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut ok_io,
            &["backup-schedule", "dev", "off"]
        ),
        0
    );
    assert!(ok_io.stdout_str().contains("Disabled scheduled backup"));
    assert_eq!(runner.bash_script_count(), 1);
}

// ---------------------------------------------------------------------------
// Session 34: exec error paths and snapshot size/newest-selection fallbacks
// ---------------------------------------------------------------------------

#[test]
fn exec_reports_timeout_137_and_preparation_failures() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    seed_default_environment(&fake, "dev", true);
    let runner = FakeRunner::new(&fake);

    let mut timeout_io = CaptureIo::new();
    timeout_io.forwarded_exit = 137;
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut timeout_io,
            &["exec", "--timeout", "5s", "dev", "--", "true"]
        ),
        137
    );
    assert!(timeout_io
        .stderr_str()
        .contains("Warning: Command timed out after 5s."));
    assert!(timeout_io.forwarded[0].0 == "timeout");

    let failing_prepare = FakeRunner::new(&fake).with_bash_hook(|script| {
        if script.contains("user.aibox.lastused") {
            Some(CommandOutput {
                exit_code: 7,
                std_out: String::new(),
                std_err: "prepare boom\n".to_string(),
            })
        } else {
            None
        }
    });
    let mut fail_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &failing_prepare,
            &mut fail_io,
            &["exec", "dev", "--", "true"]
        ),
        1
    );
    assert!(fail_io.stderr_str().contains("prepare boom"));
    assert!(fail_io
        .stderr_str()
        .contains("Failed to prepare environment 'dev'"));
    assert!(fail_io.forwarded.is_empty());

    let warning_prepare = FakeRunner::new(&fake).with_bash_hook(|script| {
        if script.contains("user.aibox.lastused") {
            Some(ok_output("Warning: partial config\n"))
        } else {
            None
        }
    });
    let mut warn_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &warning_prepare,
            &mut warn_io,
            &["exec", "dev", "--", "true"]
        ),
        0
    );
    assert!(warn_io.stderr_str().contains("Warning: partial config"));
    let state_dir = Path::new(&cwd(&fake)).join("aibox/state");
    let entries = load_operation_history(&state_dir.to_string_lossy());
    assert!(entries.iter().any(|entry| {
        entry["status"] == "warning"
            && entry["description"]
                .as_str()
                .is_some_and(|text| text.contains("Auto-snapshot warning"))
    }));
}

/// Refuses the size probes so `snapshots` must still render names with `-`.
struct FailingSizeRunner<'a> {
    inner: FakeRunner<'a>,
}

impl CommandRunner for FailingSizeRunner<'_> {
    fn run(&self, program: &str, args: &[&str]) -> CommandOutput {
        if program == "incus" && args.first() == Some(&"query") {
            return CommandOutput {
                exit_code: 1,
                std_out: String::new(),
                std_err: "query denied".to_string(),
            };
        }
        if program == "du" {
            return CommandOutput {
                exit_code: 1,
                std_out: String::new(),
                std_err: "du denied".to_string(),
            };
        }
        self.inner.run(program, args)
    }

    fn socket_writable(&self, path: &str) -> bool {
        self.inner.socket_writable(path)
    }
}

#[test]
fn snapshots_still_list_names_when_size_probes_fail() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    let workspace = fake.workspace_base().join("dev");
    seed_environment(
        &fake,
        "dev",
        false,
        &workspace,
        &[("user.aibox.wssnap", "true")],
    );
    fs::create_dir_all(fake.workspace_base().join(".snapshots/dev/ws-a")).expect("ws snapshot");

    let create_runner = FakeRunner::new(&fake);
    let mut create_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &create_runner,
            &mut create_io,
            &["snapshot", "dev", "snap-a"]
        ),
        0
    );

    let failing = FailingSizeRunner {
        inner: FakeRunner::new(&fake),
    };
    let mut io = CaptureIo::new();
    assert_eq!(run_cli(&fake, &failing, &mut io, &["snapshots", "dev"]), 0);
    let text = io.stdout_str();
    assert!(text.contains("snap-a"), "{text}");
    assert!(text.contains("ws-a"), "{text}");
    assert!(text.contains("workspace-only"), "{text}");
    assert!(text.contains("NAME"), "{text}");
}

#[test]
fn diff_without_a_name_selects_the_newest_workspace_snapshot() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    let workspace = fake.workspace_base().join("dev");
    seed_environment(
        &fake,
        "dev",
        false,
        &workspace,
        &[("user.aibox.wssnap", "true")],
    );
    let snap_parent = fake.workspace_base().join(".snapshots/dev");
    for name in ["older", "newer"] {
        fs::create_dir_all(snap_parent.join(name)).expect("create workspace snapshot");
    }
    // Non-auto names fall back to directory mtimes when picking the newest.
    for (name, stamp) in [("older", "@1700000000"), ("newer", "@1800000000")] {
        let output = std::process::Command::new("touch")
            .args(["-d", stamp, &snap_parent.join(name).to_string_lossy()])
            .output()
            .expect("touch snapshot dir");
        assert!(output.status.success(), "touch failed: {output:?}");
    }

    let runner = DiffRunner {
        inner: FakeRunner::new(&fake),
        exit_code: 24,
        stderr: String::new(),
    };
    let mut io = CaptureIo::new();
    assert_eq!(run_cli(&fake, &runner, &mut io, &["diff", "dev"]), 0);
    assert!(
        io.stdout_str().contains("Snapshot: newer"),
        "stdout: {}",
        io.stdout_str()
    );
}

// ---------------------------------------------------------------------------
// Session 45: CLI dispatch and command error contracts
// ---------------------------------------------------------------------------

#[test]
fn theme_render_icon_reports_write_failures() {
    let fake = FakeIncus::new();
    let mut env = EnvGuard::isolate(&fake);
    let theme_dir = fake.root().join("theme");
    fs::create_dir_all(&theme_dir).expect("create theme dir");
    let theme_fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/themes/tokyo-night.toml");
    fs::copy(&theme_fixture, theme_dir.join("colors.toml")).expect("seed theme colors");
    env.set(
        "AIBOX_THEME_DIR",
        Some(theme_dir.to_string_lossy().as_ref()),
    );

    let icons_dir = fake.root().join("icons");
    fs::create_dir_all(&icons_dir).expect("create icons dir");
    let output = icons_dir.join("aibox.svg");
    let output_arg = output.to_string_lossy().to_string();
    let runner = FakeRunner::new(&fake);
    let mut ok_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut ok_io,
            &["theme", "render-icon", "--output", &output_arg]
        ),
        0
    );
    assert!(
        ok_io.stdout_str().is_empty(),
        "stdout: {}",
        ok_io.stdout_str()
    );
    assert!(
        ok_io.stderr_str().is_empty(),
        "stderr: {}",
        ok_io.stderr_str()
    );
    let svg = fs::read_to_string(&output).expect("read rendered icon");
    assert!(svg.starts_with("<svg"), "svg: {svg}");
    assert!(svg.contains("#7aa2f7"), "theme override was ignored: {svg}");

    let parent_file = fake.root().join("regular-parent");
    fs::write(&parent_file, b"not a directory").expect("create regular parent");
    let bad_output = parent_file.join("aibox.svg");
    let bad_output_arg = bad_output.to_string_lossy().to_string();
    let mut fail_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut fail_io,
            &["theme", "render-icon", "--output", &bad_output_arg]
        ),
        1
    );
    assert!(
        fail_io.stderr_str().starts_with("Error:"),
        "stderr: {}",
        fail_io.stderr_str()
    );
    assert!(
        fail_io.stdout_str().is_empty(),
        "stdout: {}",
        fail_io.stdout_str()
    );
    assert!(!bad_output.exists());
}

#[test]
fn healthcheck_rejects_invalid_targets_on_set_and_probe() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    seed_default_environment(&fake, "web", true);
    let runner = FakeRunner::new(&fake);

    for (argv, expected) in [
        (
            vec!["healthcheck", "web", "--set", "bad target"],
            "Health check target cannot contain whitespace or control characters.",
        ),
        (
            vec!["healthcheck", "web", "--url", "ftp://example-host/health"],
            "Health check target must be http(s)://..., host:port, or a port number",
        ),
        (
            vec!["healthcheck", "web", "--url", "0"],
            "Port must be between 1 and 65535.",
        ),
        (
            vec!["healthcheck", "web", "--set", "   "],
            "Health check target cannot be empty.",
        ),
    ] {
        let scripts_before = runner.bash_script_count();
        let mut io = CaptureIo::new();
        assert_eq!(run_cli(&fake, &runner, &mut io, &argv), 2, "{argv:?}");
        assert!(
            io.stderr_str().contains(expected),
            "{argv:?}: {}",
            io.stderr_str()
        );
        assert!(io.stdout_str().is_empty(), "{argv:?}: {}", io.stdout_str());
        assert_eq!(
            runner.bash_script_count(),
            scripts_before,
            "{argv:?} executed a shell script"
        );
    }
}

#[test]
fn svc_reports_script_failures() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    seed_default_environment(&fake, "web", true);
    seed_default_environment(&fake, "idle", false);
    let runner = FakeRunner::new(&fake);

    fake.set_exec_output("", "unit failed\n", 1);
    let mut stderr_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &runner,
            &mut stderr_io,
            &["svc", "web", "restart", "nginx"]
        ),
        1
    );
    assert_eq!(stderr_io.stderr_str(), "unit failed\n");
    assert!(stderr_io.stdout_str().is_empty());

    fake.set_exec_output("stdout failure\n", "", 1);
    let mut stdout_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &runner, &mut stdout_io, &["svc", "web", "list"]),
        1
    );
    assert_eq!(stdout_io.stderr_str(), "stdout failure\n");
    assert!(stdout_io.stdout_str().is_empty());

    let scripts_before = runner.bash_script_count();
    let mut stopped_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &runner, &mut stopped_io, &["svc", "idle", "list"]),
        1
    );
    assert!(stopped_io
        .stderr_str()
        .contains("Environment 'idle' is not running"));
    assert!(stopped_io.stdout_str().is_empty());
    assert_eq!(runner.bash_script_count(), scripts_before);
}

#[test]
fn ssh_config_refresh_failure_and_name_filtering() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let _system = project_config(&fake);
    seed_default_environment(&fake, "zeta", true);
    seed_default_environment(&fake, "alpha", true);
    seed_template(&fake, "tpl");
    fake.set_fail_on("list");

    let fail_runner = FakeRunner::new(&fake);
    let mut fail_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &fail_runner, &mut fail_io, &["ssh-config"]),
        1
    );
    assert!(
        fail_io.stderr_str().starts_with("Error:"),
        "stderr: {}",
        fail_io.stderr_str()
    );
    assert!(fail_io.stdout_str().is_empty());
    assert!(fail_runner.calls().iter().any(|(program, args)| {
        program == "incus" && args.first().is_some_and(|arg| arg == "list")
    }));

    fake.clear_fail_on();

    let named_runner = FakeRunner::new(&fake);
    let mut named_io = CaptureIo::new();
    assert_eq!(
        run_cli(
            &fake,
            &named_runner,
            &mut named_io,
            &["ssh-config", "alpha"]
        ),
        0
    );
    let named_out = named_io.stdout_str();
    assert!(named_out.contains("Host aibox-alpha"), "{named_out}");
    assert!(!named_out.contains("Host aibox-zeta"), "{named_out}");
    assert!(named_io.stderr_str().is_empty());
    let named_calls = named_runner.calls();
    assert_eq!(named_calls.len(), 1, "{named_calls:?}");
    assert_eq!(named_calls[0].0, "incus");
    assert_eq!(
        named_calls[0].1.first().map(String::as_str),
        Some("list"),
        "{named_calls:?}"
    );

    let mut all_io = CaptureIo::new();
    assert_eq!(
        run_cli(&fake, &FakeRunner::new(&fake), &mut all_io, &["ssh-config"]),
        0
    );
    let all_out = all_io.stdout_str();
    let alpha_pos = all_out.find("Host aibox-alpha").expect("alpha stanza");
    let zeta_pos = all_out.find("Host aibox-zeta").expect("zeta stanza");
    assert!(alpha_pos < zeta_pos, "{all_out}");
    assert!(!all_out.contains("Host aibox-tpl"), "{all_out}");
}

#[test]
fn unknown_command_and_usage_exit_codes() {
    let fake = FakeIncus::new();
    let _env = EnvGuard::isolate(&fake);
    let runner = FakeRunner::new(&fake);

    let mut none_io = CaptureIo::new();
    assert_eq!(run_cli(&fake, &runner, &mut none_io, &[]), 2);
    assert!(none_io.stdout_str().is_empty());
    assert!(none_io.stderr_str().is_empty());

    for (argv, error) in [
        (vec!["bogus"], "Error: Unknown command"),
        (vec!["help", "bogus"], "Error: Unknown help topic"),
        (
            vec!["list", "--dry-run"],
            "Error: --dry-run is only supported for 'up'.",
        ),
    ] {
        let mut io = CaptureIo::new();
        assert_eq!(run_cli(&fake, &runner, &mut io, &argv), 2, "{argv:?}");
        let stderr = io.stderr_str();
        assert!(stderr.starts_with(error), "{argv:?}: {stderr}");
        assert!(stderr.contains("Usage: aibox"), "{argv:?}: {stderr}");
        assert!(io.stdout_str().is_empty(), "{argv:?}");
    }
}
