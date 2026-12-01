//! Backup import validation, manifest verification, and archive deletion.

use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use crate::backup::export::{
    manifest_path_for, sha256_file, BackupError, BackupManifest, MANIFEST_VERSION,
};
use crate::util::names::sanitize_name;

/// Returns `true` when a tar member name cannot escape the extraction root.
///
/// Absolute names, NUL bytes, and any `..` path component are rejected. This is
/// the Rust mirror of the shell guard used before workspace extraction.
pub fn is_safe_archive_member(name: &str) -> bool {
    if name.is_empty() || name.contains('\0') || name.starts_with('/') {
        return false;
    }
    !name.split('/').any(|segment| segment == "..")
}

/// Returns every member name from `names` that must not be extracted.
pub fn unsafe_archive_members(names: &[String]) -> Vec<String> {
    names
        .iter()
        .filter(|name| !is_safe_archive_member(name))
        .cloned()
        .collect()
}

/// Result of verifying a backup archive (and optional workspace archive) before import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveVerification {
    pub manifest_present: bool,
    pub archive_sha256: String,
    pub workspace_sha256: Option<String>,
}

/// Parses and validates a manifest payload. Shared by the file reader and the
/// fuzz entry point so both exercise identical validation.
fn parse_manifest_text(raw: &str, manifest_path: &Path) -> Result<BackupManifest, BackupError> {
    let manifest: BackupManifest =
        serde_json::from_str(raw).map_err(|e| BackupError::ManifestCorrupt {
            path: manifest_path.display().to_string(),
            reason: e.to_string(),
        })?;
    if manifest.version == 0 || manifest.version > MANIFEST_VERSION {
        return Err(BackupError::ManifestCorrupt {
            path: manifest_path.display().to_string(),
            reason: format!("unsupported manifest version {}", manifest.version),
        });
    }
    if manifest.archive_sha256.len() != 64
        || !manifest
            .archive_sha256
            .bytes()
            .all(|b| b.is_ascii_hexdigit())
    {
        return Err(BackupError::ManifestCorrupt {
            path: manifest_path.display().to_string(),
            reason: "invalid archiveSha256 digest".to_string(),
        });
    }
    Ok(manifest)
}

/// Reads `<backup_file>.manifest.json` if it exists. Returns `Ok(None)` for legacy archives without a manifest.
pub fn read_backup_manifest(backup_file: &str) -> Result<Option<BackupManifest>, BackupError> {
    let manifest_path = manifest_path_for(backup_file);
    if !manifest_path.exists() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&manifest_path).map_err(|e| BackupError::Io {
        path: manifest_path.display().to_string(),
        source: e,
    })?;
    parse_manifest_text(&raw, &manifest_path).map(Some)
}

/// Byte-slice entry point for `rust/fuzz`; invalid UTF-8 is treated as a
/// corrupt (or absent) manifest rather than a panic.
#[cfg(feature = "fuzzing")]
pub fn read_backup_manifest_bytes_for_fuzz(
    data: &[u8],
) -> Result<Option<BackupManifest>, BackupError> {
    let Ok(raw) = std::str::from_utf8(data) else {
        return Ok(None);
    };
    parse_manifest_text(raw, Path::new("fuzz.manifest.json")).map(Some)
}

/// Byte-slice entry point for `rust/fuzz`; checks the same magic and
/// truncation rules as `verify_legacy_archive_header` without touching disk.
#[cfg(feature = "fuzzing")]
pub fn validate_legacy_archive_header_for_fuzz(
    archive_name: &str,
    header: &[u8],
) -> Result<(), BackupError> {
    validate_legacy_archive_header(archive_name, header)
}

fn verify_file_against_expected(
    path_str: &str,
    expected_size: u64,
    expected_sha256: &str,
) -> Result<String, BackupError> {
    let p = Path::new(path_str);
    let meta = fs::metadata(p).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            BackupError::NotFound(path_str.to_string())
        } else {
            BackupError::Io {
                path: path_str.to_string(),
                source: e,
            }
        }
    })?;
    if meta.len() != expected_size {
        return Err(BackupError::SizeMismatch {
            file: path_str.to_string(),
            expected: expected_size,
            actual: meta.len(),
        });
    }
    let actual_sha = sha256_file(p)?;
    if !actual_sha.eq_ignore_ascii_case(expected_sha256) {
        return Err(BackupError::ChecksumMismatch {
            file: path_str.to_string(),
            expected: expected_sha256.to_ascii_lowercase(),
            actual: actual_sha,
        });
    }
    Ok(actual_sha)
}

/// Validates the leading bytes of a legacy archive against the magic implied by
/// its file name. Pure so the file reader and the fuzz entry point share the
/// exact same rules, including short (truncated) headers.
fn validate_legacy_archive_header(path_str: &str, header: &[u8]) -> Result<(), BackupError> {
    if header.is_empty() {
        return Err(BackupError::ArchiveCorrupt {
            path: path_str.to_string(),
            reason: "archive file is empty (0 bytes)".to_string(),
        });
    }
    if (path_str.ends_with(".tar.zst") || path_str.ends_with(".zst"))
        && (header.len() < 4 || header[..4] != [0x28, 0xb5, 0x2f, 0xfd])
    {
        return Err(BackupError::ArchiveCorrupt {
            path: path_str.to_string(),
            reason: "invalid zstd archive header".to_string(),
        });
    } else if (path_str.ends_with(".tar.gz") || path_str.ends_with(".gz"))
        && (header.len() < 2 || header[0] != 0x1f || header[1] != 0x8b)
    {
        return Err(BackupError::ArchiveCorrupt {
            path: path_str.to_string(),
            reason: "invalid gzip archive header".to_string(),
        });
    }
    Ok(())
}

fn verify_legacy_archive_header(path_str: &str) -> Result<(), BackupError> {
    let p = Path::new(path_str);
    let meta = fs::metadata(p).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            BackupError::NotFound(path_str.to_string())
        } else {
            BackupError::Io {
                path: path_str.to_string(),
                source: e,
            }
        }
    })?;
    if meta.len() == 0 {
        // Fail before opening so an unreadable empty path still reports corruption.
        return validate_legacy_archive_header(path_str, &[]);
    }
    let mut f = File::open(p).map_err(|e| BackupError::Io {
        path: path_str.to_string(),
        source: e,
    })?;
    let mut magic = [0u8; 4];
    let n = f.read(&mut magic).map_err(|e| BackupError::Io {
        path: path_str.to_string(),
        source: e,
    })?;
    validate_legacy_archive_header(path_str, &magic[..n])
}

/// Verifies `backup_file` (and optional `workspace_archive_file`) against its manifest + SHA-256
/// checksum when present, or checks legacy archive headers when no manifest exists.
pub fn verify_backup_archive(
    backup_file: &str,
    workspace_archive_file: &str,
) -> Result<ArchiveVerification, BackupError> {
    let clean_backup = backup_file.trim();
    if clean_backup.is_empty() {
        return Err(BackupError::NotFound(String::new()));
    }
    if !Path::new(clean_backup).exists() {
        return Err(BackupError::NotFound(clean_backup.to_string()));
    }

    let manifest_opt = read_backup_manifest(clean_backup)?;
    if let Some(manifest) = manifest_opt {
        let archive_sha = verify_file_against_expected(
            clean_backup,
            manifest.archive_size_bytes,
            &manifest.archive_sha256,
        )?;
        let clean_ws = workspace_archive_file.trim();
        let ws_sha = if !clean_ws.is_empty() {
            match (
                manifest.workspace_archive_size_bytes,
                manifest.workspace_archive_sha256.as_deref(),
            ) {
                (Some(exp_size), Some(exp_sha)) => {
                    Some(verify_file_against_expected(clean_ws, exp_size, exp_sha)?)
                }
                _ => {
                    verify_legacy_archive_header(clean_ws)?;
                    None
                }
            }
        } else {
            None
        };
        return Ok(ArchiveVerification {
            manifest_present: true,
            archive_sha256: archive_sha,
            workspace_sha256: ws_sha,
        });
    }

    verify_legacy_archive_header(clean_backup)?;
    let clean_ws = workspace_archive_file.trim();
    if !clean_ws.is_empty() {
        verify_legacy_archive_header(clean_ws)?;
    }

    Ok(ArchiveVerification {
        manifest_present: false,
        archive_sha256: String::new(),
        workspace_sha256: None,
    })
}

/// Validates preconditions for importing a backup archive. Returns `(target_name, clean_backup, clean_ws_archive)`.
pub fn validate_import_request(
    busy: bool,
    new_name: &str,
    target_exists: bool,
    backup_file: &str,
    workspace_archive_file: &str,
    demo_mode: bool,
) -> Result<(String, String, String), String> {
    if busy {
        return Err("Another operation is already running.".to_string());
    }
    let target_name = sanitize_name(new_name);
    if target_name.is_empty() {
        return Err("New environment name is invalid.".to_string());
    }
    if target_exists {
        return Err(format!("Environment '{target_name}' already exists."));
    }
    let clean_backup = backup_file.trim().to_string();
    if clean_backup.is_empty() {
        return Err("Backup archive path is required.".to_string());
    }
    if !demo_mode && !Path::new(&clean_backup).exists() {
        return Err(format!("Backup archive not found: {clean_backup}"));
    }
    let clean_ws_archive = workspace_archive_file.trim().to_string();
    Ok((target_name, clean_backup, clean_ws_archive))
}

/// Deletes a backup archive, its optional workspace archive, and its manifest sidecar from disk.
pub fn delete_backup_files(backup_file: &str, workspace_archive_file: &str) {
    let b = backup_file.trim();
    if !b.is_empty() {
        let _ = fs::remove_file(b);
        let _ = fs::remove_file(manifest_path_for(b));
    }
    let w = workspace_archive_file.trim();
    if !w.is_empty() {
        let _ = fs::remove_file(w);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_member_names_are_validated_lexically() {
        for safe in ["./ok", "a/b.txt", "dir/", "...", "a..b/c.d", ".hidden"] {
            assert!(is_safe_archive_member(safe), "expected safe: {safe:?}");
        }
        for unsafe_name in [
            "",
            "..",
            "../escape.txt",
            "/abs",
            "/etc/passwd",
            "a/../b",
            "a/..",
            "./../x",
            "a\0b",
        ] {
            assert!(
                !is_safe_archive_member(unsafe_name),
                "expected unsafe: {unsafe_name:?}"
            );
        }
    }

    #[test]
    fn unsafe_member_filter_preserves_order() {
        let names = vec![
            "ok.txt".to_string(),
            "../escape".to_string(),
            "dir/ok".to_string(),
            "/abs".to_string(),
        ];
        assert_eq!(
            unsafe_archive_members(&names),
            vec!["../escape".to_string(), "/abs".to_string()]
        );
    }

    struct Scratch(std::path::PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("aibox-import-{tag}-{}-{seq}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create scratch dir");
            Self(path)
        }

        fn file(&self, name: &str) -> String {
            self.0.join(name).to_string_lossy().into_owned()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn manifest(archive: &str, sha: &str, size: u64) -> serde_json::Value {
        serde_json::json!({
            "version": MANIFEST_VERSION,
            "envName": "box",
            "createdAt": "2026-11-29T00:00:00Z",
            "compression": "gzip",
            "archiveFile": archive,
            "archiveSha256": sha,
            "archiveSizeBytes": size,
        })
    }

    fn write_manifest(archive: &str, value: &serde_json::Value) {
        fs::write(
            manifest_path_for(archive),
            serde_json::to_string(value).expect("serialize manifest"),
        )
        .expect("write manifest");
    }

    #[test]
    fn legacy_header_validation_accepts_gzip_and_zstd_and_rejects_truncation() {
        let scratch = Scratch::new("magic");
        let gzip = scratch.file("archive.tar.gz");
        fs::write(&gzip, [0x1f, 0x8b, 0x08, 0x00]).expect("write gzip");
        assert!(
            !verify_backup_archive(&gzip, "")
                .expect("gzip header")
                .manifest_present
        );

        let zstd = scratch.file("archive.tar.zst");
        fs::write(&zstd, [0x28, 0xb5, 0x2f, 0xfd]).expect("write zstd");
        assert!(verify_backup_archive(&zstd, "").is_ok());

        let empty = scratch.file("empty.tar.gz");
        fs::write(&empty, b"").expect("write empty");
        assert!(matches!(
            verify_backup_archive(&empty, ""),
            Err(BackupError::ArchiveCorrupt { .. })
        ));

        let short_gzip = scratch.file("short.tar.gz");
        fs::write(&short_gzip, [0x1f]).expect("write short gzip");
        let short_zstd = scratch.file("short.tar.zst");
        fs::write(&short_zstd, [0x28, 0xb5]).expect("write short zstd");
        let wrong = scratch.file("wrong.tar.gz");
        fs::write(&wrong, b"plain-text").expect("write wrong magic");
        for path in [&short_gzip, &short_zstd, &wrong] {
            assert!(
                matches!(
                    verify_backup_archive(path, ""),
                    Err(BackupError::ArchiveCorrupt { .. })
                ),
                "{path} must be rejected"
            );
        }
        assert!(matches!(
            verify_backup_archive("   ", ""),
            Err(BackupError::NotFound(_))
        ));
        assert!(matches!(
            verify_backup_archive(&scratch.file("missing.tar.gz"), ""),
            Err(BackupError::NotFound(_))
        ));
    }

    #[test]
    fn manifest_verification_checks_both_archives_and_reports_mismatches() {
        let scratch = Scratch::new("manifest");
        let archive = scratch.file("archive.tar.gz");
        let workspace = scratch.file("workspace.tar.gz");
        let payload = b"archive-bytes";
        let ws_payload = b"workspace-bytes";
        fs::write(&archive, payload).expect("write archive");
        fs::write(&workspace, ws_payload).expect("write workspace");

        let sha = sha256_file(std::path::Path::new(&archive)).expect("archive digest");
        let ws_sha = sha256_file(std::path::Path::new(&workspace)).expect("workspace digest");
        let mut doc = manifest(&archive, &sha, payload.len() as u64);
        doc["workspaceArchiveFile"] = serde_json::json!("workspace.tar.gz");
        doc["workspaceArchiveSha256"] = serde_json::json!(ws_sha);
        doc["workspaceArchiveSizeBytes"] = serde_json::json!(ws_payload.len());
        write_manifest(&archive, &doc);

        let verified = verify_backup_archive(&archive, &workspace).expect("verified archives");
        assert!(verified.manifest_present);
        assert_eq!(verified.archive_sha256, sha);
        assert_eq!(verified.workspace_sha256.as_deref(), Some(ws_sha.as_str()));

        doc["archiveSizeBytes"] = serde_json::json!(payload.len() + 1);
        write_manifest(&archive, &doc);
        assert!(matches!(
            verify_backup_archive(&archive, &workspace),
            Err(BackupError::SizeMismatch { .. })
        ));

        doc["archiveSizeBytes"] = serde_json::json!(payload.len());
        doc["archiveSha256"] = serde_json::json!("0".repeat(64));
        write_manifest(&archive, &doc);
        assert!(matches!(
            verify_backup_archive(&archive, &workspace),
            Err(BackupError::ChecksumMismatch { .. })
        ));

        doc["archiveSha256"] = serde_json::json!(sha.to_uppercase());
        doc["workspaceArchiveSizeBytes"] = serde_json::json!(ws_payload.len() + 1);
        write_manifest(&archive, &doc);
        assert!(matches!(
            verify_backup_archive(&archive, &workspace),
            Err(BackupError::SizeMismatch { .. })
        ));
        // The manifest fields are absent: the workspace archive falls back to header checks.
        fs::write(&workspace, [0x1f, 0x8b, 0x08, 0x00]).expect("write valid gzip workspace");
        let legacy_doc = manifest(&archive, &sha, payload.len() as u64);
        write_manifest(&archive, &legacy_doc);
        let verified =
            verify_backup_archive(&archive, &workspace).expect("legacy workspace header");
        assert!(verified.workspace_sha256.is_none());
        assert!(matches!(
            verify_backup_archive(&archive, &scratch.file("missing-ws.tar.gz")),
            Err(BackupError::NotFound(_))
        ));
    }

    #[test]
    fn corrupt_manifests_fail_without_panicking() {
        let scratch = Scratch::new("badmanifest");
        let archive = scratch.file("archive.tar.gz");
        fs::write(&archive, b"payload").expect("write archive");
        let sidecar = manifest_path_for(&archive);

        for raw in [b"not-json".as_slice(), b"[]".as_slice(), b"{}".as_slice()] {
            fs::write(&sidecar, raw).expect("write corrupt manifest");
            assert!(matches!(
                read_backup_manifest(&archive),
                Err(BackupError::ManifestCorrupt { .. })
            ));
        }
        fs::write(&sidecar, [0xff, 0xfe, 0x00]).expect("write invalid UTF-8");
        assert!(read_backup_manifest(&archive).is_err());

        let mut doc = manifest(&archive, &"0".repeat(64), 7);
        doc["version"] = serde_json::json!(0);
        fs::write(&sidecar, serde_json::to_string(&doc).expect("serialize")).expect("write");
        assert!(matches!(
            read_backup_manifest(&archive),
            Err(BackupError::ManifestCorrupt { .. })
        ));

        for bad_sha in ["xyz", &"g".repeat(64)] {
            doc["version"] = serde_json::json!(MANIFEST_VERSION);
            doc["archiveSha256"] = serde_json::json!(bad_sha);
            fs::write(&sidecar, serde_json::to_string(&doc).expect("serialize")).expect("write");
            assert!(matches!(
                read_backup_manifest(&archive),
                Err(BackupError::ManifestCorrupt { .. })
            ));
        }
    }

    #[test]
    fn import_validation_and_deletion_cover_every_guard() {
        let scratch = Scratch::new("delete");
        let archive = scratch.file("archive.tar.gz");
        let workspace = scratch.file("workspace.tar.gz");
        fs::write(&archive, b"payload").expect("write archive");
        fs::write(&workspace, b"payload").expect("write workspace");
        write_manifest(&archive, &manifest(&archive, &"0".repeat(64), 7));

        assert_eq!(
            validate_import_request(true, "box", false, &archive, "", false).unwrap_err(),
            "Another operation is already running."
        );
        assert_eq!(
            validate_import_request(false, "!!!", false, &archive, "", false).unwrap_err(),
            "New environment name is invalid."
        );
        assert_eq!(
            validate_import_request(false, "box", true, &archive, "", false).unwrap_err(),
            "Environment 'box' already exists."
        );
        assert_eq!(
            validate_import_request(false, "box", false, "  ", "", false).unwrap_err(),
            "Backup archive path is required."
        );
        assert!(
            validate_import_request(false, "box", false, &scratch.file("missing"), "", false)
                .unwrap_err()
                .starts_with("Backup archive not found:")
        );

        let (name, clean, clean_ws) = validate_import_request(
            false,
            "  box  ",
            false,
            &format!("  {archive}  "),
            "  ",
            true,
        )
        .expect("demo mode skips path existence");
        assert_eq!(name, "box");
        assert_eq!(clean, archive);
        assert_eq!(clean_ws, "");

        delete_backup_files(&archive, &workspace);
        assert!(!Path::new(&archive).exists());
        assert!(!Path::new(&workspace).exists());
        assert!(!manifest_path_for(&archive).exists());
    }
}
