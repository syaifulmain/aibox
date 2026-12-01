//! Secret name validation and 0600-enforced JSON store IO.

use std::collections::{BTreeMap, HashSet};
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::secrets::error::SecretsError;
use crate::secrets::{zeroize_bytes, zeroize_string};
use crate::util::error::IoError;
use crate::util::json::to_json_indented;
use crate::util::paths::{atomic_write_with_mode, clean_path, xdg_config_dir};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Suffix of the anchor file that carries the exclusive store lock.
const STORE_LOCK_SUFFIX: &str = ".lock";
/// Delay between non-blocking lock attempts.
const STORE_LOCK_RETRY: Duration = Duration::from_millis(5);
/// Upper bound on waiting for another process to finish its read-modify-write.
const STORE_LOCK_TIMEOUT: Duration = Duration::from_secs(10);

/// Exclusive `flock` on `<store>.lock` around one read-modify-write cycle.
///
/// Without it, two `aibox` processes that save different secrets at the same
/// time both read the old file and the later rename silently drops the other
/// update. The anchor file is never unlinked (the same rule as `task.flock`):
/// removing it would let two processes lock different inodes and lose
/// mutual exclusion anyway.
pub(crate) struct SecretsStoreLock {
    file: Option<File>,
}

impl SecretsStoreLock {
    /// Takes the lock, retrying for up to [`STORE_LOCK_TIMEOUT`] before failing.
    pub(crate) fn acquire(file_path: &str) -> Result<Self, SecretsError> {
        let trimmed = file_path.trim();
        if trimmed.is_empty() {
            return Ok(Self { file: None });
        }

        let path = Path::new(trimmed);
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)
            .map_err(|e| IoError::new("create secrets directory", parent, e))?;

        let lock_path = PathBuf::from(format!("{trimmed}{STORE_LOCK_SUFFIX}"));
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&lock_path)
            .map_err(|e| IoError::new("open secrets lock", &lock_path, e))?;
        // An existing anchor may predate the mode fix or a permissive umask.
        let _ = file.set_permissions(fs::Permissions::from_mode(0o600));

        let started = SystemTime::now();
        loop {
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if rc == 0 {
                break;
            }
            let err = std::io::Error::last_os_error();
            if err.kind() != std::io::ErrorKind::WouldBlock {
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(IoError::new("lock", &lock_path, err).into());
            }
            let waited = SystemTime::now()
                .duration_since(started)
                .unwrap_or_default();
            if waited >= STORE_LOCK_TIMEOUT {
                return Err(IoError::new(
                    "lock",
                    &lock_path,
                    std::io::Error::new(
                        std::io::ErrorKind::WouldBlock,
                        "another process is still writing the secrets store",
                    ),
                )
                .into());
            }
            std::thread::sleep(STORE_LOCK_RETRY);
        }

        Ok(Self { file: Some(file) })
    }
}

impl Drop for SecretsStoreLock {
    fn drop(&mut self) {
        if let Some(file) = self.file.as_ref() {
            // Closing the descriptor also releases the lock; unlock first so a
            // long-lived caller never keeps the inode busy by accident.
            unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
        }
    }
}

pub(crate) fn unique_id128() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id() as u128;
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed) as u128;
    let mixed = nanos ^ (pid << 64) ^ (seq << 32);
    format!("{mixed:032x}")
}

/// Returns the default host path for the global secrets store (`~/.config/aibox/secrets.json`).
pub fn default_secrets_store_path() -> String {
    if let Ok(override_path) = std::env::var("AIBOX_SECRETS_PATH") {
        let trimmed = override_path.trim();
        if !trimmed.is_empty() {
            return clean_path(trimmed);
        }
    }
    let raw = xdg_config_dir().join("aibox/secrets.json");
    clean_path(&raw.to_string_lossy())
}

/// Returns true if `name` is safe to use as a per-environment secrets JSON filename.
pub fn is_safe_environment_file_name(name: &str) -> bool {
    if name.len() > 64 {
        return false;
    }
    let bytes = name.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Returns the `secrets.d` directory next to `secrets_path`, or empty if `secrets_path` is blank.
pub fn environment_secrets_dir_path(secrets_path: &str) -> String {
    let trimmed = secrets_path.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let abs = if Path::new(trimmed).is_absolute() {
        PathBuf::from(trimmed)
    } else {
        env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("/"))
            .join(trimmed)
    };
    let clean_file = clean_path(&abs.to_string_lossy());
    let parent = Path::new(&clean_file)
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "/".to_string());
    clean_path(&format!("{parent}/secrets.d"))
}

/// Returns the per-environment secrets store path (`<secrets.d>/<env>.json`), or empty if invalid.
pub fn environment_secrets_store_path(secrets_path: &str, env_name: &str) -> String {
    let clean_name = env_name.trim();
    let dir_path = environment_secrets_dir_path(secrets_path);
    if dir_path.is_empty() || !is_safe_environment_file_name(clean_name) {
        return String::new();
    }
    clean_path(&format!("{dir_path}/{clean_name}.json"))
}

/// Returns true if `name` matches `^[A-Z_][A-Z0-9_]*$`.
pub fn is_valid_secret_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    if !(first.is_ascii_uppercase() || first == b'_') {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|&b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

/// Parses a comma-separated list of secret names, keeping valid unique names in order.
pub fn parse_env_secret_names(raw_csv: &str) -> Vec<String> {
    let mut names = Vec::new();
    for part in raw_csv.split(',') {
        if part.is_empty() {
            continue;
        }
        let clean = part.trim();
        if is_valid_secret_name(clean) && !names.iter().any(|n| n == clean) {
            names.push(clean.to_string());
        }
    }
    names
}

#[derive(Debug, Clone, Default)]
pub(crate) struct SecretsDocument {
    pub pairs: Vec<(String, String)>,
    pub disabled: Vec<String>,
    pub hidden_in_environments: Vec<String>,
}

fn extract_name_list(doc: &Value, key: &str) -> Vec<String> {
    let Some(obj) = doc.as_object() else {
        return Vec::new();
    };
    let Some(arr) = obj.get(key).and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for val in arr {
        let Some(name) = val.as_str() else {
            continue;
        };
        if is_valid_secret_name(name) && !names.iter().any(|n| n == name) {
            names.push(name.to_string());
        }
    }
    names
}

fn read_and_parse_secrets_file(
    path: &Path,
    mut file: File,
) -> Result<SecretsDocument, SecretsError> {
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|e| IoError::new("read", path, e))?;
    let parse_result: Result<Value, _> = serde_json::from_slice(&bytes);
    zeroize_bytes(&mut bytes);
    let document = parse_result.map_err(|source| SecretsError::Parse {
        path: path.to_path_buf(),
        source,
    })?;

    let disabled = extract_name_list(&document, "disabled");
    let hidden_in_environments = extract_name_list(&document, "hiddenInInstances");

    let arr = if let Some(obj) = document.as_object() {
        obj.get("secrets").and_then(|v| v.as_array())
    } else {
        document.as_array()
    };

    let mut pairs = Vec::new();
    if let Some(arr) = arr {
        let mut seen = HashSet::new();
        for value in arr {
            let Some(obj) = value.as_object() else {
                continue;
            };
            let name = obj
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let secret_value = obj
                .get("value")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if !is_valid_secret_name(&name) || !seen.insert(name.clone()) {
                continue;
            }
            pairs.push((name, secret_value));
        }
    }

    Ok(SecretsDocument {
        pairs,
        disabled,
        hidden_in_environments,
    })
}

/// Single-pass loader returning pairs and name lists while enforcing `0600` permissions via `fstat`.
pub(crate) fn load_secrets_document(file_path: &str) -> Result<SecretsDocument, SecretsError> {
    if file_path.trim().is_empty() {
        return Ok(SecretsDocument::default());
    }

    let path = Path::new(file_path);
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(SecretsDocument::default());
        }
        Err(e) => return Err(IoError::new("open", path, e).into()),
    };

    let meta = file
        .metadata()
        .map_err(|e| IoError::new("inspect permissions on", path, e))?;
    let mode = meta.permissions().mode();
    if (mode & 0o077) != 0 {
        return Err(SecretsError::InsecurePermissions {
            path: path.to_path_buf(),
            mode: mode & 0o777,
        });
    }

    read_and_parse_secrets_file(path, file)
}

/// Restores `0600` on an existing store without reading its contents, so no
/// secret value is consumed while the file is group/world accessible.
pub(crate) fn repair_secrets_file_permissions(file_path: &str) -> Result<(), SecretsError> {
    let path = Path::new(file_path);
    let meta =
        fs::metadata(path).map_err(|err| IoError::new("inspect permissions on", path, err))?;
    if meta.permissions().mode() & 0o077 != 0 {
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .map_err(|err| IoError::new("repair permissions on", path, err))?;
    }
    Ok(())
}

/// Reads an existing secrets document when recovering from `InsecurePermissions` during `save_secret`.
pub(crate) fn load_secrets_document_for_permission_fix(
    file_path: &str,
) -> Result<SecretsDocument, SecretsError> {
    if file_path.trim().is_empty() {
        return Ok(SecretsDocument::default());
    }
    let path = Path::new(file_path);
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(SecretsDocument::default());
        }
        Err(e) => return Err(IoError::new("open", path, e).into()),
    };
    read_and_parse_secrets_file(path, file)
}

/// Loads `(name, value)` pairs from `file_path`, refusing group/world-accessible files.
pub fn load_secrets_store(file_path: &str) -> Result<Vec<(String, String)>, SecretsError> {
    load_secrets_document(file_path).map(|doc| doc.pairs)
}

/// Reads a named array of valid unique secret names (e.g. `"disabled"` or `"hiddenInInstances"`).
pub fn load_secret_name_list(file_path: &str, key: &str) -> Vec<String> {
    if key.trim().is_empty() || file_path.trim().is_empty() {
        return Vec::new();
    }
    let Ok(mut bytes) = fs::read(file_path) else {
        return Vec::new();
    };
    let parse_res = serde_json::from_slice::<Value>(&bytes);
    zeroize_bytes(&mut bytes);
    let Ok(doc) = parse_res else {
        return Vec::new();
    };
    extract_name_list(&doc, key)
}

/// Atomically writes `secrets` (plus optional `disabled` and `hiddenInInstances` lists)
/// to `file_path` with directory mode 0700 and file mode 0600.
pub fn save_secrets_store(
    file_path: &str,
    secrets: &[(String, String)],
    disabled_names: &[String],
    hidden_in_environments: &[String],
) -> Result<(), SecretsError> {
    let clean = clean_path(file_path.trim());
    if clean.is_empty() {
        return Err(SecretsError::InvalidPath);
    }

    let mut arr = Vec::new();
    let mut seen = HashSet::new();
    for (name, value) in secrets {
        if !is_valid_secret_name(name) {
            return Err(SecretsError::InvalidSecretName {
                name: name.to_string(),
            });
        }
        if !seen.insert(name.clone()) {
            continue;
        }
        arr.push(json!({
            "name": name,
            "value": value,
        }));
    }

    let abs_path = if Path::new(&clean).is_absolute() {
        PathBuf::from(&clean)
    } else {
        env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("/"))
            .join(&clean)
    };
    let dir_path = abs_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("/"));

    fs::create_dir_all(&dir_path)
        .map_err(|e| IoError::new("create secrets directory", &dir_path, e))?;
    fs::set_permissions(&dir_path, fs::Permissions::from_mode(0o700))
        .map_err(|e| IoError::new("set 0700 permissions on", &dir_path, e))?;

    let mut root = BTreeMap::new();
    root.insert("secrets", Value::Array(arr));

    let disabled_arr: Vec<Value> = {
        let mut out = Vec::new();
        let mut d_seen = HashSet::new();
        for name in disabled_names {
            if is_valid_secret_name(name) && d_seen.insert(name.clone()) {
                out.push(Value::String(name.clone()));
            }
        }
        out
    };
    if !disabled_arr.is_empty() {
        root.insert("disabled", Value::Array(disabled_arr));
    }

    let hidden_arr: Vec<Value> = {
        let mut out = Vec::new();
        let mut hidden_seen = HashSet::new();
        for name in hidden_in_environments {
            if is_valid_secret_name(name) && hidden_seen.insert(name.clone()) {
                out.push(Value::String(name.clone()));
            }
        }
        out
    };
    if !hidden_arr.is_empty() {
        root.insert("hiddenInInstances", Value::Array(hidden_arr));
    }

    let mut payload = to_json_indented(&root).map_err(SecretsError::Serialize)?;
    let write_result = atomic_write_with_mode(Path::new(&clean), payload.as_bytes(), Some(0o600));
    zeroize_string(&mut payload);
    write_result?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("aibox_store_{name}_{nanos}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("chmod");
    }

    #[test]
    fn store_lock_handles_empty_path_open_failure_and_contention() {
        let empty = SecretsStoreLock::acquire("").expect("empty path is a no-op");
        assert!(empty.file.is_none());
        drop(empty);

        let dir = temp_dir("lock");
        let lock_dir = dir.join("secrets.json.lock");
        fs::create_dir_all(&lock_dir).expect("lock directory");
        let err = match SecretsStoreLock::acquire(&dir.join("secrets.json").to_string_lossy()) {
            Ok(_) => panic!("a directory cannot serve as the lock file"),
            Err(err) => err,
        };
        assert!(matches!(err, SecretsError::Io(_)));

        let store = dir.join("valid.json").to_string_lossy().into_owned();
        let (acquired_tx, acquired_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let holder_path = store.clone();
        let holder = std::thread::spawn(move || {
            let guard = SecretsStoreLock::acquire(&holder_path).expect("hold lock");
            acquired_tx.send(()).expect("signal acquired");
            release_rx.recv().expect("wait for release");
            drop(guard);
        });
        acquired_rx.recv().expect("holder acquired the lock");

        let (done_tx, done_rx) = mpsc::channel::<()>();
        let waiter_path = store.clone();
        let waiter = std::thread::spawn(move || {
            let guard = SecretsStoreLock::acquire(&waiter_path).expect("waiter lock");
            drop(guard);
            done_tx.send(()).expect("signal done");
        });
        std::thread::sleep(Duration::from_millis(30));
        release_tx.send(()).expect("release holder");
        done_rx.recv().expect("waiter acquired after release");
        holder.join().expect("holder join");
        waiter.join().expect("waiter join");

        let guard = SecretsStoreLock::acquire(&store).expect("final lock");
        drop(guard);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn secret_name_and_environment_path_validation_edges() {
        assert!(!is_safe_environment_file_name(""));
        assert!(!is_safe_environment_file_name("A"));
        assert!(!is_safe_environment_file_name(&"a".repeat(65)));
        assert!(!is_safe_environment_file_name("a_b"));
        assert!(is_safe_environment_file_name("a"));
        assert!(is_safe_environment_file_name("dev-1"));

        assert!(!is_valid_secret_name(""));
        assert!(!is_valid_secret_name("1BAD"));
        assert!(!is_valid_secret_name("BAD-NAME"));
        assert!(is_valid_secret_name("_OK"));
        assert_eq!(
            parse_env_secret_names("GOOD, good, BAD-1, GOOD, _OK"),
            vec!["GOOD".to_string(), "_OK".to_string()]
        );

        assert_eq!(environment_secrets_dir_path(""), "");
        assert!(
            environment_secrets_dir_path("relative/secrets.json").ends_with("/relative/secrets.d")
        );
        assert_eq!(
            environment_secrets_store_path("/tmp/aibox/secrets.json", "Bad Name"),
            ""
        );
        assert_eq!(
            environment_secrets_store_path("/tmp/aibox/secrets.json", "dev"),
            "/tmp/aibox/secrets.d/dev.json"
        );
    }

    #[test]
    fn loaders_tolerate_empty_paths_arrays_and_repair_permissions() {
        assert!(load_secrets_document("")
            .expect("empty path")
            .pairs
            .is_empty());
        assert!(load_secrets_document_for_permission_fix("")
            .expect("empty path")
            .pairs
            .is_empty());
        assert!(load_secret_name_list("", "disabled").is_empty());

        let dir = temp_dir("loaders");
        let store = dir.join("secrets.json");
        fs::write(&store, r#"[{"name":"TOKEN","value":"v"}]"#).expect("array fixture");
        set_mode(&store, 0o600);
        let pairs = load_secrets_store(&store.to_string_lossy()).expect("array document");
        assert_eq!(pairs, vec![("TOKEN".to_string(), "v".to_string())]);
        assert!(load_secret_name_list(&store.to_string_lossy(), "").is_empty());

        let blocked = dir.join("blocked");
        fs::write(&blocked, b"file").expect("blocked parent");
        let missing = blocked.join("secrets.json").to_string_lossy().into_owned();
        assert!(load_secrets_document_for_permission_fix(&missing).is_err());
        assert!(repair_secrets_file_permissions(&missing).is_err());

        let insecure = dir.join("insecure.json");
        fs::write(&insecure, r#"{"secrets":[],"disabled":["BAD"]}"#).expect("insecure fixture");
        set_mode(&insecure, 0o644);
        assert!(matches!(
            load_secrets_document(&insecure.to_string_lossy()),
            Err(SecretsError::InsecurePermissions { .. })
        ));
        repair_secrets_file_permissions(&insecure.to_string_lossy()).expect("repair");
        assert!(load_secrets_document(&insecure.to_string_lossy()).is_ok());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_store_rejects_bad_inputs_and_deduplicates_name_lists() {
        assert!(matches!(
            save_secrets_store("", &[], &[], &[]),
            Err(SecretsError::InvalidPath)
        ));

        let dir = temp_dir("save");
        let store = dir.join("secrets.json").to_string_lossy().into_owned();
        assert!(matches!(
            save_secrets_store(&store, &[("bad-name".into(), "v".into())], &[], &[]),
            Err(SecretsError::InvalidSecretName { .. })
        ));

        let pairs = vec![
            ("TOKEN".to_string(), "v1".to_string()),
            ("TOKEN".to_string(), "v2".to_string()),
            ("OTHER".to_string(), "v3".to_string()),
        ];
        save_secrets_store(
            &store,
            &pairs,
            &[
                "DISABLED".to_string(),
                "bad".to_string(),
                "DISABLED".to_string(),
            ],
            &[
                "HIDDEN".to_string(),
                "bad".to_string(),
                "HIDDEN".to_string(),
            ],
        )
        .expect("save");
        let loaded = load_secrets_store(&store).expect("load");
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0], ("TOKEN".to_string(), "v1".to_string()));
        assert_eq!(
            load_secret_name_list(&store, "disabled"),
            vec!["DISABLED".to_string()]
        );
        assert_eq!(
            load_secret_name_list(&store, "hiddenInInstances"),
            vec!["HIDDEN".to_string()]
        );
        assert_eq!(
            fs::metadata(&store).expect("metadata").permissions().mode() & 0o777,
            0o600
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
