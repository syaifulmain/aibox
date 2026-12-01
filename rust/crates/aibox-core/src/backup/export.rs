//! Backup export validation, compression selection, manifest/SHA-256 generation, and scheduled backups.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use chrono::{TimeZone, Utc};

use crate::backup::archive_scan::{scan_backup_archives_with_stats, ArchiveScanEntry};
use crate::backup::scripts::build_export_steps_with_options;
use crate::util::names::sanitize_name;
use crate::util::paths::atomic_write;
use crate::util::time::{format_utc_iso, now_compact_stamp};

pub const MANIFEST_VERSION: u32 = 1;
pub const DEFAULT_SCHEDULED_INTERVAL_SECS: i64 = 7 * 86_400;
pub const DEFAULT_SCHEDULED_KEEP: usize = 3;

/// Structured errors for backup export, manifest, and archive verification.
#[derive(Debug, Error)]
pub enum BackupError {
    #[error("Backup archive not found: {0}")]
    NotFound(String),
    #[error("Backup manifest is corrupt at '{path}': {reason}")]
    ManifestCorrupt { path: String, reason: String },
    #[error(
        "Backup archive '{file}' size mismatch: expected {expected} bytes, got {actual} bytes"
    )]
    SizeMismatch {
        file: String,
        expected: u64,
        actual: u64,
    },
    #[error("Backup archive '{file}' checksum mismatch: expected {expected}, got {actual}")]
    ChecksumMismatch {
        file: String,
        expected: String,
        actual: String,
    },
    #[error("Backup archive '{path}' is corrupt or truncated: {reason}")]
    ArchiveCorrupt { path: String, reason: String },
    #[error("I/O error on '{path}': {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

/// Supported compression codecs for backup archives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CompressionCodec {
    Gzip,
    Zstd,
}

impl CompressionCodec {
    /// Detects whether `zstd` is available in `PATH`; falls back to `Gzip`.
    pub fn detect() -> Self {
        static DETECTED_CODEC: OnceLock<CompressionCodec> = OnceLock::new();
        *DETECTED_CODEC.get_or_init(|| {
            if has_executable("zstd") {
                Self::Zstd
            } else {
                Self::Gzip
            }
        })
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Gzip => "tar.gz",
            Self::Zstd => "tar.zst",
        }
    }

    pub fn incus_flag(self) -> &'static str {
        match self {
            Self::Gzip => "gzip",
            Self::Zstd => "zstd",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gzip => "gzip",
            Self::Zstd => "zstd",
        }
    }

    pub fn from_path(path: &str) -> Self {
        if path.ends_with(".tar.zst") || path.ends_with(".zst") {
            Self::Zstd
        } else {
            Self::Gzip
        }
    }
}

fn has_executable(name: &str) -> bool {
    let Ok(path_var) = std::env::var("PATH") else {
        return false;
    };
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            if let Ok(out) = Command::new(&candidate).arg("--version").output() {
                if out.status.success() {
                    return true;
                }
            }
        }
    }
    false
}

/// Sidecar manifest written alongside a backup archive for integrity verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupManifest {
    pub version: u32,
    pub env_name: String,
    pub created_at: String,
    pub compression: String,
    pub archive_file: String,
    pub archive_sha256: String,
    pub archive_size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_archive_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_archive_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_archive_size_bytes: Option<u64>,
}

/// Returns the manifest sidecar path for `backup_file` (`<backup_file>.manifest.json`).
pub fn manifest_path_for(backup_file: &str) -> PathBuf {
    PathBuf::from(format!("{backup_file}.manifest.json"))
}

/// Free export destinations inside one backups directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveExportPaths {
    pub backup_file: String,
    /// Set only when the export includes the workspace archive.
    pub workspace_archive_file: Option<String>,
}

/// True when neither `archive` nor its manifest sidecar occupies the name.
fn is_archive_destination_free(archive: &Path) -> bool {
    !archive.exists() && !manifest_path_for(&archive.to_string_lossy()).exists()
}

/// Upper bound on suffix probing, so a directory that keeps answering `exists`
/// cannot spin this helper forever. The last candidate is returned as-is.
const MAX_ARCHIVE_NAME_SUFFIX: u64 = 1000;

/// Picks free destinations for a `<stem>.<extension>` export inside `dir`.
///
/// Two exports of the same environment inside one second share a stem, so the
/// helper walks `-2`, `-3`, ... until no archive or manifest of that name is
/// left behind. The first export keeps the plain stem, which preserves the
/// historical file name, and the workspace archive carries the same suffix as
/// its primary archive so the pair stays recognizable.
pub fn prepare_unique_archive_paths(
    dir: &Path,
    stem: &str,
    extension: &str,
    include_workspace: bool,
) -> ArchiveExportPaths {
    let mut suffix = 1u64;
    loop {
        let tag = if suffix == 1 {
            String::new()
        } else {
            format!("-{suffix}")
        };
        let backup = dir.join(format!("{stem}{tag}.{extension}"));
        let workspace =
            include_workspace.then(|| dir.join(format!("{stem}{tag}-workspace.{extension}")));
        if (is_archive_destination_free(&backup)
            && workspace.as_deref().is_none_or(is_archive_destination_free))
            || suffix >= MAX_ARCHIVE_NAME_SUFFIX
        {
            return ArchiveExportPaths {
                backup_file: backup.to_string_lossy().into_owned(),
                workspace_archive_file: workspace.map(|path| path.to_string_lossy().into_owned()),
            };
        }
        suffix = suffix.saturating_add(1);
    }
}

/// Builds and writes `<backup_file>.manifest.json` with SHA-256 digests and sizes.
pub fn write_backup_manifest(
    env_name: &str,
    backup_file: &str,
    workspace_archive_file: Option<&str>,
    compression: CompressionCodec,
    created_at_epoch: i64,
) -> Result<PathBuf, BackupError> {
    let backup_path = Path::new(backup_file);
    let meta = fs::metadata(backup_path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            BackupError::NotFound(backup_file.to_string())
        } else {
            BackupError::Io {
                path: backup_file.to_string(),
                source: e,
            }
        }
    })?;
    let archive_sha256 = sha256_file(backup_path)?;
    let archive_name = backup_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| backup_file.to_string());

    let (ws_file, ws_sha, ws_size) = match workspace_archive_file.filter(|s| !s.trim().is_empty()) {
        Some(ws_str) => {
            let ws_path = Path::new(ws_str);
            let ws_meta = fs::metadata(ws_path).map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    BackupError::NotFound(ws_str.to_string())
                } else {
                    BackupError::Io {
                        path: ws_str.to_string(),
                        source: e,
                    }
                }
            })?;
            let ws_digest = sha256_file(ws_path)?;
            let ws_name = ws_path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| ws_str.to_string());
            (Some(ws_name), Some(ws_digest), Some(ws_meta.len()))
        }
        None => (None, None, None),
    };

    let created_at = Utc
        .timestamp_opt(created_at_epoch, 0)
        .single()
        .map(format_utc_iso)
        .unwrap_or_default();

    let manifest = BackupManifest {
        version: MANIFEST_VERSION,
        env_name: env_name.to_string(),
        created_at,
        compression: compression.as_str().to_string(),
        archive_file: archive_name,
        archive_sha256,
        archive_size_bytes: meta.len(),
        workspace_archive_file: ws_file,
        workspace_archive_sha256: ws_sha,
        workspace_archive_size_bytes: ws_size,
    };

    let manifest_path = manifest_path_for(backup_file);
    let json =
        serde_json::to_string_pretty(&manifest).map_err(|e| BackupError::ManifestCorrupt {
            path: manifest_path.display().to_string(),
            reason: e.to_string(),
        })?;
    atomic_write(&manifest_path, json.as_bytes()).map_err(|e| BackupError::Io {
        path: manifest_path.display().to_string(),
        source: std::io::Error::other(e.to_string()),
    })?;
    Ok(manifest_path)
}

/// Validates preconditions for exporting an environment. Returns the sanitized name on success.
pub fn validate_export_request(busy: bool, name: &str, env_exists: bool) -> Result<String, String> {
    if busy {
        return Err("Another operation is already running.".to_string());
    }
    let clean = sanitize_name(name);
    if clean.is_empty() || !env_exists {
        return Err(format!("Environment '{name}' was not found."));
    }
    Ok(clean)
}

/// Policy for optional periodic backup exports tied to auto-snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledBackupPolicy {
    pub enabled: bool,
    pub interval_secs: i64,
    pub include_workspace: bool,
    pub keep_count: usize,
}

impl Default for ScheduledBackupPolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            interval_secs: DEFAULT_SCHEDULED_INTERVAL_SECS,
            include_workspace: true,
            keep_count: DEFAULT_SCHEDULED_KEEP,
        }
    }
}

/// Planned scheduled backup export and optional pruning of older backups.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledBackupPlan {
    pub env_name: String,
    pub backup_file: String,
    pub workspace_archive_file: String,
    pub compression: CompressionCodec,
    pub script: String,
    pub prune_archives: Vec<(String, String)>,
}

/// Returns `true` when `env_name` has no backup newer than `interval_secs` before `now_epoch`.
pub fn should_create_scheduled_backup(
    existing_archives: &[ArchiveScanEntry],
    env_name: &str,
    now_epoch: i64,
    interval_secs: i64,
) -> bool {
    let clamped_interval = interval_secs.clamp(3600, 365 * 86_400);
    let latest = existing_archives
        .iter()
        .filter(|a| a.env_name == env_name)
        .map(|a| a.mtime_secs)
        .max();
    match latest {
        None => true,
        Some(ts) => now_epoch.saturating_sub(ts) >= clamped_interval,
    }
}

/// Returns oldest `(filePath, workspaceArchivePath)` pairs for `env_name` exceeding `keep_count`.
pub fn scheduled_backups_to_prune(
    existing_archives: &[ArchiveScanEntry],
    env_name: &str,
    keep_count: usize,
) -> Vec<(String, String)> {
    let keep = keep_count.min(50);
    let mut matching: Vec<&ArchiveScanEntry> = existing_archives
        .iter()
        .filter(|a| a.env_name == env_name)
        .collect();
    // Sort newest first, then prune the tail beyond `keep`.
    matching.sort_by(|a, b| {
        b.mtime_secs
            .cmp(&a.mtime_secs)
            .then_with(|| a.file_name.cmp(&b.file_name))
    });
    if matching.len() <= keep {
        return Vec::new();
    }
    matching[keep..]
        .iter()
        .map(|a| (a.file_path.clone(), a.workspace_archive_path.clone()))
        .collect()
}

/// Evaluates whether a periodic backup should run alongside auto-snapshot.
pub fn decide_scheduled_backup(
    env_name: &str,
    is_template: bool,
    auto_snapshot_enabled: bool,
    policy: &ScheduledBackupPolicy,
    backups_dir: &str,
    workspace_path: &str,
    now_epoch: i64,
) -> Option<ScheduledBackupPlan> {
    scheduled_backup_plan(
        env_name,
        is_template,
        auto_snapshot_enabled,
        policy,
        backups_dir,
        workspace_path,
        now_epoch,
        &now_compact_stamp(),
    )
}

/// Inner planner for scheduled backups, taking an explicit stamp for testability.
#[allow(clippy::too_many_arguments)]
fn scheduled_backup_plan(
    env_name: &str,
    is_template: bool,
    auto_snapshot_enabled: bool,
    policy: &ScheduledBackupPolicy,
    backups_dir: &str,
    workspace_path: &str,
    now_epoch: i64,
    stamp: &str,
) -> Option<ScheduledBackupPlan> {
    if !policy.enabled || !auto_snapshot_enabled || is_template || env_name.trim().is_empty() {
        return None;
    }
    let clean_name = sanitize_name(env_name);
    if clean_name.is_empty() {
        return None;
    }

    let (entries, _) = scan_backup_archives_with_stats(backups_dir);
    if !should_create_scheduled_backup(&entries, &clean_name, now_epoch, policy.interval_secs) {
        return None;
    }

    let compression = CompressionCodec::detect();
    let ext = compression.extension();
    let include_workspace = policy.include_workspace
        && !workspace_path.trim().is_empty()
        && Path::new(workspace_path).exists();
    let paths = prepare_unique_archive_paths(
        Path::new(backups_dir),
        &format!("{clean_name}-{stamp}"),
        ext,
        include_workspace,
    );
    let backup_file = paths.backup_file;
    let ws_archive_file = paths.workspace_archive_file.unwrap_or_default();

    let mut script = build_export_steps_with_options(
        &clean_name,
        &backup_file,
        workspace_path,
        &ws_archive_file,
        compression,
        true,
    );
    script.push_str("\necho '@@STAGE:100:Scheduled backup export complete.'\n");

    // Reserve one slot for the new backup being created.
    let keep_existing = policy.keep_count.saturating_sub(1);
    let prune_archives = scheduled_backups_to_prune(&entries, &clean_name, keep_existing);

    Some(ScheduledBackupPlan {
        env_name: clean_name,
        backup_file,
        workspace_archive_file: ws_archive_file,
        compression,
        script,
        prune_archives,
    })
}

/// Computes the lowercase hex SHA-256 digest of a byte slice.
pub fn sha256_bytes(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize_hex()
}

/// Streams `path` in 64 KiB chunks and returns its lowercase hex SHA-256 digest.
pub fn sha256_file(path: &Path) -> Result<String, BackupError> {
    let mut file = File::open(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            BackupError::NotFound(path.display().to_string())
        } else {
            BackupError::Io {
                path: path.display().to_string(),
                source: e,
            }
        }
    })?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = file.read(&mut buf).map_err(|e| BackupError::Io {
            path: path.display().to_string(),
            source: e,
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize_hex())
}

/// Helper to convert `ArchiveScanEntry` slice from JSON values if needed by callers.
pub fn entries_from_values(values: &[Value]) -> Vec<ArchiveScanEntry> {
    values
        .iter()
        .filter_map(|v| serde_json::from_value::<ArchiveScanEntry>(v.clone()).ok())
        .collect()
}

struct Sha256 {
    state: [u32; 8],
    bit_len: u64,
    buffer: [u8; 64],
    buffer_len: usize,
}

impl Sha256 {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            bit_len: 0,
            buffer: [0; 64],
            buffer_len: 0,
        }
    }

    fn update(&mut self, data: &[u8]) {
        self.bit_len = self.bit_len.wrapping_add((data.len() as u64) * 8);
        let mut offset = 0;
        if self.buffer_len > 0 {
            let need = 64 - self.buffer_len;
            let take = need.min(data.len());
            self.buffer[self.buffer_len..self.buffer_len + take].copy_from_slice(&data[..take]);
            self.buffer_len += take;
            offset += take;
            if self.buffer_len == 64 {
                let block = self.buffer;
                self.compress(&block);
                self.buffer_len = 0;
            }
        }
        while offset + 64 <= data.len() {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[offset..offset + 64]);
            self.compress(&block);
            offset += 64;
        }
        if offset < data.len() {
            let rem = data.len() - offset;
            self.buffer[..rem].copy_from_slice(&data[offset..]);
            self.buffer_len = rem;
        }
    }

    fn finalize_hex(mut self) -> String {
        self.buffer[self.buffer_len] = 0x80;
        self.buffer_len += 1;
        if self.buffer_len > 56 {
            for b in &mut self.buffer[self.buffer_len..] {
                *b = 0;
            }
            let block = self.buffer;
            self.compress(&block);
            self.buffer_len = 0;
        }
        for b in &mut self.buffer[self.buffer_len..56] {
            *b = 0;
        }
        self.buffer[56..64].copy_from_slice(&self.bit_len.to_be_bytes());
        let block = self.buffer;
        self.compress(&block);

        let mut out = String::with_capacity(64);
        for word in self.state {
            out.push_str(&format!("{word:08x}"));
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (i, chunk) in block.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*chunk);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for (i, &wi) in w.iter().enumerate() {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(Self::K[i])
                .wrapping_add(wi);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("aibox_export_{name}_{nanos}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    #[test]
    fn compression_codec_variants_cover_extensions_flags_and_paths() {
        assert_eq!(CompressionCodec::Gzip.extension(), "tar.gz");
        assert_eq!(CompressionCodec::Zstd.extension(), "tar.zst");
        assert_eq!(CompressionCodec::Gzip.incus_flag(), "gzip");
        assert_eq!(CompressionCodec::Zstd.incus_flag(), "zstd");
        assert_eq!(CompressionCodec::Gzip.as_str(), "gzip");
        assert_eq!(CompressionCodec::Zstd.as_str(), "zstd");
        assert_eq!(
            CompressionCodec::from_path("/backups/env.tar.zst"),
            CompressionCodec::Zstd
        );
        assert_eq!(
            CompressionCodec::from_path("/backups/env.zst"),
            CompressionCodec::Zstd
        );
        assert_eq!(
            CompressionCodec::from_path("/backups/env.tar.gz"),
            CompressionCodec::Gzip
        );
        assert_eq!(
            CompressionCodec::from_path("/backups/env.tar"),
            CompressionCodec::Gzip
        );
    }

    /// Runs only as a child process from the test below, where `PATH` has no `zstd`.
    #[test]
    fn compression_detect_falls_back_to_gzip_without_zstd() {
        if std::env::var_os("AIBOX_TEST_NO_ZSTD").is_none() {
            return;
        }
        assert_eq!(CompressionCodec::detect(), CompressionCodec::Gzip);
    }

    #[test]
    fn gzip_fallback_is_detected_in_a_fresh_process() {
        let dir = temp_dir("no-zstd");
        let empty_bin = dir.join("empty-bin");
        fs::create_dir_all(&empty_bin).expect("empty bin");
        let output = Command::new(std::env::current_exe().expect("test binary"))
            .arg("--exact")
            .arg("backup::export::tests::compression_detect_falls_back_to_gzip_without_zstd")
            .env("AIBOX_TEST_NO_ZSTD", "1")
            .env("PATH", &empty_bin)
            .output()
            .expect("spawn helper");
        assert!(
            output.status.success(),
            "helper failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_manifest_covers_optional_workspace_and_error_paths() {
        let dir = temp_dir("manifest-errors");
        let backup = dir.join("env.tar.gz");
        fs::write(&backup, b"archive bytes").expect("backup");
        let workspace = dir.join("env-workspace.tar.gz");
        fs::write(&workspace, b"workspace bytes").expect("workspace");
        let backup_text = backup.to_string_lossy().into_owned();

        let plain = write_backup_manifest(
            "env",
            &backup_text,
            None,
            CompressionCodec::Gzip,
            1_700_000_000,
        )
        .expect("manifest without workspace");
        let parsed: BackupManifest =
            serde_json::from_slice(&fs::read(&plain).expect("read manifest"))
                .expect("parse manifest");
        assert!(parsed.workspace_archive_file.is_none());
        assert!(parsed.workspace_archive_sha256.is_none());
        assert!(parsed.workspace_archive_size_bytes.is_none());

        let missing = dir.join("missing.tar.gz").to_string_lossy().into_owned();
        let err = write_backup_manifest(
            "env",
            &backup_text,
            Some(&missing),
            CompressionCodec::Gzip,
            1_700_000_000,
        )
        .expect_err("missing workspace archive");
        assert!(matches!(err, BackupError::NotFound(_)));

        let blocked = dir.join("blocked");
        fs::write(&blocked, b"file").expect("blocked parent");
        let blocked_ws = blocked.join("ws.tar.gz").to_string_lossy().into_owned();
        let err = write_backup_manifest(
            "env",
            &backup_text,
            Some(&blocked_ws),
            CompressionCodec::Gzip,
            1_700_000_000,
        )
        .expect_err("workspace metadata error");
        assert!(matches!(err, BackupError::Io { .. }));

        let blocked_backup = blocked.join("env.tar.gz").to_string_lossy().into_owned();
        let err = write_backup_manifest(
            "env",
            &blocked_backup,
            None,
            CompressionCodec::Gzip,
            1_700_000_000,
        )
        .expect_err("backup metadata error");
        assert!(matches!(err, BackupError::Io { .. }));

        let manifest_dir = dir.join("env2.tar.gz.manifest.json");
        fs::create_dir_all(&manifest_dir).expect("manifest directory");
        let backup2 = dir.join("env2.tar.gz");
        fs::write(&backup2, b"data").expect("backup2");
        let err = write_backup_manifest(
            "env",
            &backup2.to_string_lossy(),
            None,
            CompressionCodec::Gzip,
            1_700_000_000,
        )
        .expect_err("manifest write error");
        assert!(matches!(err, BackupError::Io { .. }));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scheduled_policy_and_decision_cover_retention_and_missing_workspace() {
        let defaults = ScheduledBackupPolicy::default();
        assert_eq!(defaults.interval_secs, DEFAULT_SCHEDULED_INTERVAL_SECS);
        assert_eq!(defaults.keep_count, DEFAULT_SCHEDULED_KEEP);
        assert!(defaults.include_workspace);
        assert!(!defaults.enabled);
        let policy = ScheduledBackupPolicy {
            enabled: true,
            ..defaults
        };

        let dir = temp_dir("scheduled");
        let backups_dir = dir.join("backups");
        fs::create_dir_all(&backups_dir).expect("backups");
        let missing_workspace = dir.join("missing-workspace").to_string_lossy().into_owned();
        let backups_text = backups_dir.to_string_lossy().into_owned();
        let now = 1_700_000_000;

        let plan = decide_scheduled_backup(
            "env",
            false,
            true,
            &policy,
            &backups_text,
            &missing_workspace,
            now,
        )
        .expect("scheduled plan");
        assert!(plan.workspace_archive_file.is_empty());
        assert_eq!(plan.env_name, "env");
        assert!(plan.script.contains("Scheduled backup export complete."));

        let archive = backups_dir.join("env-20260101-000000.tar.gz");
        fs::write(&archive, b"archive").expect("archive");
        let modified = SystemTime::UNIX_EPOCH
            .checked_add(Duration::from_secs(now as u64 - 60))
            .expect("mtime");
        std::fs::OpenOptions::new()
            .write(true)
            .open(&archive)
            .expect("open archive")
            .set_modified(modified)
            .expect("set mtime");
        assert!(
            decide_scheduled_backup(
                "env",
                false,
                true,
                &policy,
                &backups_text,
                &missing_workspace,
                now,
            )
            .is_none(),
            "a recent backup must suppress a new one"
        );

        let values = vec![serde_json::json!({
            "fileName": "env-20260101-000000.tar.gz",
            "filePath": archive.to_string_lossy(),
            "envName": "env",
            "sizeBytes": 7,
            "sizeDisplay": "7 B",
            "createdAt": "2026-01-01 00:00",
            "mtimeSecs": now - 60,
            "hasWorkspaceArchive": false,
            "workspaceArchivePath": "",
            "workspaceArchiveSizeDisplay": ""
        })];
        assert_eq!(entries_from_values(&values).len(), 1);
        assert!(entries_from_values(&[serde_json::json!({"fileName": 9})]).is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sha256_helpers_cover_missing_files_read_errors_and_chunk_boundaries() {
        let err = sha256_file(Path::new("/nonexistent/aibox-export.tar.gz"))
            .expect_err("missing archive");
        assert!(matches!(err, BackupError::NotFound(_)));

        let dir = temp_dir("sha256");
        let err = sha256_file(&dir).expect_err("directory is not readable as a file");
        assert!(matches!(err, BackupError::Io { .. }));

        assert_eq!(
            sha256_bytes(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_bytes(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        for len in [1usize, 55, 56, 57, 63, 64, 65, 200] {
            assert_eq!(sha256_bytes(&vec![0x5a; len]).len(), 64);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unique_archive_paths_keep_the_first_name_and_suffix_collisions() {
        let dir = temp_dir("unique_paths");
        let stem = "dev-20261201-011214";

        let first = prepare_unique_archive_paths(&dir, stem, "tar.gz", true);
        assert_eq!(
            first.backup_file,
            dir.join(format!("{stem}.tar.gz")).to_string_lossy()
        );
        assert_eq!(
            first.workspace_archive_file.as_deref(),
            Some(
                dir.join(format!("{stem}-workspace.tar.gz"))
                    .to_string_lossy()
                    .as_ref()
            )
        );

        fs::write(&first.backup_file, b"first").expect("first archive");
        let second = prepare_unique_archive_paths(&dir, stem, "tar.gz", true);
        assert_eq!(
            second.backup_file,
            dir.join(format!("{stem}-2.tar.gz")).to_string_lossy()
        );
        assert_eq!(
            second.workspace_archive_file.as_deref(),
            Some(
                dir.join(format!("{stem}-2-workspace.tar.gz"))
                    .to_string_lossy()
                    .as_ref()
            )
        );

        fs::write(&second.backup_file, b"second").expect("second archive");
        let third = prepare_unique_archive_paths(&dir, stem, "tar.gz", true);
        assert_eq!(
            third.backup_file,
            dir.join(format!("{stem}-3.tar.gz")).to_string_lossy()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unique_archive_paths_skip_taken_workspace_and_manifest_names() {
        let dir = temp_dir("unique_paths_sidecars");
        let stem = "lab-20261201-011214";
        let extension = "tar.zst";

        // A workspace pair left behind by an earlier export keeps the stem busy
        // even though the primary archive is gone.
        fs::write(dir.join(format!("{stem}-workspace.{extension}")), b"ws")
            .expect("workspace archive");
        let after_workspace = prepare_unique_archive_paths(&dir, stem, extension, true);
        assert_eq!(
            after_workspace.backup_file,
            dir.join(format!("{stem}-2.{extension}")).to_string_lossy()
        );

        // A lone manifest sidecar also blocks the name.
        let blocked = dir.join(format!("{stem}-2.{extension}"));
        fs::write(manifest_path_for(&blocked.to_string_lossy()), b"{}").expect("manifest");
        let after_manifest = prepare_unique_archive_paths(&dir, stem, extension, true);
        assert_eq!(
            after_manifest.backup_file,
            dir.join(format!("{stem}-3.{extension}")).to_string_lossy()
        );

        let without_workspace =
            prepare_unique_archive_paths(&dir, "tpl-20261201-011214", extension, false);
        assert_eq!(without_workspace.workspace_archive_file, None);
        assert_eq!(
            without_workspace.backup_file,
            dir.join(format!("tpl-20261201-011214.{extension}"))
                .to_string_lossy()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scheduled_backup_plan_uses_unique_archive_names() {
        let dir = temp_dir("scheduled-unique");
        let backups = dir.join("backups");
        fs::create_dir_all(&backups).expect("mkdir backups");
        let workspace = dir.join("ws");
        fs::create_dir_all(&workspace).expect("mkdir workspace");
        let stamp = "20261201-011214";
        let ext = CompressionCodec::detect().extension();
        let primary = backups.join(format!("dev-20261201-011214.{ext}"));
        let companion = backups.join(format!("dev-20261201-011214-workspace.{ext}"));
        fs::write(&primary, b"archive").expect("write primary");
        fs::write(&companion, b"workspace").expect("write companion");
        fs::write(
            backups.join(format!("dev-20261201-011214.{ext}.manifest.json")),
            b"{}",
        )
        .expect("write manifest");

        let policy = ScheduledBackupPolicy {
            enabled: true,
            interval_secs: 3600,
            include_workspace: true,
            keep_count: 3,
        };
        let plan = scheduled_backup_plan(
            "dev",
            false,
            true,
            &policy,
            &backups.to_string_lossy(),
            &workspace.to_string_lossy(),
            10_000_000_000,
            stamp,
        )
        .expect("plan");
        assert_eq!(
            Path::new(&plan.backup_file),
            backups.join(format!("dev-20261201-011214-2.{ext}"))
        );
        assert_eq!(
            Path::new(&plan.workspace_archive_file),
            backups.join(format!("dev-20261201-011214-2-workspace.{ext}"))
        );
        assert!(plan.script.contains("dev-20261201-011214-2."));
        assert!(plan.script.contains("dev-20261201-011214-2-workspace."));

        let no_workspace_policy = ScheduledBackupPolicy {
            include_workspace: false,
            ..policy
        };
        let plan2 = scheduled_backup_plan(
            "dev",
            false,
            true,
            &no_workspace_policy,
            &backups.to_string_lossy(),
            &workspace.to_string_lossy(),
            10_000_000_000,
            stamp,
        )
        .expect("plan2");
        assert!(plan2.workspace_archive_file.is_empty());
        assert_eq!(
            Path::new(&plan2.backup_file),
            backups.join(format!("dev-20261201-011214-2.{ext}"))
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
