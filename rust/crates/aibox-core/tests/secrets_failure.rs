//! Failure-path tests for secret injection and the on-disk secrets store.
//!
//! Every case stubs `incus` through `PATH` and mutates process-wide environment
//! variables, so the whole binary is serialized behind one lock and the original
//! `PATH`, `XDG_RUNTIME_DIR`, `TMPDIR`, and `HOME` are restored on drop.

mod common;

use std::env;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

use aibox_core::secrets::{
    build_secret_env_file_content, create_host_temp_secret_file,
    push_environment_secrets_to_container, push_environment_secrets_to_container_redacting,
    redact_secrets, redact_secrets_bytes, SecretRedactor, SecretsError, SecretsState,
    StreamingRedactor,
};
use aibox_core::session::redact_session_log_file;

/// Serializes tests that mutate process-wide environment variables.
static ENV_LOCK: Mutex<()> = Mutex::new(());

/// Fake `incus` invoked through `PATH`.
///
/// `fail` mode prints a secret canary to stderr and exits non-zero so the
/// production code has to redact it. `success` mode records the pushed host
/// file before the caller removes it.
const STUB_INCUS: &str = r#"#!/usr/bin/env bash
set -u
printf '%s\n' "$*" >> "$AIBOX_FAKE_INCUS_LOG"
if [ "${AIBOX_FAKE_INCUS_MODE:-fail}" = "success" ]; then
    mkdir -p "$AIBOX_FAKE_INCUS_CAPTURE"
    stat -c '%a' "$5" > "$AIBOX_FAKE_INCUS_CAPTURE/host_mode"
    printf '%s\n' "$6" > "$AIBOX_FAKE_INCUS_CAPTURE/remote"
    printf '%s\n' "$5" > "$AIBOX_FAKE_INCUS_CAPTURE/host_path"
    cp -- "$5" "$AIBOX_FAKE_INCUS_CAPTURE/pushed.env"
    exit 0
fi
printf 'push failed for token %s\n' "${AIBOX_CANARY:-missing-canary}" >&2
exit 1
"#;

/// Environment variables touched by these tests; all are restored on drop.
const GUARDED_KEYS: &[&str] = &[
    "PATH",
    "XDG_RUNTIME_DIR",
    "TMPDIR",
    "HOME",
    "AIBOX_CANARY",
    "AIBOX_FAKE_INCUS_MODE",
    "AIBOX_FAKE_INCUS_LOG",
    "AIBOX_FAKE_INCUS_CAPTURE",
];

struct EnvGuard {
    _lock: MutexGuard<'static, ()>,
    saved: Vec<(&'static str, Option<OsString>)>,
}

impl EnvGuard {
    fn acquire() -> Self {
        let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let saved = GUARDED_KEYS
            .iter()
            .map(|key| (*key, env::var_os(key)))
            .collect();
        Self { _lock: lock, saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, value) in &self.saved {
            match value {
                Some(raw) => env::set_var(key, raw),
                None => env::remove_var(key),
            }
        }
    }
}

/// Deterministic-yet-unique canary so a leak can never be confused with real data.
fn canary() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!(
        "AIBOX_CANARY_{nanos:032x}{:04x}",
        SEQ.fetch_add(1, Ordering::Relaxed)
    )
}

fn write_stub(bin_dir: &Path) {
    fs::create_dir_all(bin_dir).expect("create stub bin dir");
    let stub = bin_dir.join("incus");
    fs::write(&stub, STUB_INCUS).expect("write incus stub");
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).expect("chmod incus stub");
}

fn prepend_stub_to_path(bin_dir: &Path) {
    let original = env::var("PATH").unwrap_or_default();
    env::set_var("PATH", format!("{}:{original}", bin_dir.display()));
}

/// Returns the `aibox-*.env` files left in `dir`.
fn env_files_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            name.starts_with("aibox-") && name.ends_with(".env")
        })
        .collect()
}

fn assert_no_env_files(dir: &Path) {
    let leftovers = env_files_in(dir);
    assert!(
        leftovers.is_empty(),
        "temporary secret files left in {}: {leftovers:?}",
        dir.display()
    );
}

/// Recursively asserts that no file under `dir` contains `needle`.
fn assert_dir_contains_no_needle(dir: &Path, needle: &str) {
    for entry in fs::read_dir(dir).expect("read state dir") {
        let path = entry.expect("state dir entry").path();
        if path.is_dir() {
            assert_dir_contains_no_needle(&path, needle);
        } else {
            let bytes = fs::read(&path).expect("read state file");
            assert!(
                !String::from_utf8_lossy(&bytes).contains(needle),
                "secret canary leaked into {}",
                path.display()
            );
        }
    }
}

struct InjectionHarness {
    _dir: common::TempDir,
    runtime_dir: PathBuf,
    tmp_dir: PathBuf,
    state_dir: PathBuf,
    capture_dir: PathBuf,
    log_path: PathBuf,
}

impl InjectionHarness {
    fn new(prefix: &str) -> Self {
        let dir = common::TempDir::new(prefix);
        let runtime_dir = dir.path().join("runtime");
        let tmp_dir = dir.path().join("tmp");
        let state_dir = dir.path().join("state");
        let capture_dir = dir.path().join("capture");
        let log_path = dir.path().join("incus.log");
        for path in [&runtime_dir, &tmp_dir, &state_dir] {
            fs::create_dir_all(path).expect("create harness dir");
        }
        write_stub(&dir.path().join("bin"));
        prepend_stub_to_path(&dir.path().join("bin"));
        env::set_var("XDG_RUNTIME_DIR", &runtime_dir);
        env::set_var("TMPDIR", &tmp_dir);
        env::set_var("AIBOX_FAKE_INCUS_LOG", &log_path);
        env::set_var("AIBOX_FAKE_INCUS_CAPTURE", &capture_dir);
        Self {
            _dir: dir,
            runtime_dir,
            tmp_dir,
            state_dir,
            capture_dir,
            log_path,
        }
    }

    fn captured(&self, name: &str) -> String {
        fs::read_to_string(self.capture_dir.join(name))
            .unwrap_or_else(|e| panic!("read captured {name}: {e}"))
    }
}

#[test]
fn failed_push_redacts_canary_and_leaves_no_env_file() {
    let _guard = EnvGuard::acquire();
    let harness = InjectionHarness::new("secrets-push-fail");
    env::set_var("AIBOX_FAKE_INCUS_MODE", "fail");
    let token = canary();
    env::set_var("AIBOX_CANARY", &token);

    let pairs = vec![("CANARY_TOKEN".to_string(), token.clone())];
    let err = push_environment_secrets_to_container("devbox", &pairs)
        .expect_err("push must fail when the stub exits non-zero");
    let message = err.to_string();

    assert!(
        !message.contains(&token),
        "error message leaked the secret value: {message}"
    );
    // The canary reaches the error only through the stub's stderr, so the
    // redaction marker proves the message was scrubbed rather than truncated.
    assert!(
        message.contains("[REDACTED]"),
        "error should surface the redacted incus stderr: {message}"
    );

    let args_log = fs::read_to_string(&harness.log_path).expect("read stub args log");
    assert!(
        args_log.contains("file push --mode 0400"),
        "stub must have received the push arguments: {args_log}"
    );

    assert_no_env_files(&harness.runtime_dir);
    assert_no_env_files(&harness.tmp_dir);

    // A session log written from the same raw stderr must not keep the canary.
    let session_log = harness.state_dir.join("sessions/devbox/20260101.log");
    fs::create_dir_all(session_log.parent().expect("log parent")).expect("create session dir");
    fs::write(&session_log, format!("push failed for token {token}\n")).expect("write session log");
    fs::set_permissions(&session_log, fs::Permissions::from_mode(0o600))
        .expect("chmod session log");
    assert!(redact_session_log_file(
        &session_log.to_string_lossy(),
        std::slice::from_ref(&token)
    ));

    assert_dir_contains_no_needle(&harness.state_dir, &token);
}

#[test]
fn failed_push_redacts_secret_values_from_other_environments() {
    let _guard = EnvGuard::acquire();
    let harness = InjectionHarness::new("secrets-push-other-env");
    env::set_var("AIBOX_FAKE_INCUS_MODE", "fail");

    // The stub echoes a value that is not part of `pairs`; it belongs to
    // another environment and must still be scrubbed from the error.
    let pushed = canary();
    let other = canary();
    env::set_var("AIBOX_CANARY", &other);

    let pairs = vec![("PUSHED_TOKEN".to_string(), pushed.clone())];
    let err = push_environment_secrets_to_container_redacting(
        "devbox",
        &pairs,
        None,
        std::slice::from_ref(&other),
    )
    .expect_err("push must fail when the stub exits non-zero");
    let message = err.to_string();

    assert!(
        !message.contains(&other),
        "error message leaked another environment's secret: {message}"
    );
    assert!(
        !message.contains(&pushed),
        "error message leaked the pushed secret: {message}"
    );
    assert!(
        message.contains("[REDACTED]"),
        "error should keep the redacted stderr: {message}"
    );

    // The caller would write this stderr to a session log; only the redacted
    // error exists, and no file under the state dir may hold the canary.
    let session_log = harness.state_dir.join("sessions/devbox/20260101.log");
    fs::create_dir_all(session_log.parent().expect("log parent")).expect("create session dir");
    fs::write(&session_log, message.as_bytes()).expect("write redacted log");
    fs::set_permissions(&session_log, fs::Permissions::from_mode(0o600))
        .expect("chmod session log");
    assert_dir_contains_no_needle(&harness.state_dir, &other);
    assert_no_env_files(&harness.runtime_dir);
    assert_no_env_files(&harness.tmp_dir);
}

#[test]
fn redaction_marker_never_embeds_short_secret_values() {
    // Every value here is a substring of the default `[REDACTED]` marker or of
    // one of its fixed alternatives, so the marker must change.
    let values = [
        "ACT",
        "RED",
        "ED",
        "D",
        "]",
        "[",
        "*",
        "#",
        "[REDACTED]",
        "[MASKED]",
    ];

    for value in values {
        let secrets = vec![value.to_string()];
        let marker = SecretRedactor::new(&secrets).marker().to_string();
        assert!(
            !marker.contains(value),
            "marker {marker:?} embeds the secret {value:?}"
        );

        let text = format!("prefix {value} suffix");
        let redacted = redact_secrets(&text, &secrets);
        assert!(
            !redacted.contains(value),
            "redacted text {redacted:?} still contains {value:?}"
        );
        let redacted_bytes = redact_secrets_bytes(text.as_bytes(), &secrets);
        let redacted_bytes_text = String::from_utf8_lossy(&redacted_bytes);
        assert!(
            !redacted_bytes_text.contains(value),
            "redacted bytes {redacted_bytes_text:?} still contain {value:?}"
        );

        let mut streaming = StreamingRedactor::new(&secrets);
        let mut streamed = streaming.feed(text.as_bytes());
        streamed.extend_from_slice(&streaming.finish());
        let streamed_text = String::from_utf8_lossy(&streamed);
        assert!(
            !streamed_text.contains(value),
            "streamed text {streamed_text:?} still contains {value:?}"
        );
    }

    // Values that are not a substring of the marker keep the familiar marker.
    assert_eq!(
        redact_secrets("AIBOX_CANARY_0123", &["AIBOX_CANARY_0123".to_string()]),
        "[REDACTED]"
    );
}

#[test]
fn successful_push_uses_0600_host_file_and_0400_remote_mode() {
    let _guard = EnvGuard::acquire();
    let harness = InjectionHarness::new("secrets-push-ok");
    env::set_var("AIBOX_FAKE_INCUS_MODE", "success");

    let pairs = vec![("PUSH_TOKEN".to_string(), "sk-test-push-ok".to_string())];
    let remote_path = push_environment_secrets_to_container("devbox", &pairs)
        .expect("successful push")
        .expect("remote path for non-empty secrets");

    assert!(remote_path.starts_with("/dev/shm/aibox-"));
    assert!(remote_path.ends_with(".env"));

    assert_eq!(harness.captured("host_mode").trim(), "600");
    assert_eq!(
        harness.captured("pushed.env"),
        "PUSH_TOKEN='sk-test-push-ok'\n"
    );
    assert_eq!(
        harness.captured("remote").trim(),
        format!("devbox{remote_path}")
    );

    let host_file = harness.captured("host_path").trim().to_string();
    assert_eq!(
        Path::new(&host_file).parent(),
        Some(harness.runtime_dir.as_path()),
        "host temp file must live in XDG_RUNTIME_DIR"
    );
    assert!(
        !Path::new(&host_file).exists(),
        "host temp file must be removed after the push: {host_file}"
    );
    assert_no_env_files(&harness.runtime_dir);

    let args_log = fs::read_to_string(&harness.log_path).expect("read stub args log");
    assert!(
        args_log.contains("file push --mode 0400"),
        "remote file must be pushed with mode 0400: {args_log}"
    );
}

#[test]
fn invalid_runtime_dir_and_unusable_tmpdir_return_tempfile_error() {
    let _guard = EnvGuard::acquire();
    let dir = common::TempDir::new("secrets-runtime-invalid");

    // XDG_RUNTIME_DIR points at a regular file, so the writable-dir check fails.
    let runtime_file = dir.path().join("runtime-file");
    fs::write(&runtime_file, b"not a directory").expect("write runtime file");
    // The TMPDIR fallback sits below a regular file, so creating the temp file
    // fails with ENOTDIR instead of panicking.
    let blocker = dir.path().join("blocker");
    fs::write(&blocker, b"not a directory").expect("write blocker file");
    let unusable_tmp = blocker.join("no-such-dir");
    env::set_var("XDG_RUNTIME_DIR", &runtime_file);
    env::set_var("TMPDIR", &unusable_tmp);

    let err =
        create_host_temp_secret_file("TOKEN='value'\n").expect_err("temp file creation must fail");
    assert!(
        matches!(err, SecretsError::TempFile(_)),
        "expected TempFile error, got: {err}"
    );

    // The push path must surface the same structured error, not a panic.
    let pairs = vec![("TOKEN".to_string(), "value".to_string())];
    let push_err = push_environment_secrets_to_container("devbox", &pairs)
        .expect_err("push must fail without a writable temp dir");
    assert!(
        matches!(push_err, SecretsError::TempFile(_)),
        "expected TempFile error from push, got: {push_err}"
    );

    assert!(!unusable_tmp.exists());
    assert!(!runtime_file.is_dir());
}

#[test]
fn extreme_secret_values_round_trip_through_bash_source() {
    let _guard = EnvGuard::acquire();
    let dir = common::TempDir::new("secrets-quoting");
    let runtime_dir = dir.path().join("runtime");
    fs::create_dir_all(&runtime_dir).expect("create runtime dir");
    env::set_var("XDG_RUNTIME_DIR", &runtime_dir);
    env::set_var("TMPDIR", &runtime_dir);

    let value = "line1\nit's $HOME $(id) `uname -a` \\ end\n\"quoted\" = tab\tend";
    let content = build_secret_env_file_content(&[("TOKEN".to_string(), value.to_string())]);
    let path = create_host_temp_secret_file(&content).expect("create env file");
    assert_eq!(
        fs::metadata(&path)
            .expect("stat env file")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );

    let output = Command::new("/bin/bash")
        .args(["-c", ". \"$1\"; printf %s \"$TOKEN\"", "bash", &path])
        .output()
        .expect("run bash");
    let _ = fs::remove_file(&path);

    assert!(
        output.status.success(),
        "bash failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), value);
}

#[test]
fn save_secret_returns_error_when_store_parent_is_a_regular_file() {
    let _guard = EnvGuard::acquire();
    let dir = common::TempDir::new("secrets-store-parent-file");
    let blocker = dir.path().join("blocker");
    fs::write(&blocker, b"not a directory").expect("write blocker file");
    let store_path = blocker.join("secrets.json");

    let mut state = SecretsState::new(store_path.to_string_lossy().into_owned());
    state.reload_secrets(false);
    assert!(
        !state.secrets_error.is_empty(),
        "loading through a regular file must report an error"
    );

    let err = state
        .save_secret("CANARY_KEY", &canary(), false)
        .expect_err("saving through a regular file must fail");
    assert!(!err.to_string().is_empty());
    assert!(
        !store_path.exists(),
        "no store file may be created below a regular file"
    );
    assert!(
        state.secrets.is_empty(),
        "a failed save must not update the in-memory cache"
    );
}

#[test]
fn failed_store_write_keeps_previous_file_byte_identical() {
    let _guard = EnvGuard::acquire();
    let dir = common::TempDir::new("secrets-store-atomic");
    let store_dir = dir.path().join("cfg");
    fs::create_dir_all(&store_dir).expect("create store dir");
    let normal_path = store_dir.join("secrets.json");

    let original = b"{\n  \"secrets\": [\n    {\n      \"name\": \"OLD_KEY\",\n      \"value\": \"sk-test-old-value\"\n    }\n  ]\n}";
    fs::write(&normal_path, original).expect("write original store");
    fs::set_permissions(&normal_path, fs::Permissions::from_mode(0o600)).expect("chmod store");

    // A read-only directory cannot stop root, so make the atomic write fail by
    // exhausting the sibling temp-name budget instead: 250 bytes still fit in
    // NAME_MAX, but `.` + name + `.tmp.<pid>.<seq>` cannot.
    let long_name = "s".repeat(250);
    let store_path = store_dir.join(&long_name);
    fs::rename(&normal_path, &store_path).expect("rename store to long name");

    let mut state = SecretsState::new(store_path.to_string_lossy().into_owned());
    state.reload_secrets(false);
    assert!(state.secrets_error.is_empty());
    assert_eq!(state.secrets.len(), 1);

    let token = canary();
    let err = state
        .save_secret("NEW_KEY", &token, false)
        .expect_err("the atomic write must fail");
    assert!(!err.to_string().is_empty());

    assert_eq!(
        fs::read(&store_path).expect("read store"),
        original,
        "the previous store must stay byte-identical"
    );
    assert_eq!(
        fs::metadata(&store_path)
            .expect("stat store")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let entries: Vec<OsString> = fs::read_dir(&store_dir)
        .expect("read store dir")
        .map(|entry| entry.expect("store dir entry").file_name())
        .collect();
    assert!(
        entries
            .iter()
            .all(|name| !name.to_string_lossy().contains(".tmp.")),
        "no temp or partial store file may be left behind: {entries:?}"
    );
    let data_entries = entries
        .iter()
        .filter(|name| !name.to_string_lossy().ends_with(".lock"))
        .count();
    assert_eq!(
        data_entries, 1,
        "only the store file may survive a failed write: {entries:?}"
    );
    assert_dir_contains_no_needle(&store_dir, &token);

    // Reloading must still see only the persisted value.
    state.reload_secrets(false);
    assert!(state.secrets.iter().all(|(name, _)| name != "NEW_KEY"));
}

fn loose_environment_store(dir: &Path, contents: &[u8]) -> PathBuf {
    let secrets_dir = dir.join("secrets.d");
    fs::create_dir_all(&secrets_dir).expect("create secrets.d");
    let store = secrets_dir.join("alpha.json");
    fs::write(&store, contents).expect("write environment store");
    fs::set_permissions(&store, fs::Permissions::from_mode(0o640))
        .expect("set insecure permissions");
    store
}

#[test]
fn environment_store_permissions_are_repaired_before_values_are_read() {
    let _guard = EnvGuard::acquire();
    let dir = common::TempDir::new("secrets-env-permission-repair");
    let old_canary = canary();
    let new_canary = canary();
    let original = format!("{{\"secrets\":[{{\"name\":\"OLD_KEY\",\"value\":\"{old_canary}\"}}]}}");
    let store = loose_environment_store(dir.path(), original.as_bytes());
    let secrets_path = text_path(&dir.path().join("secrets.json"));

    let mut state = SecretsState::new(secrets_path);
    state
        .save_environment_secret("alpha", "NEW_KEY", &new_canary, &[], false)
        .expect("save must repair 0640 and preserve the existing value");

    let mode = fs::metadata(&store)
        .expect("stat repaired store")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "repaired store must be private");
    let persisted = fs::read_to_string(&store).expect("read repaired store");
    assert!(persisted.contains(&old_canary), "old value was lost");
    assert!(persisted.contains(&new_canary), "new value was not written");
    assert!(!persisted.contains("\"disabled\"") || persisted.contains("\"disabled\":[]"));

    // The other two mutators use the same repair path.
    state
        .set_environment_local_secret_enabled("alpha", "NEW_KEY", false, &[], false)
        .expect("disabling must also repair permissions");
    state
        .delete_environment_secret("alpha", "NEW_KEY", &[], false)
        .expect("deleting must also repair permissions");
    let mode = fs::metadata(&store)
        .expect("stat store")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
}

#[test]
fn rejected_environment_store_write_keeps_loose_file_byte_identical() {
    let _guard = EnvGuard::acquire();
    let dir = common::TempDir::new("secrets-env-rejected");
    let canary_value = canary();
    let original =
        format!("{{\"secrets\":[{{\"name\":\"OLD_KEY\",\"value\":\"{canary_value}\"}}]}}");
    let store = loose_environment_store(dir.path(), original.as_bytes());
    let mut state = SecretsState::new(text_path(&dir.path().join("secrets.json")));

    // An invalid name is rejected before any chmod or write is attempted.
    let err = state
        .save_environment_secret("alpha", "bad name", &canary(), &[], false)
        .expect_err("invalid secret name must be rejected");
    assert!(!err.to_string().is_empty());
    assert_eq!(fs::read(&store).expect("read store"), original.as_bytes());
    assert_eq!(
        fs::metadata(&store).unwrap().permissions().mode() & 0o777,
        0o640,
        "a rejected write must not silently change permissions"
    );
}

#[test]
fn fallback_secret_file_uses_private_aibox_directory_and_cleans_up() {
    let _guard = EnvGuard::acquire();
    let dir = common::TempDir::new("secrets-fallback-dir");
    let tmp_dir = dir.path().join("tmp");
    fs::create_dir_all(&tmp_dir).expect("create tmp dir");
    let runtime_file = dir.path().join("runtime-file");
    fs::write(&runtime_file, b"not a directory").expect("write runtime blocker");

    env::set_var("XDG_RUNTIME_DIR", &runtime_file);
    env::set_var("TMPDIR", &tmp_dir);

    let path = create_host_temp_secret_file("AIBOX_CANARY='1'\n").expect("fallback temp file");
    let fallback_dir = tmp_dir.join("aibox");
    assert_eq!(
        Path::new(&path).parent(),
        Some(fallback_dir.as_path()),
        "fallback must land in a private aibox/ subdirectory: {path}"
    );
    assert_eq!(
        fs::metadata(&fallback_dir)
            .expect("stat fallback dir")
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    fs::remove_file(&path).expect("remove fallback file");

    // A symlinked fallback directory is an attack surface, not a usable temp dir.
    fs::remove_dir(&fallback_dir).expect("remove empty fallback dir");
    symlink(dir.path().join("outside"), &fallback_dir).expect("symlink fallback dir");
    let err = create_host_temp_secret_file("AIBOX_CANARY='2'\n")
        .expect_err("symlinked fallback directory must be refused");
    assert!(matches!(err, SecretsError::TempFile(_)), "got: {err}");
}

fn text_path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}
