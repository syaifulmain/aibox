//! Shared helpers for integration test binaries.
//!
//! Each binary compiles its own copy of this module, so helpers a given binary
//! does not use must not warn.
#![allow(dead_code)]

use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

static ENV_LOCK: Mutex<()> = Mutex::new(());
static TEMP_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

pub fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("golden")
}

/// Serializes golden tests that mutate process-wide environment variables and
/// restores `HOME`, `XDG_CONFIG_HOME`, and `AIBOX_LOCATION_FILE` on drop.
pub struct GoldenEnvGuard {
    _lock: MutexGuard<'static, ()>,
    old_home: Option<OsString>,
    old_xdg: Option<OsString>,
    old_loc: Option<OsString>,
    old_tz: Option<OsString>,
}

impl GoldenEnvGuard {
    pub fn acquire() -> Self {
        let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let old_home = env::var_os("HOME");
        let old_xdg = env::var_os("XDG_CONFIG_HOME");
        let old_loc = env::var_os("AIBOX_LOCATION_FILE");
        let old_tz = env::var_os("TZ");
        env::set_var("HOME", "/tmp/aibox-golden-home");
        let _ = fs::create_dir_all("/tmp/aibox-golden-home");
        env::remove_var("XDG_CONFIG_HOME");
        env::remove_var("AIBOX_LOCATION_FILE");
        env::set_var("TZ", "UTC-7");
        Self {
            _lock: lock,
            old_home,
            old_xdg,
            old_loc,
            old_tz,
        }
    }
}

impl Drop for GoldenEnvGuard {
    fn drop(&mut self) {
        if let Some(v) = &self.old_home {
            env::set_var("HOME", v);
        } else {
            env::remove_var("HOME");
        }
        if let Some(v) = &self.old_xdg {
            env::set_var("XDG_CONFIG_HOME", v);
        } else {
            env::remove_var("XDG_CONFIG_HOME");
        }
        if let Some(v) = &self.old_loc {
            env::set_var("AIBOX_LOCATION_FILE", v);
        } else {
            env::remove_var("AIBOX_LOCATION_FILE");
        }
        if let Some(v) = &self.old_tz {
            env::set_var("TZ", v);
        } else {
            env::remove_var("TZ");
        }
    }
}

/// Per-test scratch directory that removes itself on drop.
pub struct TempDir(PathBuf);

impl TempDir {
    /// Names the directory with PID, timestamp, and a process-wide counter so
    /// parallel test threads and repeated runs never collide.
    pub fn new(prefix: &str) -> Self {
        let path = unique_path(&env::temp_dir(), prefix);
        fs::create_dir_all(&path)
            .unwrap_or_else(|e| panic!("failed to create {}: {e}", path.display()));
        Self(path)
    }

    /// Prefers `/dev/shm` (tmpfs) for filesystem-heavy tests, but honors an
    /// explicit `TMPDIR` so callers can select an exec-capable mount; some
    /// containers mount `/dev/shm` with `noexec`, which breaks stub binaries.
    pub fn new_preferred(prefix: &str) -> Self {
        if env::var_os("TMPDIR").is_some() {
            return Self::new(prefix);
        }
        let shm = Path::new("/dev/shm");
        if shm.is_dir() {
            let path = unique_path(shm, prefix);
            if fs::create_dir_all(&path).is_ok() {
                return Self(path);
            }
        }
        Self::new(prefix)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

fn unique_path(base: &Path, prefix: &str) -> PathBuf {
    let counter = TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    base.join(format!(
        "aibox-test-{prefix}-{}-{nanos}-{counter}",
        std::process::id()
    ))
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Sets the modification time of an existing file without external tools.
pub fn set_mtime(path: &Path, modified: SystemTime) {
    let file = fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap_or_else(|e| panic!("open {} to set mtime: {e}", path.display()));
    file.set_times(fs::FileTimes::new().set_modified(modified))
        .unwrap_or_else(|e| panic!("set mtime on {}: {e}", path.display()));
}

/// Decodes a NUL-separated byte blob, as written by the fake `incus` stubs.
pub fn nul_separated_argv(bytes: &[u8]) -> Vec<String> {
    bytes
        .split(|&b| b == 0)
        .filter(|part| !part.is_empty())
        .map(|part| String::from_utf8_lossy(part).into_owned())
        .collect()
}

/// Answers nextest's custom-harness discovery protocol for a binary that runs
/// as a single unit.
///
/// nextest learns tests from `--list --format terse` and then runs one test
/// with `<name> --nocapture --exact`. Returns `true` after printing the single
/// `<name>: test` line, so the caller's `main` returns without running work;
/// any other invocation returns `false` and runs the real scenarios.
pub fn nextest_list_only(name: &str) -> bool {
    let args: Vec<String> = env::args().skip(1).collect();
    if !args.iter().any(|arg| arg == "--list") {
        return false;
    }
    if !args.iter().any(|arg| arg == "--ignored") {
        println!("{name}: test");
    }
    true
}

pub fn replay_jsonl<F>(module: &str, mut eval: F)
where
    F: FnMut(&str, &str, &Value) -> Value,
{
    let path = golden_dir().join(format!("{module}.jsonl"));
    let contents = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    // Set AIBOX_UPDATE_GOLDEN=1 to rewrite only the rows whose output changed.
    // Always re-run the suite without it afterwards to verify the new fixtures.
    let update = env::var_os("AIBOX_UPDATE_GOLDEN").is_some_and(|v| !v.is_empty());
    let mut rewritten: Vec<String> = Vec::new();
    let mut changed = false;

    for (idx, line) in contents.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let mut row: Value = serde_json::from_str(line)
            .unwrap_or_else(|e| panic!("{}:{}: invalid JSON: {e}", path.display(), idx + 1));
        let fn_name = row["fn"].as_str().expect("missing fn").to_string();
        let case = row["case"].as_str().unwrap_or("").to_string();
        let mut actual = eval(&fn_name, &case, &row["args"]);
        if fn_name == "Backend::buildStaleReport" {
            if let Some(ts) = actual.get("generatedAt").and_then(Value::as_str) {
                assert_eq!(ts.len(), 19, "unexpected generatedAt format: {ts}");
            }
            if let Some(obj) = actual.as_object_mut() {
                obj.insert("generatedAt".to_string(), json!("<NOW>"));
            }
        }
        if update && actual != row["out"] {
            row["out"] = actual;
            rewritten.push(
                serde_json::to_string(&row)
                    .unwrap_or_else(|e| panic!("failed to serialize {}: {e}", path.display())),
            );
            changed = true;
            continue;
        }
        assert_eq!(
            actual,
            row["out"],
            "{}:{}: mismatch for {fn_name} ({case})",
            path.display(),
            idx + 1
        );
        rewritten.push(line.to_string());
    }

    if changed {
        fs::write(&path, format!("{}\n", rewritten.join("\n")))
            .unwrap_or_else(|e| panic!("failed to write {}: {e}", path.display()));
        panic!(
            "{}: golden fixtures updated; re-run without AIBOX_UPDATE_GOLDEN",
            path.display()
        );
    }
}
