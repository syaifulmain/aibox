//! Regression: scratch directories must follow an explicit `TMPDIR`.
//!
//! CI points `TMPDIR` at an exec-capable mount because some containers mount
//! `/dev/shm` with `noexec`, which breaks the fake `incus` stubs the E2E tests
//! execute. `TempDir::new_preferred` used to ignore that override.

mod common;

use std::env;
use std::ffi::OsString;
use std::path::Path;

use common::TempDir;

fn restore_tmpdir(previous: Option<OsString>) {
    match previous {
        Some(value) => env::set_var("TMPDIR", value),
        None => env::remove_var("TMPDIR"),
    }
}

// Both branches share this single test so the process-wide `TMPDIR` override
// cannot race another test thread.
#[test]
fn preferred_temp_dir_follows_tmpdir_and_keeps_shm_default() {
    let base = TempDir::new("tmpdir-override");

    let previous = env::var_os("TMPDIR");
    env::set_var("TMPDIR", base.path());
    let follows_override = TempDir::new_preferred("preferred")
        .path()
        .starts_with(base.path());
    restore_tmpdir(previous);
    assert!(
        follows_override,
        "preferred scratch should live under TMPDIR {}",
        base.path().display()
    );

    let shm = Path::new("/dev/shm");
    if !shm.is_dir() {
        return;
    }
    let previous = env::var_os("TMPDIR");
    env::remove_var("TMPDIR");
    let uses_shm = TempDir::new_preferred("shm-default")
        .path()
        .starts_with(shm);
    restore_tmpdir(previous);
    assert!(uses_shm, "preferred scratch should default to /dev/shm");
}
