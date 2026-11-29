//! Env-file formatting, 0600 temp-file creation, and container push for secrets.

use std::env;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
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

/// Creates a `0600` (`O_CREAT | O_EXCL`) temporary `.env` file in `$XDG_RUNTIME_DIR`
/// (falling back to `std::env::temp_dir()`) and writes `content` to it.
pub fn create_host_temp_secret_file(content: &str) -> Result<String, SecretsError> {
    let runtime_dir = match env::var("XDG_RUNTIME_DIR") {
        Ok(val) => {
            let trimmed = val.trim();
            let p = Path::new(trimmed);
            if !trimmed.is_empty() && p.is_dir() && is_writable_dir(p) {
                trimmed.to_string()
            } else {
                env::temp_dir().to_string_lossy().into_owned()
            }
        }
        Err(_) => env::temp_dir().to_string_lossy().into_owned(),
    };

    let path = clean_path(&format!("{runtime_dir}/aibox-{}.env", unique_id128()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(|_| SecretsError::TempFile("Could not create temporary runtime secret file."))?;

    let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
    if file.write_all(content.as_bytes()).is_err() {
        drop(file);
        let _ = fs::remove_file(&path);
        return Err(SecretsError::TempFile(
            "Could not write temporary runtime secret file.",
        ));
    }
    Ok(path)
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
            if rc == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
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
