//! Cross-process task lock scenarios: one winner per lock, stale and reused
//! PIDs, crash recovery, and GUI reattach.
//!
//! The lock is an `flock` on `task.flock` around a `task.pid` plus `/proc` start
//! time check, so the interesting behaviour only appears with real processes.
//! This binary uses `harness = false`: every helper is this same binary
//! re-executed with `AIBOX_LOCK_CHILD_DIR`, which the libtest harness cannot
//! express. Each scenario prints `ok` or `FAIL`, and any failure exits non-zero.

mod common;

use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use common::TempDir;

use aibox_core::task::files::{
    read_process_start_time, read_task_lock, read_task_meta, task_log_path, task_meta_path,
    task_pid_path, task_script_path, write_task_lock, write_task_meta, TaskMeta,
};
use aibox_core::task::lock::{acquire_cli_task_lock, is_task_lock_active, release_cli_task_lock};
use aibox_core::task::progress::{evaluate_attach_existing_task, AttachOutcome};
use aibox_core::task::runner::{
    build_detached_launch_command, prepare_shell_task, PrepareShellTaskParams,
};

const CHILD_DIR_ENV: &str = "AIBOX_LOCK_CHILD_DIR";
const GO_FILE_NAME: &str = "go";
const READY_FILE_PREFIX: &str = "ready-";
const FLOCK_FILE_NAME: &str = "task.flock";
const RACE_CHILD_COUNT: usize = 8;
const POLL_INTERVAL: Duration = Duration::from_millis(10);
const BARRIER_DEADLINE: Duration = Duration::from_secs(5);
const CHILD_DEADLINE: Duration = Duration::from_secs(20);
const STATE_DEADLINE: Duration = Duration::from_secs(5);
const CHILD_HOLD_TIME: Duration = Duration::from_millis(500);
// Long enough that the sleeper cannot exit between spawn and the lock check on
// a loaded machine; the owner always kills it before the scenario returns.
const LIVE_SLEEP_SECONDS: &str = "30";

/// A named scenario function; `main` runs each one and reports its result.
type Scenario = (&'static str, fn() -> Result<(), String>);

fn main() {
    if common::nextest_list_only("task_lock_concurrency") {
        return;
    }

    if let Ok(lock_dir) = std::env::var(CHILD_DIR_ENV) {
        run_child_mode(Path::new(&lock_dir));
    }

    let scenarios: [Scenario; 9] = [
        ("race: eight processes, one winner", scenario_race),
        ("stale pid is reclaimed", scenario_stale_pid),
        (
            "reused pid with a different start time is reclaimed",
            scenario_pid_reuse,
        ),
        ("live pid keeps the lock active", scenario_live_pid),
        (
            "reattach resumes a live task and reports its pid",
            scenario_reattach,
        ),
        (
            "detached launch records a reattachable pid",
            scenario_detached_launch_reattach,
        ),
        ("crash leaves a recoverable lock", scenario_crash),
        (
            "unreaped zombie pid is not an active task",
            scenario_zombie_pid,
        ),
        (
            "release clears pid/meta without an owner check",
            scenario_release,
        ),
    ];

    let mut failure_count = 0usize;
    for (name, scenario) in scenarios {
        print!("[task-lock] {name} ... ");
        let _ = std::io::stdout().flush();
        match scenario() {
            Ok(()) => println!("ok"),
            Err(err) => {
                println!("FAIL");
                eprintln!("[task-lock] {name}: {err}");
                failure_count += 1;
            }
        }
    }

    if failure_count > 0 {
        eprintln!("[task-lock] {failure_count} scenario(s) failed");
        std::process::exit(1);
    }
    println!("[task-lock] all {} scenarios passed", scenarios.len());
}

fn run_child_mode(lock_dir: &Path) -> ! {
    // Announce readiness so the parent only opens the barrier once every child
    // is parked here. A child that is still starting would otherwise observe
    // the winner's released lock and acquire it too.
    let ready_path = lock_dir.join(format!("{READY_FILE_PREFIX}{}", std::process::id()));
    let _ = fs::write(&ready_path, b"ready");

    let go = lock_dir.join(GO_FILE_NAME);
    let deadline = Instant::now() + BARRIER_DEADLINE;
    while !go.exists() && Instant::now() < deadline {
        std::thread::sleep(POLL_INTERVAL);
    }

    let acquired = acquire_cli_task_lock(lock_dir, false, "child", "env");
    println!("{}", if acquired { "acquired" } else { "busy" });
    let _ = std::io::stdout().flush();
    if acquired {
        std::thread::sleep(CHILD_HOLD_TIME);
        release_cli_task_lock(lock_dir);
    }
    std::process::exit(0)
}

/// Owns a spawned helper and guarantees it is killed and reaped on drop, so a
/// failing assertion never leaves a process behind.
struct HelperProcess {
    child: Option<Child>,
    label: &'static str,
}

struct ChildOutcome {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

impl HelperProcess {
    fn spawn(label: &'static str, mut command: Command) -> Result<Self, String> {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = command
            .spawn()
            .map_err(|err| format!("{label}: spawn failed: {err}"))?;
        Ok(Self {
            child: Some(child),
            label,
        })
    }

    /// A long-lived process used only as a recorded live PID.
    fn spawn_live_sleep() -> Result<Self, String> {
        let mut command = Command::new("/bin/sleep");
        command.arg(LIVE_SLEEP_SECONDS);
        Self::spawn("sleep", command)
    }

    /// Re-executes this test binary in child mode for the cross-process race.
    fn spawn_lock_child(lock_dir: &Path) -> Result<Self, String> {
        let exe = std::env::current_exe().map_err(|err| format!("current_exe: {err}"))?;
        let mut command = Command::new(exe);
        command.env(CHILD_DIR_ENV, lock_dir);
        Self::spawn("lock-child", command)
    }

    fn spawn_crashing_bash() -> Result<Self, String> {
        let mut command = Command::new("/bin/bash");
        command.arg("-c").arg("kill -9 $$");
        Self::spawn("crash", command)
    }

    fn pid(&self) -> Result<i64, String> {
        let child = self
            .child
            .as_ref()
            .ok_or_else(|| format!("{}: already reaped", self.label))?;
        Ok(i64::from(child.id()))
    }

    /// Waits for exit with a hard deadline, then drains the captured pipes.
    fn wait_for_exit(&mut self, deadline: Instant) -> Result<ChildOutcome, String> {
        loop {
            let maybe_status = match self.child.as_mut() {
                Some(child) => child
                    .try_wait()
                    .map_err(|err| format!("{}: wait failed: {err}", self.label))?,
                None => return Err(format!("{}: already reaped", self.label)),
            };
            if let Some(status) = maybe_status {
                let mut stdout = String::new();
                let mut stderr = String::new();
                if let Some(child) = self.child.as_mut() {
                    if let Some(mut pipe) = child.stdout.take() {
                        let _ = pipe.read_to_string(&mut stdout);
                    }
                    if let Some(mut pipe) = child.stderr.take() {
                        let _ = pipe.read_to_string(&mut stderr);
                    }
                }
                self.child = None;
                return Ok(ChildOutcome {
                    status,
                    stdout,
                    stderr,
                });
            }
            if Instant::now() >= deadline {
                return Err(format!("{}: still running after deadline", self.label));
            }
            std::thread::sleep(POLL_INTERVAL);
        }
    }

    fn kill_and_reap(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for HelperProcess {
    fn drop(&mut self) {
        self.kill_and_reap();
    }
}

fn wait_until(deadline: Instant, mut predicate: impl FnMut() -> bool) -> bool {
    loop {
        if predicate() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

fn own_pid() -> i64 {
    i64::from(std::process::id())
}

fn write_lock(lock_dir: &Path, pid: i64, start_time: Option<u64>) -> Result<(), String> {
    write_task_lock(lock_dir, pid, start_time).map_err(|err| format!("write task.pid: {err}"))
}

fn write_meta(lock_dir: &Path, description: &str, env_name: &str) -> Result<(), String> {
    let meta = TaskMeta {
        description: description.to_string(),
        env_name: env_name.to_string(),
        target_env_name: env_name.to_string(),
        downloading_os_id: None,
        started_at: "2026-11-28T10:00:00".to_string(),
        reason: None,
    };
    write_task_meta(lock_dir, &meta).map_err(|err| format!("write task.meta: {err}"))
}

fn scenario_race() -> Result<(), String> {
    let lock_dir = TempDir::new("aibox-lock-race");
    let mut children = Vec::with_capacity(RACE_CHILD_COUNT);
    for _ in 0..RACE_CHILD_COUNT {
        children.push(HelperProcess::spawn_lock_child(lock_dir.path())?);
    }

    // Every child parks on the same barrier before it may acquire, so all eight
    // race on the flock instead of starting in a staggered order.
    let ready_deadline = Instant::now() + BARRIER_DEADLINE;
    let ready_count = || {
        fs::read_dir(lock_dir.path()).map_or(0, |entries| {
            entries
                .flatten()
                .filter(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with(READY_FILE_PREFIX)
                })
                .count()
        })
    };
    if !wait_until(ready_deadline, || ready_count() == RACE_CHILD_COUNT) {
        return Err(format!(
            "only {} of {RACE_CHILD_COUNT} children reached the barrier",
            ready_count()
        ));
    }
    fs::write(lock_dir.path().join(GO_FILE_NAME), b"go")
        .map_err(|err| format!("write barrier: {err}"))?;

    let deadline = Instant::now() + CHILD_DEADLINE;
    let mut acquired_count = 0usize;
    let mut busy_count = 0usize;
    for child in &mut children {
        let outcome = child.wait_for_exit(deadline)?;
        if !outcome.status.success() {
            return Err(format!(
                "child exited with {}: {}",
                outcome.status,
                outcome.stderr.trim()
            ));
        }
        match outcome.stdout.trim() {
            "acquired" => acquired_count += 1,
            "busy" => busy_count += 1,
            other => return Err(format!("unexpected child verdict {other:?}")),
        }
    }

    if acquired_count != 1 {
        return Err(format!(
            "expected exactly one winner, got {acquired_count} (busy: {busy_count})"
        ));
    }
    if busy_count != RACE_CHILD_COUNT - 1 {
        return Err(format!(
            "expected {} busy children, got {busy_count}",
            RACE_CHILD_COUNT - 1
        ));
    }
    // The winner released before exiting, so the directory must be free again.
    let after = is_task_lock_active(lock_dir.path(), false);
    if after.0 {
        return Err(format!(
            "lock still active after every child exited: {after:?}"
        ));
    }
    Ok(())
}

fn scenario_stale_pid() -> Result<(), String> {
    const DEAD_PID: i64 = 99_999_999;
    let lock_dir = TempDir::new("aibox-lock-stale");
    write_lock(lock_dir.path(), DEAD_PID, None)?;

    if is_task_lock_active(lock_dir.path(), false) != (false, 0) {
        return Err("task.pid pointing at a dead process was reported active".to_string());
    }
    // `busy = true` (the GUI's in-memory busy flag) skips the /proc check and
    // trusts task.pid blindly; pin that current behaviour.
    if is_task_lock_active(lock_dir.path(), true) != (true, DEAD_PID) {
        return Err("busy mode did not report the recorded pid".to_string());
    }
    if !acquire_cli_task_lock(lock_dir.path(), false, "Starting 'dev'", "dev") {
        return Err("stale lock was not reclaimed".to_string());
    }
    if is_task_lock_active(lock_dir.path(), false) != (true, own_pid()) {
        return Err("acquired lock does not record the current process".to_string());
    }
    release_cli_task_lock(lock_dir.path());
    Ok(())
}

fn scenario_pid_reuse() -> Result<(), String> {
    let lock_dir = TempDir::new("aibox-lock-pid-reuse");
    let this_pid = own_pid();
    // The PID is alive but its /proc start time does not match, which is what a
    // recycled PID looks like after a crash or reboot.
    write_lock(lock_dir.path(), this_pid, Some(0))?;

    if is_task_lock_active(lock_dir.path(), false) != (false, 0) {
        return Err("recycled pid with a different start time kept the lock".to_string());
    }
    if !acquire_cli_task_lock(lock_dir.path(), false, "Starting 'dev'", "dev") {
        return Err("recycled pid lock was not reclaimed".to_string());
    }
    let lock = read_task_lock(lock_dir.path());
    if lock.pid != this_pid {
        return Err(format!("expected pid {this_pid}, got {}", lock.pid));
    }
    if lock.start_time != read_process_start_time(this_pid) {
        return Err(format!(
            "reclaimed lock did not record the real start time: {:?}",
            lock.start_time
        ));
    }
    release_cli_task_lock(lock_dir.path());
    Ok(())
}

fn scenario_live_pid() -> Result<(), String> {
    let lock_dir = TempDir::new("aibox-lock-live");
    let mut sleeper = HelperProcess::spawn_live_sleep()?;
    let sleeper_pid = sleeper.pid()?;
    write_lock(
        lock_dir.path(),
        sleeper_pid,
        read_process_start_time(sleeper_pid),
    )?;

    let active = is_task_lock_active(lock_dir.path(), false);
    if active != (true, sleeper_pid) {
        return Err(format!("live lock was not active: {active:?}"));
    }

    sleeper.kill_and_reap();
    let deadline = Instant::now() + STATE_DEADLINE;
    if !wait_until(deadline, || !is_task_lock_active(lock_dir.path(), false).0) {
        return Err("lock stayed active after the recorded process was reaped".to_string());
    }
    let stale = is_task_lock_active(lock_dir.path(), false);
    if stale != (false, 0) {
        return Err(format!(
            "killed process did not leave a stale lock: {stale:?}"
        ));
    }
    Ok(())
}

fn scenario_reattach() -> Result<(), String> {
    let lock_dir = TempDir::new("aibox-lock-reattach");
    let mut sleeper = HelperProcess::spawn_live_sleep()?;
    let sleeper_pid = sleeper.pid()?;
    write_lock(
        lock_dir.path(),
        sleeper_pid,
        read_process_start_time(sleeper_pid),
    )?;
    write_meta(lock_dir.path(), "Creating 'dev'", "dev")?;
    fs::write(task_log_path(lock_dir.path()), "@@STAGE:40:Launching...\n")
        .map_err(|err| format!("write task.log: {err}"))?;

    let active = is_task_lock_active(lock_dir.path(), false);
    if active != (true, sleeper_pid) {
        return Err(format!("reattach saw an inactive lock: {active:?}"));
    }
    if read_task_meta(lock_dir.path())
        .map(|meta| meta.env_name)
        .as_deref()
        != Some("dev")
    {
        return Err("reattach could not read task.meta".to_string());
    }

    match evaluate_attach_existing_task(lock_dir.path(), &[], 50) {
        AttachOutcome::StillRunning {
            description,
            env_name,
            ..
        } => {
            if env_name != "dev" || description != "Creating 'dev'" {
                return Err(format!(
                    "reattach restored the wrong task: env {env_name:?}, description {description:?}"
                ));
            }
        }
        other => return Err(format!("reattach did not resume the live task: {other:?}")),
    }

    sleeper.kill_and_reap();
    let deadline = Instant::now() + STATE_DEADLINE;
    if !wait_until(deadline, || !is_task_lock_active(lock_dir.path(), false).0) {
        return Err("reattached task stayed active after the process died".to_string());
    }
    let stale = is_task_lock_active(lock_dir.path(), false);
    if stale != (false, 0) {
        return Err(format!("reattach kept a dead pid: {stale:?}"));
    }
    Ok(())
}

fn process_state(pid: i64) -> Option<char> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after_comm = stat.rsplit_once(')')?.1;
    after_comm.split_whitespace().next()?.chars().next()
}

fn scenario_detached_launch_reattach() -> Result<(), String> {
    let lock_dir = TempDir::new("aibox-lock-detached");
    let launch = prepare_shell_task(&PrepareShellTaskParams {
        state_dir: lock_dir.path(),
        description: "Creating 'dev'",
        script: "echo '@@STAGE:40:Launching...'\nsleep 1.5\necho '@@STAGE:100:Ready!'",
        created_env_name: "dev",
        target_env_name: "dev",
        downloading_os_id: "",
        reason: "",
    })?;
    let expected =
        build_detached_launch_command(&task_script_path(lock_dir.path()), lock_dir.path());
    if launch != expected {
        return Err(format!(
            "prepare_shell_task launch command differs from build_detached_launch_command:\n{launch}\n{expected}"
        ));
    }

    // Shadow notify-send so the wrapper cannot raise a real desktop notification
    // while every other tool still resolves normally.
    let stub_dir = lock_dir.path().join("stub-bin");
    fs::create_dir_all(&stub_dir).map_err(|err| format!("create stub dir: {err}"))?;
    let notify_stub = stub_dir.join("notify-send");
    fs::write(&notify_stub, "#!/bin/sh\nexit 1\n").map_err(|err| format!("write stub: {err}"))?;
    fs::set_permissions(&notify_stub, fs::Permissions::from_mode(0o755))
        .map_err(|err| format!("chmod stub: {err}"))?;
    let path_env = format!(
        "{}:{}",
        stub_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );

    let output = Command::new("/bin/bash")
        .arg("-c")
        .arg(&launch)
        .env("PATH", &path_env)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("run detached launch: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "detached launch command failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }

    let deadline = Instant::now() + STATE_DEADLINE;
    if !wait_until(deadline, || task_pid_path(lock_dir.path()).exists()) {
        return Err("detached launch did not write task.pid".to_string());
    }
    let lock = read_task_lock(lock_dir.path());
    if lock.pid <= 0 {
        return Err("task.pid does not contain a pid".to_string());
    }
    let start_time = read_process_start_time(lock.pid);
    if start_time.is_none() || lock.start_time != start_time {
        return Err(format!(
            "task.pid does not match /proc start time: {lock:?} vs {start_time:?}"
        ));
    }
    if is_task_lock_active(lock_dir.path(), false) != (true, lock.pid) {
        return Err("detached task was not reported active".to_string());
    }

    match evaluate_attach_existing_task(lock_dir.path(), &[], 50) {
        AttachOutcome::StillRunning {
            description,
            env_name,
            ..
        } => {
            if description != "Creating 'dev'" || env_name != "dev" {
                return Err(format!(
                    "detached reattach restored the wrong task: {description:?} / {env_name:?}"
                ));
            }
        }
        other => return Err(format!("detached task did not resume: {other:?}")),
    }

    if !wait_until(deadline, || {
        fs::read_to_string(task_log_path(lock_dir.path()))
            .map(|log| log.contains("@@EXIT:0"))
            .unwrap_or(false)
    }) {
        return Err("detached task never wrote its exit marker".to_string());
    }
    if !wait_until(deadline, || !is_task_lock_active(lock_dir.path(), false).0) {
        return Err("detached task stayed active after exiting".to_string());
    }

    match evaluate_attach_existing_task(lock_dir.path(), &[], 50) {
        AttachOutcome::Finished {
            env_name,
            exit_code,
            has_exit_code,
            ..
        } => {
            if env_name != "dev" || exit_code != 0 || !has_exit_code {
                return Err(format!(
                    "finished reattach reported env {env_name:?}, exit {exit_code}, has_exit {has_exit_code}"
                ));
            }
        }
        other => return Err(format!("finished task did not attach: {other:?}")),
    }
    if task_pid_path(lock_dir.path()).exists() || task_meta_path(lock_dir.path()).exists() {
        return Err("finished reattach kept task.pid/task.meta".to_string());
    }
    Ok(())
}

fn scenario_zombie_pid() -> Result<(), String> {
    let lock_dir = TempDir::new("aibox-lock-zombie");
    let mut crasher = HelperProcess::spawn_crashing_bash()?;
    let crash_pid = crasher.pid()?;

    // Poll /proc without wait()/try_wait(): the child must stay an unreaped
    // zombie so the lock check sees exactly the crash window.
    let deadline = Instant::now() + STATE_DEADLINE;
    if !wait_until(deadline, || process_state(crash_pid) == Some('Z')) {
        return Err(format!(
            "child {crash_pid} never became a zombie (state {:?})",
            process_state(crash_pid)
        ));
    }
    write_lock(
        lock_dir.path(),
        crash_pid,
        read_process_start_time(crash_pid),
    )?;
    let stale = is_task_lock_active(lock_dir.path(), false);
    if stale != (false, 0) {
        return Err(format!(
            "unreaped zombie pid kept the task lock active: {stale:?}"
        ));
    }

    let outcome = crasher.wait_for_exit(Instant::now() + CHILD_DEADLINE)?;
    if outcome.status.signal() != Some(libc::SIGKILL) {
        return Err(format!(
            "expected the child to die from SIGKILL, got {}",
            outcome.status
        ));
    }
    if !acquire_cli_task_lock(lock_dir.path(), false, "Starting 'dev'", "dev") {
        return Err("lock left by the zombie could not be recovered".to_string());
    }
    release_cli_task_lock(lock_dir.path());
    Ok(())
}

fn scenario_crash() -> Result<(), String> {
    let lock_dir = TempDir::new("aibox-lock-crash");
    let mut crasher = HelperProcess::spawn_crashing_bash()?;
    let crash_pid = crasher.pid()?;

    // Read the start time while the corpse is still a zombie: /proc/<pid>/stat
    // stays readable until the parent reaps it, matching how a detached task
    // records its pid.
    let deadline = Instant::now() + STATE_DEADLINE;
    if !wait_until(deadline, || read_process_start_time(crash_pid).is_some()) {
        return Err("could not read the crashing process start time".to_string());
    }
    write_lock(
        lock_dir.path(),
        crash_pid,
        read_process_start_time(crash_pid),
    )?;

    let outcome = crasher.wait_for_exit(Instant::now() + CHILD_DEADLINE)?;
    if outcome.status.success() {
        return Err("crash child exited successfully instead of dying".to_string());
    }
    if outcome.status.signal() != Some(libc::SIGKILL) {
        return Err(format!(
            "expected the child to die from SIGKILL, got {}",
            outcome.status
        ));
    }

    let stale = is_task_lock_active(lock_dir.path(), false);
    if stale != (false, 0) {
        return Err(format!("crashed task left an unusable lock: {stale:?}"));
    }
    if !acquire_cli_task_lock(lock_dir.path(), false, "Starting 'dev'", "dev") {
        return Err("lock left by the crash could not be recovered".to_string());
    }
    release_cli_task_lock(lock_dir.path());
    Ok(())
}

fn scenario_release() -> Result<(), String> {
    let lock_dir = TempDir::new("aibox-lock-release");

    // `release_cli_task_lock` does not verify the owner: a lock written for a
    // live foreign process is cleared anyway. Pin that behaviour.
    let mut sleeper = HelperProcess::spawn_live_sleep()?;
    let sleeper_pid = sleeper.pid()?;
    write_lock(
        lock_dir.path(),
        sleeper_pid,
        read_process_start_time(sleeper_pid),
    )?;
    write_meta(lock_dir.path(), "Foreign task", "foreign")?;
    if is_task_lock_active(lock_dir.path(), false) != (true, sleeper_pid) {
        return Err("foreign lock was not active before release".to_string());
    }
    release_cli_task_lock(lock_dir.path());
    if task_pid_path(lock_dir.path()).exists() || task_meta_path(lock_dir.path()).exists() {
        return Err("release kept the pid/meta files of another owner".to_string());
    }
    sleeper.kill_and_reap();

    // Own acquire -> release removes the record files. `task.flock` stays on
    // disk on purpose: it is the anchor inode for the flock, and unlinking it
    // while another process may already hold an fd would let two processes lock
    // different inodes at once.
    if !acquire_cli_task_lock(lock_dir.path(), false, "Starting 'dev'", "dev") {
        return Err("own acquire failed".to_string());
    }
    if !task_pid_path(lock_dir.path()).exists() || !task_meta_path(lock_dir.path()).exists() {
        return Err("acquire did not write task.pid and task.meta".to_string());
    }
    release_cli_task_lock(lock_dir.path());
    if task_pid_path(lock_dir.path()).exists() {
        return Err("release kept task.pid".to_string());
    }
    if task_meta_path(lock_dir.path()).exists() {
        return Err("release kept task.meta".to_string());
    }
    if !lock_dir.path().join(FLOCK_FILE_NAME).exists() {
        return Err("release removed the task.flock anchor".to_string());
    }
    if is_task_lock_active(lock_dir.path(), false).0 {
        return Err("release left the lock active".to_string());
    }
    Ok(())
}
