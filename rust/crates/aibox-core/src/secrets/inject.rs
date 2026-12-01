//! Env-file formatting, 0600 temp-file creation, and container push for secrets.

use std::env;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use crate::secrets::error::SecretsError;
use crate::secrets::redact::redact_secrets;
use crate::secrets::store::{is_valid_secret_name, unique_id128};
use crate::secrets::{zeroize_bytes, zeroize_string};
use crate::util::paths::clean_path;
use crate::util::shell::shell_quote;

const INJECT_FAILED_MESSAGE: &str = "Failed to inject secrets into container.";

/// Formats `NAME='value'\n` lines for `/bin/sh` sourcing without `export`.
pub fn build_secret_env_file_content(secrets: &[(String, String)]) -> String {
    let mut out = String::new();
    for (name, value) in secrets {
        if !is_valid_secret_name(name) {
            continue;
        }
        out.push_str(name);
        out.push('=');
        out.push_str(&shell_quote(value));
        out.push('\n');
    }
    out
}

/// Private `aibox/` directory used when `$XDG_RUNTIME_DIR` is missing or
/// unusable. The dedicated `0700` directory makes the fallback visible and
/// keeps it isolated from unrelated files in the shared temp dir.
fn fallback_secret_dir() -> Result<PathBuf, SecretsError> {
    let dir = env::temp_dir().join("aibox");
    match fs::symlink_metadata(&dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(SecretsError::TempFile(
                    "Temporary secret directory is unsafe.",
                ));
            }
            if meta.permissions().mode() & 0o077 != 0 {
                fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).map_err(|_| {
                    SecretsError::TempFile("Could not secure temporary secret directory.")
                })?;
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            fs::DirBuilder::new()
                .mode(0o700)
                .create(&dir)
                .map_err(|_| {
                    SecretsError::TempFile("Could not create temporary secret directory.")
                })?;
        }
        Err(_) => {
            return Err(SecretsError::TempFile(
                "Could not inspect temporary secret directory.",
            ));
        }
    }
    Ok(dir)
}

/// Creates a `0600` (`O_CREAT | O_EXCL`) temporary `.env` file in `$XDG_RUNTIME_DIR`
/// (falling back to a private `aibox/` directory under `std::env::temp_dir()`)
/// and writes `content` to it.
pub fn create_host_temp_secret_file(content: &str) -> Result<String, SecretsError> {
    let runtime_dir = match env::var("XDG_RUNTIME_DIR") {
        Ok(val) => {
            let trimmed = val.trim();
            let p = Path::new(trimmed);
            if !trimmed.is_empty() && p.is_dir() && is_writable_dir(p) {
                trimmed.to_string()
            } else {
                fallback_secret_dir()?.to_string_lossy().into_owned()
            }
        }
        Err(_) => fallback_secret_dir()?.to_string_lossy().into_owned(),
    };

    let path = clean_path(&format!("{runtime_dir}/aibox-{}.env", unique_id128()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(|_| SecretsError::TempFile("Could not create temporary runtime secret file."))?;

    if file
        .set_permissions(fs::Permissions::from_mode(0o600))
        .is_err()
    {
        drop(file);
        let _ = fs::remove_file(&path);
        return Err(SecretsError::TempFile(
            "Could not secure temporary runtime secret file.",
        ));
    }
    if let Err(err) = verify_private_mode(Path::new(&path)) {
        drop(file);
        let _ = fs::remove_file(&path);
        return Err(err);
    }
    if file.write_all(content.as_bytes()).is_err() {
        drop(file);
        let _ = fs::remove_file(&path);
        return Err(SecretsError::TempFile(
            "Could not write temporary runtime secret file.",
        ));
    }
    Ok(path)
}

fn verify_private_mode(path: &Path) -> Result<(), SecretsError> {
    let metadata = fs::metadata(path)
        .map_err(|_| SecretsError::TempFile("Could not secure temporary runtime secret file."))?;
    if metadata.permissions().mode() & 0o077 != 0 {
        return Err(SecretsError::TempFile(
            "Could not secure temporary runtime secret file.",
        ));
    }
    Ok(())
}

fn is_writable_dir(dir: &Path) -> bool {
    let probe = dir.join(format!(".aibox-probe-{}", unique_id128()));
    if OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&probe)
        .is_ok()
    {
        let _ = fs::remove_file(probe);
        true
    } else {
        false
    }
}

/// Generates a `/dev/shm/aibox-<id>.env` path inside the container.
pub fn generate_remote_env_path() -> String {
    format!("/dev/shm/aibox-{}.env", unique_id128())
}

/// Builds the `incus` argument list for pushing a host secret file with `--mode 0400`.
pub fn build_incus_file_push_args(
    host_file: &str,
    env_name: &str,
    remote_path: &str,
) -> Vec<String> {
    build_incus_file_push_args_for_owner(host_file, env_name, remote_path, None)
}

/// Like [`build_incus_file_push_args`], optionally setting `--uid`/`--gid` ownership.
pub fn build_incus_file_push_args_for_owner(
    host_file: &str,
    env_name: &str,
    remote_path: &str,
    owner: Option<(u32, u32)>,
) -> Vec<String> {
    let mut args = vec![
        "file".to_string(),
        "push".to_string(),
        "--mode".to_string(),
        "0400".to_string(),
    ];
    if let Some((uid, gid)) = owner {
        args.push("--uid".to_string());
        args.push(uid.to_string());
        args.push("--gid".to_string());
        args.push(gid.to_string());
    }
    args.push(host_file.to_string());
    args.push(format!("{env_name}{remote_path}"));
    args
}

/// Returns `true` when the `waitid` poll loop can stop: the child exited, or
/// `waitid` failed with an error other than an interruption by a signal.
pub(crate) fn waitid_is_done(rc: i32, errno: Option<i32>) -> bool {
    rc == 0 || errno != Some(libc::EINTR)
}

pub(crate) fn wait_child_with_timeout(mut child: Child, timeout: Duration) -> Option<Output> {
    let pid = child.id() as libc::pid_t;
    let stdout_handle = child.stdout.take().map(|mut pipe| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    });
    let stderr_handle = child.stderr.take().map(|mut pipe| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    });

    let (tx, rx) = mpsc::channel();
    let waiter = thread::spawn(move || {
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        loop {
            let rc = unsafe {
                libc::waitid(
                    libc::P_PID,
                    pid as libc::id_t,
                    &mut info,
                    libc::WEXITED | libc::WNOWAIT,
                )
            };
            let errno = std::io::Error::last_os_error().raw_os_error();
            if waitid_is_done(rc, errno) {
                break;
            }
        }
        let _ = tx.send(());
    });

    match rx.recv_timeout(timeout) {
        Ok(()) => {
            let _ = waiter.join();
            let status = child.wait().ok()?;
            let stdout = stdout_handle
                .and_then(|handle| handle.join().ok())
                .unwrap_or_default();
            let stderr = stderr_handle
                .and_then(|handle| handle.join().ok())
                .unwrap_or_default();
            Some(Output {
                status,
                stdout,
                stderr,
            })
        }
        Err(_) => {
            // WNOWAIT kept the child unreaped, so `pid` cannot be reused yet.
            unsafe {
                libc::kill(pid, libc::SIGKILL);
            }
            let _ = waiter.join();
            let _ = child.wait();
            if let Some(handle) = stdout_handle {
                let _ = handle.join();
            }
            if let Some(handle) = stderr_handle {
                let _ = handle.join();
            }
            None
        }
    }
}

/// Pushes `pairs` into `env_name:/dev/shm/aibox-<id>.env` with mode 0400, returning `None`
/// if `pairs` is empty or `Some(remote_path)` on success. Always deletes the host temp file.
pub fn push_environment_secrets_to_container(
    env_name: &str,
    pairs: &[(String, String)],
) -> Result<Option<String>, SecretsError> {
    push_environment_secrets_to_container_as(env_name, pairs, None)
}

/// Like [`push_environment_secrets_to_container`], optionally setting `--uid`/`--gid` on the pushed file.
pub fn push_environment_secrets_to_container_as(
    env_name: &str,
    pairs: &[(String, String)],
    owner: Option<(u32, u32)>,
) -> Result<Option<String>, SecretsError> {
    push_environment_secrets_to_container_redacting(env_name, pairs, owner, &[])
}

/// Like [`push_environment_secrets_to_container_as`], but also redacts
/// `known_secret_values` from `incus` stderr.
///
/// `incus` can echo any value the caller shows it, including secrets that
/// belong to other environments, so callers pass every known value here rather
/// than only the ones being pushed.
pub fn push_environment_secrets_to_container_redacting(
    env_name: &str,
    pairs: &[(String, String)],
    owner: Option<(u32, u32)>,
    known_secret_values: &[String],
) -> Result<Option<String>, SecretsError> {
    if pairs.is_empty() {
        return Ok(None);
    }

    let mut content = build_secret_env_file_content(pairs);
    let host_file_res = create_host_temp_secret_file(&content);
    zeroize_string(&mut content);
    let host_file = host_file_res?;

    let remote_path = generate_remote_env_path();
    let args = build_incus_file_push_args_for_owner(&host_file, env_name, &remote_path, owner);

    let child = match Command::new("incus")
        .args(&args)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => {
            let _ = fs::remove_file(&host_file);
            return Err(SecretsError::InjectFailed(
                INJECT_FAILED_MESSAGE.to_string(),
            ));
        }
    };

    let output = wait_child_with_timeout(child, Duration::from_millis(15_000));
    let _ = fs::remove_file(&host_file);

    match output {
        Some(out) if out.status.success() => Ok(Some(remote_path)),
        Some(out) => {
            let mut stderr_bytes = out.stderr;
            let message = build_inject_failure_message(&stderr_bytes, pairs, known_secret_values);
            zeroize_bytes(&mut stderr_bytes);
            Err(SecretsError::InjectFailed(message))
        }
        None => Err(SecretsError::InjectFailed(
            INJECT_FAILED_MESSAGE.to_string(),
        )),
    }
}

/// Redacts pushed and known secret values from `incus` stderr and zeroizes the
/// temporary copies it clones for the redactor.
fn build_inject_failure_message(
    stderr: &[u8],
    pairs: &[(String, String)],
    known_secret_values: &[String],
) -> String {
    let stderr_text = String::from_utf8_lossy(stderr);
    let trimmed = stderr_text.trim();
    if trimmed.is_empty() {
        return INJECT_FAILED_MESSAGE.to_string();
    }

    let mut values: Vec<String> = pairs
        .iter()
        .map(|(_, value)| value.clone())
        .filter(|value| !value.is_empty())
        .collect();
    for value in known_secret_values.iter().filter(|value| !value.is_empty()) {
        if !values.iter().any(|existing| existing == value) {
            values.push(value.clone());
        }
    }
    let message = redact_secrets(trimmed, &values);
    for value in &mut values {
        zeroize_string(value);
    }
    message
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Instant;

    #[test]
    fn env_file_content_skips_invalid_names_and_shell_quotes_values() {
        let content = build_secret_env_file_content(&[
            ("GOOD".to_string(), "plain".to_string()),
            ("bad name".to_string(), "ignored".to_string()),
            ("EMPTY".to_string(), String::new()),
            ("QUOTED".to_string(), "it's $HOME".to_string()),
        ]);
        assert_eq!(content, "GOOD='plain'\nEMPTY=''\nQUOTED='it'\\''s $HOME'\n");
        assert_eq!(build_secret_env_file_content(&[]), "");
    }

    #[test]
    fn remote_env_path_is_unique_and_under_dev_shm() {
        let first = generate_remote_env_path();
        let second = generate_remote_env_path();
        assert!(first.starts_with("/dev/shm/aibox-"), "{first}");
        assert!(first.ends_with(".env"), "{first}");
        assert_ne!(first, second);
    }

    #[test]
    fn push_args_include_0400_mode_and_optional_owner() {
        assert_eq!(
            build_incus_file_push_args("/host.env", "box", "/dev/shm/x.env"),
            vec![
                "file",
                "push",
                "--mode",
                "0400",
                "/host.env",
                "box/dev/shm/x.env"
            ]
        );
        assert_eq!(
            build_incus_file_push_args_for_owner(
                "/host.env",
                "box",
                "/dev/shm/x.env",
                Some((1000, 1001))
            ),
            vec![
                "file",
                "push",
                "--mode",
                "0400",
                "--uid",
                "1000",
                "--gid",
                "1001",
                "/host.env",
                "box/dev/shm/x.env"
            ]
        );
    }

    #[test]
    fn host_temp_secret_file_is_private_and_contains_the_content() {
        let path = create_host_temp_secret_file("AIBOX_TEST='1'\n").expect("temp file");
        let mode = fs::metadata(&path).expect("metadata").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "temp secret file must be private");
        assert_eq!(fs::read_to_string(&path).expect("read"), "AIBOX_TEST='1'\n");
        fs::remove_file(&path).expect("remove temp file");
        assert!(!Path::new(&path).exists());
    }

    #[test]
    fn private_mode_verification_rejects_group_and_other_bits() {
        let dir = std::env::temp_dir().join(format!(
            "aibox-private-mode-{}-{}",
            std::process::id(),
            unique_id128()
        ));
        fs::create_dir_all(&dir).expect("create probe dir");
        let path = dir.join("probe.env");
        fs::write(&path, "A=1\n").expect("write probe");

        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("chmod 0644");
        assert!(
            verify_private_mode(&path).is_err(),
            "group/other-readable mode must be refused"
        );

        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("chmod 0600");
        verify_private_mode(&path).expect("0600 must be private");

        fs::remove_file(&path).expect("remove probe");
        let _ = fs::remove_dir(&dir);
    }

    #[test]
    fn temp_secret_file_uses_a_writable_runtime_dir_and_falls_back_otherwise() {
        let original = env::var_os("XDG_RUNTIME_DIR");
        let runtime = std::env::temp_dir().join(format!(
            "aibox-runtime-{}-{}",
            std::process::id(),
            unique_id128()
        ));
        fs::create_dir_all(&runtime).expect("create runtime dir");

        // A writable runtime directory is used as-is.
        std::env::set_var("XDG_RUNTIME_DIR", &runtime);
        let inside = create_host_temp_secret_file("A=1\n").expect("runtime temp file");
        assert_eq!(
            Path::new(&inside).parent(),
            Some(runtime.as_path()),
            "writable XDG_RUNTIME_DIR must be used: {inside}"
        );
        fs::remove_file(&inside).expect("remove runtime file");

        // `/proc/sys/kernel` is a directory that never accepts a new file, even
        // when the suite runs as root, so it exercises the fallback without
        // chmod (which does not remove root's write access to a normal dir).
        std::env::set_var("XDG_RUNTIME_DIR", "/proc/sys/kernel");
        let fallback = create_host_temp_secret_file("B=2\n").expect("fallback temp file");
        let fallback_dir = std::env::temp_dir().join("aibox");
        assert_eq!(
            Path::new(&fallback).parent(),
            Some(fallback_dir.as_path()),
            "fallback must use the private aibox/ subdirectory: {fallback}"
        );
        assert_eq!(
            fs::metadata(&fallback_dir)
                .expect("stat fallback dir")
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(fs::read_to_string(&fallback).expect("read"), "B=2\n");
        fs::remove_file(&fallback).expect("remove fallback file");
        let _ = fs::remove_dir(&fallback_dir);
        let _ = fs::remove_dir_all(&runtime);

        match original {
            Some(value) => std::env::set_var("XDG_RUNTIME_DIR", value),
            None => std::env::remove_var("XDG_RUNTIME_DIR"),
        }
    }

    #[test]
    fn waitid_polling_stops_on_exit_or_non_interrupted_errors() {
        assert!(waitid_is_done(0, None));
        assert!(waitid_is_done(0, Some(libc::EINTR)));
        assert!(!waitid_is_done(-1, Some(libc::EINTR)));
        assert!(waitid_is_done(-1, Some(libc::ECHILD)));
        assert!(waitid_is_done(-1, None));
    }

    #[test]
    fn empty_pairs_skip_injection_entirely() {
        assert_eq!(
            push_environment_secrets_to_container("box", &[]).expect("skip"),
            None
        );
        assert_eq!(
            push_environment_secrets_to_container_redacting("box", &[], Some((1, 2)), &[])
                .expect("skip"),
            None
        );
    }

    #[test]
    fn inject_failure_message_trims_redacts_and_falls_back_when_blank() {
        let pairs = vec![
            ("FIRST".to_string(), "value-one".to_string()),
            ("SECOND".to_string(), String::new()),
        ];
        let known = vec![
            "value-one".to_string(),
            "other-secret".to_string(),
            String::new(),
        ];
        let message =
            build_inject_failure_message(b"  error: value-one and other-secret  ", &pairs, &known);
        assert_eq!(message, "error: [REDACTED] and [REDACTED]");
        assert_eq!(
            build_inject_failure_message(b"   \n\t ", &pairs, &known),
            INJECT_FAILED_MESSAGE
        );
    }

    #[test]
    fn wait_child_with_timeout_collects_output_and_kills_slow_children() {
        let fast = Command::new("/bin/sh")
            .args(["-c", "echo out; echo err >&2; exit 3"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn fast child");
        let output = wait_child_with_timeout(fast, Duration::from_secs(10)).expect("fast output");
        assert_eq!(output.status.code(), Some(3));
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "out");
        assert_eq!(String::from_utf8_lossy(&output.stderr).trim(), "err");

        let slow = Command::new("/bin/sh")
            .args(["-c", "sleep 30"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn slow child");
        let started = Instant::now();
        assert!(wait_child_with_timeout(slow, Duration::from_millis(50)).is_none());
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "timeout path must not wait for the child"
        );
    }
}
