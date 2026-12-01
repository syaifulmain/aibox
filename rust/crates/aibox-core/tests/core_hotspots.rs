//! Behavior tests for the remaining core hotspots that need an isolated
//! process environment (paths) or the shared fake Incus harness.
//!
//! No test touches a real D-Bus session, Incus daemon, network, or desktop.

mod common;
mod support;

use std::fs;
use std::path::{Path, PathBuf};

use aibox_core::util::paths::{
    atomic_write_with, clean_path, configured_system_path, default_location_file_path,
    default_os_storage_path, default_system_path, default_workspace_path, expand_tilde,
    expand_tilde_with_home, find_executable, find_executable_binary, nearest_existing_dir,
    nearest_existing_path, normalized_path, resolve_project_aibox_dir, resolve_workspace_path,
    save_location_file, workspace_path_for,
};
use common::TempDir;
use support::cli_harness::EnvGuard;
use support::fake_incus::FakeIncus;

/// Restores `PATH` in addition to the variables `EnvGuard` owns.
struct PathEnvGuard {
    _inner: EnvGuard,
    old_path: Option<std::ffi::OsString>,
}

impl PathEnvGuard {
    fn new(fake: &FakeIncus, bin_dir: &Path) -> Self {
        let mut inner = EnvGuard::isolate(fake);
        let old_path = std::env::var_os("PATH");
        inner.set("PATH", Some(&bin_dir.to_string_lossy()));
        Self {
            _inner: inner,
            old_path,
        }
    }
}

impl Drop for PathEnvGuard {
    fn drop(&mut self) {
        match &self.old_path {
            Some(value) => std::env::set_var("PATH", value),
            None => std::env::remove_var("PATH"),
        }
    }
}

#[test]
fn location_file_drives_system_paths_and_survives_bad_payloads() {
    let fake = FakeIncus::new();
    let _guard = EnvGuard::isolate(&fake);
    let home = fake.home_dir();
    let location = fake.root().join("custom-location.json");
    std::env::set_var("AIBOX_LOCATION_FILE", &location);

    assert_eq!(
        default_location_file_path(),
        clean_path(&location.to_string_lossy())
    );
    assert_eq!(default_system_path(), format!("{}/aibox", home.display()));
    assert_eq!(
        default_workspace_path(),
        format!("{}/aibox/workspaces", home.display())
    );
    assert_eq!(
        default_os_storage_path(),
        format!("{}/aibox/os-images", home.display())
    );

    fs::write(&location, br#"{"systemPath":"~/custom/aibox"}"#).expect("write location");
    assert_eq!(
        configured_system_path(),
        format!("{}/custom/aibox", home.display())
    );
    fs::write(&location, br#"{"systemPath":"relative/root"}"#).expect("write location");
    assert_eq!(
        configured_system_path(),
        format!("{}/relative/root", home.display())
    );
    fs::write(&location, br#"{"systemPath":"   "}"#).expect("write location");
    assert_eq!(
        configured_system_path(),
        format!("{}/aibox", home.display())
    );
    fs::write(&location, b"not json").expect("write location");
    assert_eq!(
        configured_system_path(),
        format!("{}/aibox", home.display())
    );

    let target = fake.root().join("saved").join("system");
    save_location_file(&target.to_string_lossy()).expect("save location");
    let saved: serde_json::Value =
        serde_json::from_slice(&fs::read(&location).expect("read location")).expect("valid JSON");
    assert_eq!(saved["systemPath"], clean_path(&target.to_string_lossy()));
    assert_eq!(
        configured_system_path(),
        clean_path(&target.to_string_lossy())
    );
}

#[test]
fn workspace_and_project_paths_reject_unsafe_inputs() {
    let fake = FakeIncus::new();
    let _guard = EnvGuard::isolate(&fake);
    // The fake Incus root lives under /dev/shm, which the workspace guard
    // intentionally blocks; point HOME at a regular /tmp directory instead.
    let home_dir = TempDir::new("path-home");
    std::env::set_var("HOME", home_dir.path());
    let home = home_dir.path().to_string_lossy().into_owned();

    assert!(resolve_workspace_path("", "box", "").is_err());
    assert!(resolve_workspace_path("relative", "box", "/base").is_err());
    for blocked in ["/", "/etc", "/home", "/usr/share", "/proc/self", &home] {
        assert!(
            resolve_workspace_path(blocked, "box", "/base").is_err(),
            "{blocked} must not be a shared location"
        );
    }
    for name in ["", ".", "..", "a/b", "a\0b", "  "] {
        assert!(
            resolve_workspace_path("/tmp/workspaces", name, "/base").is_err(),
            "{name:?} must not be an environment name"
        );
    }
    assert_eq!(
        resolve_workspace_path("~/my workspaces", "box", "/base").expect("tilde parent"),
        format!("{home}/my workspaces/box")
    );
    assert_eq!(
        resolve_workspace_path("", "box", "/base/workspaces").expect("default base"),
        "/base/workspaces/box"
    );

    assert_eq!(expand_tilde("~"), home);
    assert_eq!(
        expand_tilde_with_home("~/docs", Path::new("/custom/home")),
        "/custom/home/docs"
    );
    assert_eq!(
        expand_tilde_with_home("/abs/path", Path::new("/custom/home")),
        "/abs/path"
    );
    assert_eq!(normalized_path("  ", "/fallback"), clean_path("/fallback"));
    assert_eq!(
        normalized_path("~/notes", "/fallback"),
        format!("{home}/notes")
    );

    let project = TempDir::new("project-dir");
    let legacy = project.path().join(".aibox");
    fs::create_dir_all(&legacy).expect("create legacy dir");
    assert_eq!(
        resolve_project_aibox_dir(&project.path().to_string_lossy(), "/base"),
        legacy.to_string_lossy()
    );
    let standard = project.path().join("aibox");
    fs::create_dir_all(&standard).expect("create standard dir");
    assert_eq!(
        resolve_project_aibox_dir(&project.path().to_string_lossy(), "/base"),
        standard.to_string_lossy()
    );
    assert_eq!(
        resolve_project_aibox_dir(&standard.to_string_lossy(), "/base"),
        standard.to_string_lossy()
    );
    assert_eq!(
        resolve_project_aibox_dir("", "/base/workspace"),
        "/base/workspace/aibox"
    );

    assert_eq!(
        workspace_path_for("/base", &[("box", "/custom/box"), ("other", "")], "box"),
        "/custom/box"
    );
    assert_eq!(workspace_path_for("/base", &[], "box"), "/base/box");
}

#[test]
fn executable_lookup_requires_the_executable_bit() {
    let fake = FakeIncus::new();
    let bin = TempDir::new("path-bin");
    fs::write(bin.path().join("tool"), b"#!/bin/sh\n").expect("write tool");
    let runner = bin.path().join("runner");
    fs::write(&runner, b"#!/bin/sh\n").expect("write runner");
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&runner, fs::Permissions::from_mode(0o755)).expect("chmod runner");
    let _guard = PathEnvGuard::new(&fake, bin.path());

    assert_eq!(
        find_executable("tool"),
        Some(bin.path().join("tool").to_string_lossy().into_owned())
    );
    assert!(find_executable_binary("tool").is_none());
    assert_eq!(
        find_executable_binary("runner"),
        Some(runner.to_string_lossy().into_owned())
    );
    assert!(find_executable("does-not-exist").is_none());
    assert!(find_executable_binary("does-not-exist").is_none());
}

#[test]
fn atomic_write_with_can_abort_or_fail_without_touching_the_target() {
    let dir = TempDir::new("atomic-abort");
    let target: PathBuf = dir.path().join("state.json");
    fs::write(&target, b"original").expect("write original");

    let committed = atomic_write_with(&target, None, |file| {
        std::io::Write::write_all(file, b"updated")?;
        Ok(true)
    })
    .expect("commit");
    assert!(committed);
    assert_eq!(fs::read(&target).expect("read target"), b"updated");

    let aborted = atomic_write_with(&target, None, |file| {
        std::io::Write::write_all(file, b"discarded")?;
        Ok(false)
    })
    .expect("abort");
    assert!(!aborted);
    assert_eq!(fs::read(&target).expect("target intact"), b"updated");

    let failed = atomic_write_with(&target, None, |_file| {
        Err(std::io::Error::other("deliberate failure"))
    });
    assert!(failed.is_err());
    assert_eq!(fs::read(&target).expect("target intact"), b"updated");

    let leftovers: Vec<_> = fs::read_dir(dir.path())
        .expect("read dir")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".tmp."))
        .collect();
    assert!(
        leftovers.is_empty(),
        "no temporary files may survive: {leftovers:?}"
    );
}

#[test]
fn nearest_existing_helpers_walk_up_from_missing_paths() {
    let dir = TempDir::new("nearest");
    let nested = dir.path().join("a").join("b");
    fs::create_dir_all(&nested).expect("create nested");
    let missing = nested.join("missing").join("file.txt");
    assert_eq!(
        nearest_existing_path(&missing).as_deref(),
        Some(nested.as_path())
    );
    assert_eq!(
        nearest_existing_dir(&missing).as_deref(),
        Some(nested.as_path())
    );
    assert_eq!(
        nearest_existing_dir(&nested.join("regular")).as_deref(),
        Some(nested.as_path())
    );
    let file = dir.path().join("file.txt");
    fs::write(&file, b"x").expect("write file");
    assert_eq!(
        nearest_existing_path(&file).as_deref(),
        Some(file.as_path())
    );
    assert_eq!(nearest_existing_dir(&file).as_deref(), Some(dir.path()));
}

#[test]
fn env_guard_restores_a_key_recorded_by_set_after_unwinding() {
    let key = "AIBOX_TEST_ENVGUARD_PROBE";
    let previous = std::env::var_os(key);
    std::env::set_var(key, "original");

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut guard = EnvGuard::capture();
        guard.set(key, Some("mutated"));
        assert_eq!(std::env::var(key).as_deref(), Ok("mutated"));
        panic!("unwind so EnvGuard::drop restores the key");
    }));
    assert!(result.is_err(), "the probe must unwind");
    assert_eq!(
        std::env::var(key).as_deref(),
        Ok("original"),
        "a key set through EnvGuard must be restored after a panic"
    );

    match previous {
        Some(value) => std::env::set_var(key, value),
        None => std::env::remove_var(key),
    }
}
