//! Disk space checks and directory size calculation for backup operations.

use std::ffi::CString;
use std::fs;
use std::path::Path;

use serde_json::{json, Value};

use crate::backup::expand_tilde;
use crate::util::format::format_bytes;
use crate::util::json::to_json_compact;
use crate::util::paths::home_dir;
use crate::util::size::parse_size_bytes;

const SAFETY_MARGIN_BYTES: i64 = 100 * 1024 * 1024;
const DEMO_AVAILABLE_BYTES: i64 = 40 * 1024 * 1024 * 1024;
const FALLBACK_INSTANCE_BYTES: i64 = 512 * 1024 * 1024;

/// Checks whether `available_bytes` covers `required_bytes` plus a 100 MiB safety margin.
pub fn has_sufficient_disk_space(required_bytes: i64, available_bytes: i64) -> bool {
    if available_bytes < 0 || required_bytes < 0 {
        return false;
    }
    match required_bytes.checked_add(SAFETY_MARGIN_BYTES) {
        Some(needed) => available_bytes >= needed,
        None => false,
    }
}

fn dir_size_recursive(dir: &Path, total: &mut i64) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_file() {
            if let Ok(meta) = entry.metadata() {
                *total = total.saturating_add(meta.len() as i64);
            }
        } else if ft.is_dir() {
            dir_size_recursive(&entry.path(), total);
        }
    }
}

/// Walks `dir_path` without following symlinks and returns total regular-file bytes.
pub fn directory_size_bytes(dir_path: &str) -> i64 {
    if dir_path.is_empty() {
        return 0;
    }
    let root = Path::new(dir_path);
    let Ok(meta) = fs::metadata(root) else {
        return 0;
    };
    if meta.is_file() {
        return meta.len() as i64;
    }
    if !meta.is_dir() {
        return 0;
    }
    let mut total = 0i64;
    dir_size_recursive(root, &mut total);
    total
}

/// Returns available disk bytes for the filesystem containing `path` (walking up until an existing
/// ancestor is found), or `-1` on failure.
pub fn available_disk_bytes(path: &str) -> i64 {
    let mut probe = path.to_string();
    while !probe.is_empty() && !Path::new(&probe).exists() {
        let parent = Path::new(&probe)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_string_lossy()
            .into_owned();
        if parent == probe {
            break;
        }
        probe = parent;
    }
    if probe.is_empty() {
        return -1;
    }
    let Ok(c_path) = CString::new(probe) else {
        return -1;
    };
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) };
    if rc != 0 {
        return -1;
    }
    (stat.f_bavail as i64).saturating_mul(stat.f_frsize as i64)
}

/// Checks whether `backups_dir` has enough free space to export `env` (plus optional workspace).
pub fn check_export_space(
    disk_usage_bytes: i64,
    disk_usage_str: &str,
    workspace_path: &str,
    include_workspace: bool,
    demo_mode: bool,
    backups_dir: &str,
) -> Value {
    let mut instance_bytes = disk_usage_bytes;
    if instance_bytes <= 0 {
        instance_bytes = parse_size_bytes(disk_usage_str);
    }
    if instance_bytes <= 0 {
        instance_bytes = FALLBACK_INSTANCE_BYTES;
    }

    let mut workspace_bytes = 0i64;
    if include_workspace {
        let ws = expand_tilde(workspace_path.trim(), &home_dir());
        workspace_bytes = directory_size_bytes(&ws);
    }

    let estimated_bytes = instance_bytes.saturating_add(workspace_bytes);
    let available_bytes = if demo_mode {
        DEMO_AVAILABLE_BYTES
    } else {
        available_disk_bytes(backups_dir)
    };
    let ok = has_sufficient_disk_space(estimated_bytes, available_bytes);

    let available_display = if available_bytes >= 0 {
        format_bytes(available_bytes)
    } else {
        "Unknown".to_string()
    };
    let message = if !ok {
        let free_str = if available_bytes >= 0 {
            format_bytes(available_bytes)
        } else {
            "0 MB".to_string()
        };
        format!(
            "Insufficient disk space in {backups_dir} (needs {} + 100 MB margin, only {free_str} free).",
            format_bytes(estimated_bytes)
        )
    } else {
        String::new()
    };

    json!({
        "ok": ok,
        "estimatedBytes": estimated_bytes,
        "estimatedDisplay": format_bytes(estimated_bytes),
        "availableBytes": available_bytes,
        "availableDisplay": available_display,
        "message": message,
    })
}

pub fn check_export_space_json(
    disk_usage_bytes: i64,
    disk_usage_str: &str,
    workspace_path: &str,
    include_workspace: bool,
    demo_mode: bool,
    backups_dir: &str,
) -> String {
    to_json_compact(&check_export_space(
        disk_usage_bytes,
        disk_usage_str,
        workspace_path,
        include_workspace,
        demo_mode,
        backups_dir,
    ))
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(prefix: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "aibox-space-{prefix}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp dir");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn disk_space_requires_margin_and_rejects_negative_or_overflowing_inputs() {
        assert!(has_sufficient_disk_space(0, SAFETY_MARGIN_BYTES));
        assert!(!has_sufficient_disk_space(0, SAFETY_MARGIN_BYTES - 1));
        assert!(!has_sufficient_disk_space(-1, i64::MAX));
        assert!(!has_sufficient_disk_space(1_024, -1));
        // `required + margin` overflows for i64::MAX, so it can never fit.
        assert!(!has_sufficient_disk_space(i64::MAX, i64::MAX));
        assert!(has_sufficient_disk_space(
            i64::MAX - SAFETY_MARGIN_BYTES,
            i64::MAX
        ));
    }

    #[test]
    fn directory_size_sums_only_regular_files_and_skips_symlinks() {
        let dir = TempDir::new("size");
        let outside_dir = TempDir::new("size-outside");
        fs::write(dir.path().join("a.bin"), [0u8; 7]).expect("write a");
        let nested = dir.path().join("nested/deeper");
        fs::create_dir_all(&nested).expect("create nested");
        fs::write(nested.join("b.bin"), [0u8; 11]).expect("write b");
        let outside = outside_dir.path().join("outside.bin");
        fs::write(&outside, [0u8; 1_000]).expect("write outside");
        symlink(&outside, dir.path().join("file-link")).expect("file symlink");
        symlink(dir.path().join("nested"), dir.path().join("dir-link")).expect("dir symlink");
        symlink(dir.path().join("missing"), dir.path().join("dangling")).expect("dangling symlink");

        assert_eq!(directory_size_bytes(&dir.path().to_string_lossy()), 18);
        assert_eq!(directory_size_bytes(&outside.to_string_lossy()), 1_000);
        assert_eq!(directory_size_bytes(""), 0);
        assert_eq!(
            directory_size_bytes(&dir.path().join("missing").to_string_lossy()),
            0
        );
    }

    #[test]
    fn available_disk_bytes_handles_relative_and_root_paths() {
        let dir = TempDir::new("available");
        assert!(available_disk_bytes(&dir.path().to_string_lossy()) > 0);
        assert!(available_disk_bytes(&dir.path().join("not/created").to_string_lossy()) > 0);
        // A relative path that does not exist walks up to `.` instead of failing.
        assert!(available_disk_bytes("aibox-does-not-exist-123456") > 0);
        // The root has no non-empty parent, so the walk stops at `/`.
        assert!(available_disk_bytes("/") > 0);
        assert_eq!(available_disk_bytes(""), -1);
    }

    #[test]
    fn export_space_reports_demo_estimate_and_ignores_blank_workspace() {
        let report = check_export_space(1024, "", "   ", true, true, "/nowhere");
        assert_eq!(report["ok"], true);
        assert_eq!(report["estimatedBytes"].as_i64(), Some(1024));
        assert_eq!(report["estimatedDisplay"].as_str(), Some("1 KiB"));
        assert_eq!(
            report["availableBytes"].as_i64(),
            Some(DEMO_AVAILABLE_BYTES)
        );
        assert_eq!(report["availableDisplay"].as_str(), Some("40.0 GiB"));
        assert_eq!(report["message"].as_str(), Some(""));

        // A negative disk usage string falls back to the display string, then
        // to the conservative instance default when that does not parse.
        let from_display = check_export_space(-5, "1MiB", "", false, true, "/nowhere");
        assert_eq!(from_display["estimatedBytes"].as_i64(), Some(1024 * 1024));
        let from_default = check_export_space(-1, "   ", "", false, true, "/nowhere");
        assert_eq!(
            from_default["estimatedBytes"].as_i64(),
            Some(FALLBACK_INSTANCE_BYTES)
        );

        let json: serde_json::Value = serde_json::from_str(&check_export_space_json(
            1024, "", "", false, true, "/nowhere",
        ))
        .expect("space json parses");
        assert_eq!(json["ok"], true);
    }
}
