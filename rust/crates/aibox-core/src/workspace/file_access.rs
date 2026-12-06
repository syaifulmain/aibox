use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::net::TcpListener;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::util::names::sanitize_name;
use crate::util::paths::atomic_write;
use crate::util::shell::shell_quote;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileAccessState {
    pub name: String,
    pub pid: i64,
    pub port: i32,
    pub started_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileAccessEnvInput {
    pub name: String,
    pub running: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileAccessEnvOutput {
    pub active: bool,
    pub port: i32,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingFileAccessKill {
    pub pid: i64,
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApplyFileAccessResult {
    pub envs: Vec<FileAccessEnvOutput>,
    pub pending_kills: Vec<PendingFileAccessKill>,
}

pub fn file_access_dir_path(state_dir: &str) -> String {
    format!("{state_dir}/file-access")
}

pub fn file_access_state_path(state_dir: &str, name: &str) -> String {
    format!(
        "{}/{}.json",
        file_access_dir_path(state_dir),
        sanitize_name(name)
    )
}

pub fn file_access_log_path(state_dir: &str, name: &str) -> String {
    format!(
        "{}/{}.log",
        file_access_dir_path(state_dir),
        sanitize_name(name)
    )
}

pub fn load_file_access_state(state_dir: &str, name: &str) -> Option<FileAccessState> {
    let path = file_access_state_path(state_dir, name);
    load_file_access_state_from_file(Path::new(&path))
}

fn load_file_access_state_from_file(path: &Path) -> Option<FileAccessState> {
    let bytes = fs::read(path).ok()?;
    let val: Value = serde_json::from_slice(&bytes).ok()?;
    let obj = val.as_object()?;
    Some(FileAccessState {
        name: obj
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        pid: obj.get("pid").and_then(Value::as_i64).unwrap_or(0),
        port: obj.get("port").and_then(Value::as_i64).unwrap_or(0) as i32,
        started_at: obj
            .get("startedAt")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    })
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

pub fn file_access_process_alive(pid: i64, name: &str) -> bool {
    if pid <= 0 || name.is_empty() {
        return false;
    }
    if unsafe { libc::kill(pid as libc::pid_t, 0) } != 0 {
        return false;
    }

    // Guard against PID reuse: only trust processes that still look like the
    // `incus file mount <name> ...` listener we started.
    let cmdline_path = format!("/proc/{pid}/cmdline");
    let Ok(bytes) = fs::read(cmdline_path) else {
        return false;
    };
    let name_bytes = name.as_bytes();
    let mut has_file = false;
    let mut has_mount = false;
    let mut has_name = false;
    for arg in bytes.split(|&b| b == 0) {
        if arg == b"file" {
            has_file = true;
        } else if arg == b"mount" {
            has_mount = true;
        } else if arg == name_bytes {
            has_name = true;
        } else if contains_bytes(arg, b"incus file mount") && contains_bytes(arg, name_bytes) {
            // The detached `/bin/sh -c 'exec incus file mount ...'` wrapper is
            // still alive for a few milliseconds before exec replaces it.
            has_file = true;
            has_mount = true;
            has_name = true;
        }
    }
    has_file && has_mount && has_name
}

pub fn kill_file_access_if_alive(pid: i64, name: &str, signal: i32) {
    if file_access_process_alive(pid, name) {
        unsafe {
            libc::kill(pid as libc::pid_t, signal as libc::c_int);
        }
    }
}

/// Sends SIGTERM to the listener if alive, removes its state and log files,
/// and returns `Some(pid)` when a follow-up SIGKILL check should be scheduled.
pub fn stop_file_access_process(state_dir: &str, name: &str) -> Option<i64> {
    if name.is_empty() {
        return None;
    }
    let state = load_file_access_state(state_dir, name);
    let pid = state.map(|s| s.pid).unwrap_or(0);
    let killed_pid = if file_access_process_alive(pid, name) {
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGTERM);
        }
        Some(pid)
    } else {
        None
    };
    let _ = fs::remove_file(file_access_state_path(state_dir, name));
    let _ = fs::remove_file(file_access_log_path(state_dir, name));
    killed_pid
}

pub fn apply_file_access_state(
    state_dir: &str,
    envs: &[FileAccessEnvInput],
) -> ApplyFileAccessResult {
    let dir = file_access_dir_path(state_dir);
    let mut disk_entries: HashMap<String, PathBuf> = HashMap::new();
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("json") && path.is_file() {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    disk_entries.insert(stem.to_string(), path);
                }
            }
        }
    }

    if disk_entries.is_empty() {
        return ApplyFileAccessResult {
            envs: vec![
                FileAccessEnvOutput {
                    active: false,
                    port: 0,
                    url: String::new(),
                };
                envs.len()
            ],
            pending_kills: Vec::new(),
        };
    }

    let mut result = ApplyFileAccessResult::default();
    result.envs.reserve(envs.len());

    for env in envs {
        if env.name.is_empty() {
            result.envs.push(FileAccessEnvOutput {
                active: false,
                port: 0,
                url: String::new(),
            });
            continue;
        }
        let sanitized = sanitize_name(&env.name);
        let state = disk_entries
            .remove(&sanitized)
            .and_then(|path| load_file_access_state_from_file(&path));
        let pid = state.as_ref().map(|s| s.pid).unwrap_or(0);
        let mut port = state.as_ref().map(|s| s.port).unwrap_or(0);
        let mut active = file_access_process_alive(pid, &env.name);

        if !active && state.is_some() {
            let _ = fs::remove_file(file_access_state_path(state_dir, &env.name));
            let _ = fs::remove_file(file_access_log_path(state_dir, &env.name));
            port = 0;
        }
        if active && !env.running {
            if let Some(kpid) = stop_file_access_process(state_dir, &env.name) {
                result.pending_kills.push(PendingFileAccessKill {
                    pid: kpid,
                    name: env.name.clone(),
                });
            }
            active = false;
            port = 0;
        }

        result.envs.push(FileAccessEnvOutput {
            active,
            port: if active { port } else { 0 },
            url: if active {
                file_access_url(port)
            } else {
                String::new()
            },
        });
    }

    // Drop state files whose environment disappeared (deleted outside AIBox).
    for (base, path) in disk_entries {
        let state = load_file_access_state_from_file(&path);
        let state_name = state
            .as_ref()
            .map(|s| s.name.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&base)
            .to_string();
        let pid = state.as_ref().map(|s| s.pid).unwrap_or(0);
        if file_access_process_alive(pid, &state_name) {
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGTERM);
            }
            result.pending_kills.push(PendingFileAccessKill {
                pid,
                name: state_name.clone(),
            });
        }
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(file_access_log_path(state_dir, &state_name));
        let _ = fs::remove_file(path.with_extension("log"));
    }

    result
}

/// Adds the `fileAccessActive`/`fileAccessPort`/`fileAccessUrl` keys that the
/// GUI and CLI expose next to the persisted environment fields.
pub fn attach_file_access_fields(value: &mut Value, output: Option<&FileAccessEnvOutput>) {
    let Some(obj) = value.as_object_mut() else {
        return;
    };
    obj.insert(
        "fileAccessActive".to_string(),
        json!(output.map(|f| f.active).unwrap_or(false)),
    );
    obj.insert(
        "fileAccessPort".to_string(),
        json!(output.map(|f| f.port).unwrap_or(0)),
    );
    obj.insert(
        "fileAccessUrl".to_string(),
        json!(output.map(|f| f.url.as_str()).unwrap_or("")),
    );
}

/// File access view for one environment.
///
/// Legacy environments report their localhost SFTP listener. Environments with
/// the `home`/`root` layout report the host folder where their `/` is
/// bind-mounted, so the same card shows whether root access is on without a
/// listener or a URL.
pub fn file_access_output_for(
    is_home_layout: bool,
    workspace_path: &str,
    listener: Option<&FileAccessEnvOutput>,
    mountinfo: &str,
) -> FileAccessEnvOutput {
    if !is_home_layout {
        return listener.cloned().unwrap_or(FileAccessEnvOutput {
            active: false,
            port: 0,
            url: String::new(),
        });
    }
    let target =
        crate::workspace::root_mount::root_mount_target(workspace_path).unwrap_or_default();
    FileAccessEnvOutput {
        active: !target.is_empty() && crate::workspace::root_mount::is_mounted(mountinfo, &target),
        port: 0,
        url: target,
    }
}

pub fn file_access_url(port: i32) -> String {
    if !(1..=65535).contains(&port) {
        return String::new();
    }
    format!("sftp://root@127.0.0.1:{port}/")
}

pub fn choose_file_access_port<F>(
    reserved_ports: &HashSet<i32>,
    mut is_available: Option<F>,
    start_port: i32,
    max_port: i32,
) -> i32
where
    F: FnMut(i32) -> bool,
{
    for port in start_port..=max_port {
        if reserved_ports.contains(&port) {
            continue;
        }
        if let Some(ref mut check) = is_available {
            if !check(port) {
                continue;
            }
        }
        return port;
    }
    0
}

pub fn is_host_port_available(port: i32) -> bool {
    if !(1024..=65535).contains(&port) {
        return false;
    }
    TcpListener::bind(("127.0.0.1", port as u16)).is_ok()
}

pub fn is_local_tcp_port_listening(port: i32) -> bool {
    if !(1..=65535).contains(&port) {
        return false;
    }
    let Ok(content) = fs::read_to_string("/proc/net/tcp") else {
        return false;
    };
    let needle = format!("0100007F:{port:04X}");
    for line in content.lines() {
        let mut fields = line.split_whitespace();
        let _sl = fields.next();
        let Some(local_addr) = fields.next() else {
            continue;
        };
        let _rem_addr = fields.next();
        let Some(state) = fields.next() else {
            continue;
        };
        if local_addr.eq_ignore_ascii_case(&needle) && state == "0A" {
            return true;
        }
    }
    false
}

pub fn validate_enable_file_access(
    name: &str,
    busy: bool,
    env_found: bool,
    is_template: bool,
    running: bool,
) -> Result<(), String> {
    if name.is_empty() {
        return Err("Select an environment first.".to_string());
    }
    if busy {
        return Err(
            "Wait for the current operation to finish before changing root file access."
                .to_string(),
        );
    }
    if !env_found {
        return Err(format!("Environment '{name}' was not found."));
    }
    if is_template {
        return Err(
            "Templates cannot expose root files. Clone or unmark as template first.".to_string(),
        );
    }
    if !running {
        return Err(format!("Start '{name}' before enabling root file access."));
    }
    Ok(())
}

pub fn collect_reserved_file_access_ports(state_dir: &str) -> Vec<i32> {
    let dir = file_access_dir_path(state_dir);
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut ports = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") || !path.is_file() {
            continue;
        }
        if let Some(state) = load_file_access_state_from_file(&path) {
            if state.port > 0 {
                ports.push(state.port);
            }
        }
    }
    ports
}

pub fn build_file_access_mount_script(name: &str, port: i32, log_path: &str) -> String {
    let addr = format!("127.0.0.1:{port}");
    format!(
        "exec incus file mount {} --listen {} --no-auth > {} 2>&1",
        shell_quote(name),
        shell_quote(&addr),
        shell_quote(log_path)
    )
}

pub fn write_file_access_state(
    state_dir: &str,
    name: &str,
    pid: i64,
    port: i32,
    started_at_iso: &str,
) -> Result<(), String> {
    let state = json!({
        "name": name,
        "pid": pid,
        "port": port,
        "startedAt": started_at_iso,
    });
    let bytes = serde_json::to_vec(&state).map_err(|e| e.to_string())?;
    let path = file_access_state_path(state_dir, name);
    atomic_write(Path::new(&path), &bytes).map_err(String::from)
}

/// Maximum characters surfaced from a listener failure log. The detail ends up
/// in a GUI status message, so a runaway listener must not echo a multi-megabyte
/// line back into the interface.
pub const MAX_FAILURE_DETAIL_CHARS: usize = 240;

/// Only the tail of the log is read; earlier output cannot contribute to the
/// last non-empty line and must not be loaded into memory.
const FAILURE_DETAIL_TAIL_BYTES: u64 = 64 * 1024;

pub fn read_file_access_failure_detail(log_path: &str) -> String {
    if log_path.trim().is_empty() {
        return String::new();
    }
    let Ok(mut file) = fs::File::open(log_path) else {
        return String::new();
    };
    let Ok(len) = file.metadata().map(|m| m.len()) else {
        return String::new();
    };
    if len > FAILURE_DETAIL_TAIL_BYTES
        && file
            .seek(SeekFrom::End(-(FAILURE_DETAIL_TAIL_BYTES as i64)))
            .is_err()
    {
        return String::new();
    }
    let mut bytes = Vec::new();
    if file
        .take(FAILURE_DETAIL_TAIL_BYTES)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return String::new();
    }
    // The tail may start in the middle of a multi-byte character, so decode
    // lossily instead of dropping a useful failure line.
    let content = String::from_utf8_lossy(&bytes);
    let line = content
        .split(['\r', '\n'])
        .rfind(|s| !s.trim().is_empty())
        .map(str::trim)
        .unwrap_or_default();
    cap_failure_detail(line)
}

fn cap_failure_detail(line: &str) -> String {
    if line.len() <= MAX_FAILURE_DETAIL_CHARS {
        return line.to_string();
    }
    let mut end = MAX_FAILURE_DETAIL_CHARS;
    while end > 0 && !line.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &line[..end])
}

#[cfg(test)]
pub(crate) mod test_support {
    /// Retries a probe that binds ephemeral loopback ports. Another test or host
    /// process can be handed the same just-released ephemeral port between the
    /// drop and the follow-up check, so a single attempt is not deterministic.
    /// The probe itself keeps asserting the contract on every attempt.
    pub(crate) fn retry_ephemeral_port_probe<F: FnMut() -> bool>(attempts: usize, mut probe: F) {
        for _ in 0..attempts {
            if probe() {
                return;
            }
        }
        panic!("ephemeral port probe did not observe a free port after {attempts} attempts");
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::retry_ephemeral_port_probe;
    use super::*;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    struct TempDirGuard(PathBuf);
    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let path =
                std::env::temp_dir().join(format!("aibox-rust-file-access-{prefix}-{nanos}"));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn path(&self) -> &Path {
            &self.0
        }
        fn state_dir(&self) -> String {
            self.path().join("state").to_string_lossy().into_owned()
        }
    }
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn env_input(name: &str, running: bool) -> FileAccessEnvInput {
        FileAccessEnvInput {
            name: name.to_string(),
            running,
        }
    }

    /// `sh` keeps the listener argv visible in `/proc` while it waits on `sleep`.
    fn spawn_listener_stub() -> Child {
        let mut child = Command::new("sh")
            .args(["-c", "sleep 60; true", "file", "mount", "demo"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn listener stub");
        let pid = child.id() as i64;
        // A freshly forked child has an empty `/proc/<pid>/cmdline` until exec.
        for _ in 0..100 {
            if file_access_process_alive(pid, "demo") {
                return child;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = child.kill();
        let _ = child.wait();
        panic!("listener stub never exposed its argv");
    }

    #[test]
    fn home_layout_reports_the_bind_mounted_root_folder() {
        let workspace_path = "/home/user/aibox/workspaces/box/home";
        let mountinfo = "36 25 0:32 / /proc rw - proc proc rw\n\
                         4200 36 0:60 / /home/user/aibox/workspaces/box/root rw - /dev/sda1 btrfs rw\n";

        let mounted = file_access_output_for(true, workspace_path, None, mountinfo);
        assert!(mounted.active);
        assert_eq!(mounted.port, 0);
        assert_eq!(mounted.url, "/home/user/aibox/workspaces/box/root");

        let unmounted = file_access_output_for(
            true,
            workspace_path,
            None,
            "36 25 0:32 / /proc rw - proc proc rw\n",
        );
        assert!(!unmounted.active);
        assert_eq!(unmounted.url, "/home/user/aibox/workspaces/box/root");

        // Legacy environments ignore the mount table and keep the SFTP view.
        let legacy = file_access_output_for(false, workspace_path, None, mountinfo);
        assert!(!legacy.active);
        assert_eq!(legacy.url, "");
    }

    #[test]
    fn attach_file_access_fields_uses_gui_key_names() {
        let mut val = json!({ "name": "dev", "running": true });
        let output = FileAccessEnvOutput {
            active: true,
            port: 2222,
            url: "sftp://root@127.0.0.1:2222/".to_string(),
        };
        attach_file_access_fields(&mut val, Some(&output));
        assert_eq!(val["fileAccessActive"], json!(true));
        assert_eq!(val["fileAccessPort"], json!(2222));
        assert_eq!(val["fileAccessUrl"], json!("sftp://root@127.0.0.1:2222/"));
        assert!(val.get("fileAccessEnabled").is_none());

        let mut off = json!({ "name": "dev" });
        attach_file_access_fields(&mut off, None);
        assert_eq!(off["fileAccessActive"], json!(false));
        assert_eq!(off["fileAccessPort"], json!(0));
        assert_eq!(off["fileAccessUrl"], json!(""));
    }

    #[test]
    fn file_access_url_and_port_selection_match_qt_test() {
        assert_eq!(file_access_url(2222), "sftp://root@127.0.0.1:2222/");
        assert_eq!(file_access_url(0), "");
        assert_eq!(file_access_url(70000), "");

        let reserved: HashSet<i32> = [2222, 2223, 2224].into_iter().collect();
        let mut probes = 0;
        let port = choose_file_access_port(
            &reserved,
            Some(|candidate: i32| {
                probes += 1;
                candidate != 2225
            }),
            2222,
            2299,
        );
        assert_eq!(port, 2226);
        assert_eq!(probes, 2);

        assert_eq!(
            choose_file_access_port::<fn(i32) -> bool>(&HashSet::new(), None, 2222, 2224),
            2222
        );
        let all_reserved: HashSet<i32> = [2222, 2223, 2224].into_iter().collect();
        assert_eq!(
            choose_file_access_port::<fn(i32) -> bool>(&all_reserved, None, 2222, 2224),
            0
        );

        retry_ephemeral_port_probe(64, || {
            let blocker = TcpListener::bind(("127.0.0.1", 0)).expect("bind ephemeral");
            let busy_port = blocker.local_addr().unwrap().port() as i32;
            let chosen = choose_file_access_port(
                &HashSet::new(),
                Some(is_host_port_available),
                busy_port,
                busy_port + 50,
            );
            assert!(chosen > busy_port);
            let chosen_was_available = is_host_port_available(chosen);
            drop(blocker);
            chosen_was_available && is_host_port_available(busy_port)
        });
    }

    #[test]
    fn validate_enable_file_access_checks_preconditions() {
        assert!(validate_enable_file_access("", false, false, false, false).is_err());
        assert!(validate_enable_file_access("box", true, true, false, true).is_err());
        assert!(validate_enable_file_access("missing-box", false, false, false, false).is_err());
        assert!(validate_enable_file_access("tpl", false, true, true, true).is_err());
        assert!(validate_enable_file_access("stopped", false, true, false, false).is_err());
        assert!(validate_enable_file_access("running", false, true, false, true).is_ok());
    }

    #[test]
    fn file_access_state_files_roundtrip_and_prune() {
        let dir = TempDirGuard::new("state");
        let state = dir.state_dir();
        let started_at = "2026-11-29T00:00:00Z";
        write_file_access_state(&state, "demo", 4321, 2222, started_at).unwrap();
        assert_eq!(
            load_file_access_state(&state, "demo").unwrap(),
            FileAccessState {
                name: "demo".to_string(),
                pid: 4321,
                port: 2222,
                started_at: started_at.to_string(),
            }
        );
        assert_eq!(file_access_dir_path(&state), format!("{state}/file-access"));
        assert!(file_access_state_path(&state, "Dev Box!").ends_with("/file-access/dev-box.json"));
        assert!(file_access_log_path(&state, "Dev Box!").ends_with("/file-access/dev-box.log"));

        let absent = dir
            .path()
            .join("absent-state")
            .to_string_lossy()
            .into_owned();
        assert!(load_file_access_state(&absent, "demo").is_none());
        assert!(load_file_access_state(&state, "never-written").is_none());

        fs::create_dir_all(file_access_dir_path(&state)).unwrap();
        let broken = PathBuf::from(file_access_state_path(&state, "broken"));
        fs::write(&broken, "{not json").unwrap();
        assert!(load_file_access_state(&state, "broken").is_none());

        let pruned = apply_file_access_state(&state, &[]);
        assert!(pruned.envs.is_empty());
        assert!(pruned.pending_kills.is_empty());
        assert!(!Path::new(&file_access_state_path(&state, "demo")).exists());
        assert!(!broken.exists());
    }

    #[test]
    fn file_access_process_detection_and_failure_log() {
        let dir = TempDirGuard::new("process");
        let started_at = "2026-11-29T00:00:00Z";
        assert!(!file_access_process_alive(0, "demo"));
        assert!(!file_access_process_alive(-1, "demo"));
        assert!(!file_access_process_alive(9_999_999, "demo"));

        let mut listener = spawn_listener_stub();
        let pid = listener.id() as i64;
        assert!(file_access_process_alive(pid, "demo"));
        assert!(!file_access_process_alive(pid, ""));
        assert!(!file_access_process_alive(pid, "other"));

        let state = dir.state_dir();
        write_file_access_state(&state, "demo", pid, 2222, started_at).unwrap();
        let log = PathBuf::from(file_access_log_path(&state, "demo"));
        fs::write(&log, "listener started\n").unwrap();
        assert_eq!(stop_file_access_process(&state, "demo"), Some(pid));
        assert!(!Path::new(&file_access_state_path(&state, "demo")).exists());
        assert!(!log.exists());
        let _ = listener.kill();
        let _ = listener.wait();

        let empty_state = dir
            .path()
            .join("empty-state")
            .to_string_lossy()
            .into_owned();
        let empty = apply_file_access_state(
            &empty_state,
            &[env_input("demo", true), env_input("", true)],
        );
        assert_eq!(empty.envs.len(), 2);
        for env in &empty.envs {
            assert!(!env.active);
            assert_eq!(env.port, 0);
            assert!(env.url.is_empty());
        }
        assert!(empty.pending_kills.is_empty());

        let dead_state = dir.path().join("dead-state").to_string_lossy().into_owned();
        write_file_access_state(&dead_state, "dead", 9_999_999, 2233, started_at).unwrap();
        let dead_log = PathBuf::from(file_access_log_path(&dead_state, "dead"));
        fs::write(&dead_log, "listener died\n").unwrap();
        let stale =
            apply_file_access_state(&dead_state, &[env_input("", true), env_input("dead", true)]);
        assert!(!stale.envs[0].active);
        assert!(!stale.envs[1].active);
        assert!(stale.pending_kills.is_empty());
        assert!(!Path::new(&file_access_state_path(&dead_state, "dead")).exists());
        assert!(!dead_log.exists());

        let stop_state = dir.path().join("stop-state").to_string_lossy().into_owned();
        let mut stopped_listener = spawn_listener_stub();
        let stopped_pid = stopped_listener.id() as i64;
        write_file_access_state(&stop_state, "demo", stopped_pid, 2244, started_at).unwrap();
        fs::write(file_access_log_path(&stop_state, "demo"), "listener up\n").unwrap();
        let stopped = apply_file_access_state(&stop_state, &[env_input("demo", false)]);
        assert_eq!(stopped.envs.len(), 1);
        assert!(!stopped.envs[0].active);
        assert_eq!(stopped.envs[0].port, 0);
        assert!(stopped.envs[0].url.is_empty());
        assert_eq!(
            stopped.pending_kills,
            vec![PendingFileAccessKill {
                pid: stopped_pid,
                name: "demo".to_string(),
            }]
        );
        assert!(!Path::new(&file_access_state_path(&stop_state, "demo")).exists());
        let _ = stopped_listener.kill();
        let _ = stopped_listener.wait();

        let orphan_state = dir
            .path()
            .join("orphan-state")
            .to_string_lossy()
            .into_owned();
        let mut orphan_listener = spawn_listener_stub();
        let orphan_pid = orphan_listener.id() as i64;
        write_file_access_state(&orphan_state, "demo", orphan_pid, 2255, started_at).unwrap();
        let orphan = apply_file_access_state(&orphan_state, &[env_input("other", true)]);
        assert_eq!(
            orphan.pending_kills,
            vec![PendingFileAccessKill {
                pid: orphan_pid,
                name: "demo".to_string(),
            }]
        );
        assert!(!Path::new(&file_access_state_path(&orphan_state, "demo")).exists());
        let _ = orphan_listener.kill();
        let _ = orphan_listener.wait();

        let failure_log = dir.path().join("failure.log");
        let failure_path = failure_log.to_str().unwrap();
        assert_eq!(read_file_access_failure_detail(""), "");
        assert_eq!(
            read_file_access_failure_detail(dir.path().join("missing.log").to_str().unwrap()),
            ""
        );
        fs::write(&failure_log, "first\nlast non-empty\n\n   \n").unwrap();
        assert_eq!(
            read_file_access_failure_detail(failure_path),
            "last non-empty"
        );
        fs::write(&failure_log, "x".repeat(300)).unwrap();
        assert_eq!(
            read_file_access_failure_detail(failure_path),
            format!("{}...", "x".repeat(MAX_FAILURE_DETAIL_CHARS))
        );
        let large = format!(
            "HEAD_MARKER\n{}\nroot cause at the tail\n",
            "y".repeat(70 * 1024)
        );
        fs::write(&failure_log, &large).unwrap();
        assert_eq!(
            read_file_access_failure_detail(failure_path),
            "root cause at the tail"
        );
    }

    #[test]
    fn file_access_script_and_port_collection() {
        let dir = TempDirGuard::new("script");
        let state = dir.state_dir();
        let log = dir.path().join("listener log.log");
        let log_path = log.to_str().unwrap();
        let script = build_file_access_mount_script("demo", 2222, log_path);
        assert!(
            script.contains("exec incus file mount 'demo' --listen '127.0.0.1:2222' --no-auth >")
        );
        assert!(script.contains(&format!("> '{log_path}' 2>&1")));

        write_file_access_state(&state, "taken", 100, 2222, "2026-11-29T00:00:00Z").unwrap();
        write_file_access_state(&state, "zero", 101, 0, "2026-11-29T00:00:00Z").unwrap();
        let access_dir = PathBuf::from(file_access_dir_path(&state));
        fs::write(access_dir.join("notes.txt"), r#"{"port":9999}"#).unwrap();
        fs::create_dir_all(access_dir.join("directory.json")).unwrap();
        fs::write(access_dir.join("broken.json"), "not json").unwrap();
        assert_eq!(collect_reserved_file_access_ports(&state), vec![2222]);

        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port() as i32;
        assert!(is_local_tcp_port_listening(port));
        assert!(!is_local_tcp_port_listening(0));
        assert!(!is_local_tcp_port_listening(70000));
    }
}
