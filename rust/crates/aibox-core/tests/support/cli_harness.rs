//! Process-wide environment isolation shared by the CLI integration binaries.
#![allow(dead_code)]

use std::env;
use std::ffi::OsString;
use std::sync::{Mutex, MutexGuard, OnceLock};

use crate::support::fake_incus::FakeIncus;

const ENV_KEYS: [&str; 6] = [
    "HOME",
    "XDG_CONFIG_HOME",
    "AIBOX_LOCATION_FILE",
    "AIBOX_SECRETS_PATH",
    "AIBOX_THEME_DIR",
    "USER",
];

fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Serializes tests that mutate process-wide environment variables and restores
/// every touched variable on drop.
pub struct EnvGuard {
    _lock: MutexGuard<'static, ()>,
    saved: Vec<(String, Option<OsString>)>,
}

impl EnvGuard {
    pub fn capture() -> Self {
        let lock = env_lock().lock().unwrap_or_else(|e| e.into_inner());
        let saved = ENV_KEYS
            .iter()
            .map(|key| (key.to_string(), env::var_os(key)))
            .collect();
        Self { _lock: lock, saved }
    }

    pub fn set(&mut self, key: &str, value: Option<&str>) {
        if !self.saved.iter().any(|(k, _)| k == key) {
            self.saved.push((key.to_string(), env::var_os(key)));
        }
        match value {
            Some(v) => env::set_var(key, v),
            None => env::remove_var(key),
        }
    }

    /// Points HOME, XDG_CONFIG_HOME, the secrets store, and USER at `fake`, and
    /// clears any host location override.
    pub fn isolate(fake: &FakeIncus) -> Self {
        let mut guard = Self::capture();
        guard.set("HOME", Some(&fake.home_dir().to_string_lossy()));
        guard.set(
            "XDG_CONFIG_HOME",
            Some(&fake.config_dir().to_string_lossy()),
        );
        guard.set("USER", Some("aibox-test"));
        guard.set(
            "AIBOX_SECRETS_PATH",
            Some(
                &fake
                    .config_dir()
                    .join("aibox/secrets.json")
                    .to_string_lossy(),
            ),
        );
        guard.set("AIBOX_LOCATION_FILE", None);
        guard
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, value) in &self.saved {
            match value {
                Some(v) => env::set_var(key, v),
                None => env::remove_var(key),
            }
        }
    }
}
