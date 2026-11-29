//! Behavioural backup integrity tests: archive cache fingerprints, manifest
//! SHA-256 sidecars, disk-space boundaries, orphan detection/cleanup, scheduled
//! backup retention, and hostile tar link targets.
//!
//! Everything runs against a unique `TempDir`, a real GNU `tar`, and a fake
//! `incus` on `PATH`; no network, Incus, btrfs, or desktop session is needed.

mod common;

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, UNIX_EPOCH};

use serde_json::{json, Value};

use aibox_core::backup::export::entries_from_values;
use aibox_core::backup::{
    available_disk_bytes, build_archive_guard_snippet, check_export_space, check_export_space_json,
    decide_scheduled_backup, detect_orphans, directory_size_bytes, execute_orphan_cleanup,
    import_environment_script, is_safe_archive_member, manifest_path_for, plan_orphan_cleanup,
    prepare_delete_orphan_as_admin, read_backup_manifest, scan_backup_archives_with_stats,
    scheduled_backups_to_prune, sha256_file, should_create_scheduled_backup,
    unsafe_archive_members, validate_export_request, validate_orphan_path, validate_orphan_request,
    verify_backup_archive, write_backup_manifest, ArchiveScanEntry, BackupError, CompressionCodec,
    OrphanCleanupMode, OrphanCleanupPlan, OrphanPlanItem, ScheduledBackupPolicy,
};

const MIB: i64 = 1024 * 1024;
const GIB: i64 = 1024 * MIB;
const DEMO_AVAILABLE_BYTES: i64 = 40 * GIB;
const SAFETY_MARGIN_BYTES: i64 = 100 * MIB;
const FALLBACK_INSTANCE_BYTES: i64 = 512 * MIB;

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn set_mtime(path: &Path, epoch_secs: u64) {
    let file = fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap_or_else(|e| panic!("open {} to set mtime: {e}", path.display()));
    let modified = UNIX_EPOCH + Duration::from_secs(epoch_secs);
    file.set_times(fs::FileTimes::new().set_modified(modified))
        .unwrap_or_else(|e| panic!("set mtime on {}: {e}", path.display()));
}

fn create_tar_gz(archive: &Path, root: &Path, members: &[&str]) {
    let output = Command::new("tar")
        .arg("-czf")
        .arg(archive)
        .arg("-C")
        .arg(root)
        .args(members)
        .output()
        .expect("run tar");
    assert!(
        output.status.success(),
        "tar create failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn gnu_sha256(path: &Path) -> String {
    let output = Command::new("sha256sum")
        .arg(path)
        .output()
        .expect("run sha256sum");
    assert!(output.status.success(), "sha256sum failed");
    String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .next()
        .expect("sha256sum output")
        .to_string()
}

fn stderr_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

// ---------------------------------------------------------------------------
// Archive scan cache
// ---------------------------------------------------------------------------

#[test]
fn archive_cache_rejects_rewritten_archive_with_same_size_and_mtime() {
    let dir = common::TempDir::new("cache-rewrite");
    let dir_text = text(dir.path());
    let archive = dir.path().join("dev-20261129-120000.tar.gz");

    fs::write(&archive, b"AAAA-instance-payload").expect("write first archive");
    set_mtime(&archive, 1_795_000_000);
    let (_, first) = scan_backup_archives_with_stats(&dir_text);
    assert_eq!((first.cache_hits, first.cache_misses), (0, 1));

    let index = fs::read_to_string(dir.path().join(".archive-index.json")).expect("index");
    assert!(index.contains("\"version\": 2"), "index: {index}");
    assert!(index.contains("contentHash"), "index: {index}");

    // Unchanged content must still be a hit, otherwise the fingerprint is useless.
    let (_, second) = scan_backup_archives_with_stats(&dir_text);
    assert_eq!((second.cache_hits, second.cache_misses), (1, 0));

    // Same length, same second-resolution mtime, different bytes.
    fs::write(&archive, b"BBBB-instance-payload").expect("rewrite archive");
    set_mtime(&archive, 1_795_000_000);
    let (entries, third) = scan_backup_archives_with_stats(&dir_text);
    assert_eq!(
        (third.cache_hits, third.cache_misses),
        (0, 1),
        "a rewritten archive with identical size and mtime must be re-read"
    );
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].env_name, "dev");
}

#[test]
fn archive_cache_discards_index_without_content_fingerprint() {
    let dir = common::TempDir::new("cache-legacy-index");
    let archive = dir.path().join("dev-20261129-120000.tar.gz");
    fs::write(&archive, b"legacy-index-payload").expect("write archive");
    set_mtime(&archive, 1_795_000_000);

    let meta = fs::metadata(&archive).expect("archive metadata");
    let legacy = json!({
        "version": 1,
        "entries": {
            "dev-20261129-120000.tar.gz": {
                "mtimeSecs": 1_795_000_000_i64,
                "sizeBytes": meta.len(),
                "envName": "stale-name",
                "createdAt": "1999-01-01 00:00"
            }
        }
    });
    fs::write(
        dir.path().join(".archive-index.json"),
        serde_json::to_string(&legacy).expect("serialize legacy index"),
    )
    .expect("write legacy index");

    let (entries, stats) = scan_backup_archives_with_stats(&text(dir.path()));
    assert_eq!((stats.cache_hits, stats.cache_misses), (0, 1));
    assert_eq!(entries.len(), 1);
    assert_eq!(
        entries[0].env_name, "dev",
        "pre-fingerprint cache must never supply metadata"
    );
}

// ---------------------------------------------------------------------------
// Manifest and SHA-256
// ---------------------------------------------------------------------------

#[test]
fn manifest_sha256_matches_gnu_sha256sum_and_verifies_workspace() {
    let dir = common::TempDir::new("manifest-hashes");
    let stage = dir.path().join("stage-ws");
    fs::create_dir_all(stage.join("sub")).expect("create stage");
    fs::write(stage.join("notes.txt"), b"workspace-notes").expect("write notes");
    fs::write(stage.join("sub/code.rs"), b"fn main() {}").expect("write code");

    let backups = dir.path().join("backups");
    fs::create_dir_all(&backups).expect("create backups");
    let instance = backups.join("dev-20261129-120000.tar.gz");
    let workspace = backups.join("dev-20261129-120000-workspace.tar.gz");
    create_tar_gz(&instance, &stage, &["."]);
    create_tar_gz(&workspace, &stage, &["."]);

    let manifest_file = write_backup_manifest(
        "dev",
        &text(&instance),
        Some(&text(&workspace)),
        CompressionCodec::Gzip,
        1_795_000_000,
    )
    .expect("write manifest");
    assert_eq!(manifest_file, manifest_path_for(&text(&instance)));
    assert_eq!(
        manifest_file.file_name().and_then(|n| n.to_str()),
        Some("dev-20261129-120000.tar.gz.manifest.json")
    );

    let manifest = read_backup_manifest(&text(&instance))
        .expect("read manifest")
        .expect("manifest present");
    assert_eq!(manifest.version, 1);
    assert_eq!(manifest.env_name, "dev");
    assert_eq!(manifest.compression, "gzip");
    assert_eq!(
        manifest.archive_file,
        instance.file_name().unwrap().to_string_lossy()
    );
    assert_eq!(
        manifest.archive_size_bytes,
        fs::metadata(&instance).unwrap().len()
    );
    assert_eq!(
        manifest.workspace_archive_file.as_deref(),
        workspace.file_name().and_then(|name| name.to_str())
    );
    assert_eq!(
        manifest.workspace_archive_size_bytes,
        Some(fs::metadata(&workspace).unwrap().len())
    );

    // Cross-check the in-house SHA-256 against GNU coreutils.
    assert_eq!(manifest.archive_sha256, gnu_sha256(&instance));
    assert_eq!(manifest.archive_sha256, sha256_file(&instance).unwrap());
    assert_eq!(
        manifest.workspace_archive_sha256.as_deref(),
        Some(gnu_sha256(&workspace).as_str())
    );

    let verified = verify_backup_archive(&text(&instance), &text(&workspace)).expect("verified");
    assert!(verified.manifest_present);
    assert_eq!(verified.archive_sha256, manifest.archive_sha256);
    assert_eq!(
        verified.workspace_sha256.as_deref(),
        manifest.workspace_archive_sha256.as_deref()
    );

    // Same-size tampering must fail on content, not only on length.
    let mut tampered = fs::read(&workspace).expect("read workspace archive");
    let last = tampered.len() - 1;
    tampered[last] ^= 0xff;
    fs::write(&workspace, &tampered).expect("write tampered archive");
    match verify_backup_archive(&text(&instance), &text(&workspace)).unwrap_err() {
        BackupError::ChecksumMismatch { file, .. } => assert_eq!(file, text(&workspace)),
        other => panic!("expected ChecksumMismatch, got {other:?}"),
    }

    // Truncation fails before hashing.
    fs::remove_file(&workspace).expect("remove workspace archive");
    match verify_backup_archive(&text(&instance), &text(&workspace)).unwrap_err() {
        BackupError::NotFound(path) => assert_eq!(path, text(&workspace)),
        other => panic!("expected NotFound, got {other:?}"),
    }

    // The writer refuses a missing archive instead of emitting a half manifest.
    match write_backup_manifest(
        "dev",
        &text(&dir.path().join("missing.tar.gz")),
        None,
        CompressionCodec::Gzip,
        1_795_000_000,
    )
    .unwrap_err()
    {
        BackupError::NotFound(path) => assert!(path.ends_with("missing.tar.gz")),
        other => panic!("expected NotFound, got {other:?}"),
    }
}

#[test]
fn shell_generated_manifest_round_trips_through_rust_parser() {
    let dir = common::TempDir::new("shell-manifest");
    let stage = dir.path().join("stage-ws");
    fs::create_dir_all(&stage).expect("create stage");
    fs::write(stage.join("payload.txt"), b"shell manifest payload").expect("write payload");

    let bin_dir = dir.path().join("bin");
    fs::create_dir_all(&bin_dir).expect("create bin");
    let incus = bin_dir.join("incus");
    fs::write(
        &incus,
        "#!/bin/sh\nif [ \"$1\" = \"export\" ]; then printf 'instance-export-bytes' > \"$3\"; fi\nexit 0\n",
    )
    .expect("write incus stub");
    fs::set_permissions(&incus, fs::Permissions::from_mode(0o755)).expect("chmod incus stub");

    let backups = dir.path().join("backups");
    fs::create_dir_all(&backups).expect("create backups");
    // A basename that needs both JSON escaping and shell quoting.
    let instance = backups.join("edge-env-20261129-120000 \"quoted\" \\back.tar.gz");
    let workspace = backups.join("edge-env-20261129-120000-workspace.tar.gz");

    let script = aibox_core::backup::export_environment_script_with_options(
        "edge-env",
        &text(&instance),
        &text(&stage),
        &text(&workspace),
        CompressionCodec::Gzip,
        true,
    );
    let path_var = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let output = Command::new("/bin/bash")
        .args(["-c", &script])
        .env("PATH", path_var)
        .output()
        .expect("run export script");
    assert!(
        output.status.success(),
        "export stderr: {}",
        stderr_text(&output)
    );

    let manifest = read_backup_manifest(&text(&instance))
        .expect("parse shell manifest")
        .expect("manifest exists");
    assert_eq!(manifest.env_name, "edge-env");
    assert_eq!(
        manifest.archive_file,
        instance.file_name().unwrap().to_string_lossy()
    );
    assert_eq!(manifest.archive_sha256, sha256_file(&instance).unwrap());
    assert_eq!(
        manifest.workspace_archive_sha256.as_deref(),
        Some(sha256_file(&workspace).unwrap().as_str())
    );
    verify_backup_archive(&text(&instance), &text(&workspace)).expect("shell manifest verifies");
}

#[test]
fn shell_generated_manifest_escapes_hostile_env_names() {
    let dir = common::TempDir::new("shell-manifest-hostile-names");
    let bin_dir = dir.path().join("bin");
    fs::create_dir_all(&bin_dir).expect("create stub bin dir");
    let incus = bin_dir.join("incus");
    fs::write(
        &incus,
        "#!/bin/sh\nif [ \"$1\" = \"export\" ]; then printf 'instance-export-bytes' > \"$3\"; fi\nexit 0\n",
    )
    .expect("write incus stub");
    fs::set_permissions(&incus, fs::Permissions::from_mode(0o755)).expect("chmod incus stub");
    let path_var = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );

    // Quotes, backslashes, newlines and non-ASCII all have to survive the
    // shell-to-manifest hop as a single valid JSON string.
    let hostile_names = ["a\"b", "a\\b", "line1\nline2", "café-日本"];
    for (index, name) in hostile_names.iter().enumerate() {
        let backup = dir.path().join(format!("hostile-{index}.tar.gz"));
        let script = aibox_core::backup::export_environment_script_with_options(
            name,
            &text(&backup),
            "",
            "",
            CompressionCodec::Gzip,
            true,
        );
        let output = Command::new("/bin/bash")
            .args(["-c", &script])
            .env("PATH", &path_var)
            .output()
            .expect("run export script");
        assert!(
            output.status.success(),
            "export failed for {name:?}: {}",
            stderr_text(&output)
        );

        let raw = fs::read_to_string(manifest_path_for(&text(&backup))).expect("read manifest");
        let parsed: serde_json::Value = serde_json::from_str(&raw)
            .unwrap_or_else(|err| panic!("manifest is not valid JSON for {name:?}: {err}\n{raw}"));
        assert_eq!(parsed["envName"].as_str(), Some(*name));
        let manifest = read_backup_manifest(&text(&backup))
            .expect("parse manifest")
            .expect("manifest exists");
        assert_eq!(manifest.env_name, *name);
        assert_eq!(manifest.archive_sha256, sha256_file(&backup).unwrap());
    }
}

// ---------------------------------------------------------------------------
// Export request validation
// ---------------------------------------------------------------------------

#[test]
fn validate_export_request_rejects_busy_unknown_and_sanitizes_traversal() {
    assert_eq!(
        validate_export_request(false, "project-pos", true).expect("valid name"),
        "project-pos"
    );
    assert!(validate_export_request(true, "project-pos", true)
        .expect_err("busy must fail")
        .contains("Another operation"));
    assert!(validate_export_request(false, "project-pos", false)
        .expect_err("missing environment must fail")
        .contains("was not found"));
    assert!(validate_export_request(false, "   ", true).is_err());

    assert_eq!(
        validate_export_request(false, "../../etc/passwd", true).expect("sanitized"),
        "etc-passwd"
    );
    for hostile in [
        "../../etc/passwd",
        "/etc/passwd",
        "a/../b",
        "..",
        "name with spaces",
        "name;rm -rf /",
        "name$(id)",
        "name\0nul",
    ] {
        if let Ok(clean) = validate_export_request(false, hostile, true) {
            assert!(
                clean
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                "{hostile:?} produced unsafe name {clean:?}"
            );
            assert!(!clean.contains('/') && !clean.contains(".."));
        }
    }
}

// ---------------------------------------------------------------------------
// Disk space
// ---------------------------------------------------------------------------

#[test]
fn check_export_space_boundaries_and_fallbacks() {
    let dir = common::TempDir::new("space-boundaries");
    let dir_text = text(dir.path());

    // Exactly `required + margin == available` is the last accepted value.
    let exact = DEMO_AVAILABLE_BYTES - SAFETY_MARGIN_BYTES;
    let ok = check_export_space(exact, "", "", false, true, &dir_text);
    assert_eq!(ok["ok"], true, "exact boundary must fit: {ok}");
    assert_eq!(ok["estimatedBytes"].as_i64(), Some(exact));
    assert_eq!(ok["availableBytes"].as_i64(), Some(DEMO_AVAILABLE_BYTES));
    assert_eq!(ok["message"].as_str(), Some(""));

    let over = check_export_space(exact + 1, "", "", false, true, &dir_text);
    assert_eq!(over["ok"], false, "one byte over must not fit: {over}");
    assert_eq!(over["estimatedBytes"].as_i64(), Some(exact + 1));
    let message = over["message"].as_str().expect("message");
    assert!(message.contains("Insufficient disk space"), "{message}");
    assert!(message.contains("+ 100 MB margin"), "{message}");

    // Negative byte counts fall back to the parsed display string...
    let parsed = check_export_space(-1, "2GiB", "", false, true, &dir_text);
    assert_eq!(parsed["estimatedBytes"].as_i64(), Some(2 * GIB));
    assert_eq!(parsed["ok"], true);

    // ...and an invalid display string falls back to the conservative default.
    let fallback = check_export_space(0, "not-a-size", "", false, true, &dir_text);
    assert_eq!(
        fallback["estimatedBytes"].as_i64(),
        Some(FALLBACK_INSTANCE_BYTES)
    );

    // A saturating overflow can never be reported as fitting.
    let huge = check_export_space(i64::MAX, "", "", false, true, &dir_text);
    assert_eq!(huge["ok"], false);
    assert_eq!(huge["estimatedBytes"].as_i64(), Some(i64::MAX));

    let from_json: Value = serde_json::from_str(&check_export_space_json(
        exact, "", "", false, true, &dir_text,
    ))
    .expect("space json parses");
    assert_eq!(from_json, ok);
}

#[test]
fn check_export_space_uses_real_filesystem_and_counts_workspace_files() {
    let dir = common::TempDir::new("space-real");
    let dir_text = text(dir.path());

    let available = available_disk_bytes(&dir_text);
    assert!(available > 0, "temp dir must report free space");

    // Free space moves under a parallel suite, so only the decision and the
    // reported magnitude are asserted for the live filesystem path.
    let tiny = check_export_space(1, "", "", false, false, &dir_text);
    assert_eq!(tiny["ok"], true, "1 byte must fit: {tiny}");
    assert!(tiny["availableBytes"].as_i64().unwrap_or(-1) > 0);

    let impossible = check_export_space(i64::MAX, "", "", false, false, &dir_text);
    assert_eq!(impossible["ok"], false);
    assert!(impossible["availableBytes"].as_i64().unwrap_or(-1) > 0);
    assert!(impossible["message"]
        .as_str()
        .expect("message")
        .contains("Insufficient disk space"));

    // Workspace size is added to the estimate and never follows symlinks.
    let workspace = dir.path().join("ws");
    fs::create_dir_all(workspace.join("nested")).expect("create workspace");
    fs::write(workspace.join("a.bin"), vec![b'a'; 10]).expect("write a");
    fs::write(workspace.join("nested/b.bin"), vec![b'b'; 20]).expect("write b");
    let outside = dir.path().join("outside.bin");
    fs::write(&outside, vec![b'x'; 1_024 * 1_024]).expect("write outside file");
    symlink(&outside, workspace.join("link.bin")).expect("create symlink");
    assert_eq!(directory_size_bytes(&text(&workspace)), 30);

    let with_workspace = check_export_space(100, "", &text(&workspace), true, false, &dir_text);
    assert_eq!(with_workspace["estimatedBytes"].as_i64(), Some(130));
    // Excluding the workspace keeps only the instance estimate.
    let without_workspace = check_export_space(100, "", &text(&workspace), false, false, &dir_text);
    assert_eq!(without_workspace["estimatedBytes"].as_i64(), Some(100));

    assert_eq!(directory_size_bytes(&text(&outside)), 1024 * 1024);
    assert_eq!(directory_size_bytes(""), 0);
    assert_eq!(directory_size_bytes(&text(&dir.path().join("missing"))), 0);
}

#[test]
fn available_disk_bytes_resolves_ancestors_and_rejects_empty_paths() {
    let dir = common::TempDir::new("space-ancestors");
    assert!(available_disk_bytes(&text(dir.path())) > 0);
    assert!(available_disk_bytes(&text(&dir.path().join("not/created/yet"))) > 0);
    let file = dir.path().join("probe.bin");
    fs::write(&file, b"probe").expect("write probe");
    assert!(available_disk_bytes(&text(&file)) > 0);
    assert_eq!(available_disk_bytes(""), -1);
}

// ---------------------------------------------------------------------------
// Orphans
// ---------------------------------------------------------------------------

struct OrphanFixture {
    dir: common::TempDir,
}

impl OrphanFixture {
    fn new(prefix: &str) -> Self {
        let dir = common::TempDir::new(prefix);
        let root = dir.path();
        let ws = root.join("ws");
        let backups = root.join("backups");
        fs::create_dir_all(ws.join("active/sub")).expect("create active ws");
        fs::create_dir_all(ws.join("ghost/nested")).expect("create ghost ws");
        fs::create_dir_all(ws.join("ghost.pre-subvol")).expect("create pre-subvol");
        fs::create_dir_all(ws.join(".hidden")).expect("create hidden");
        fs::create_dir_all(ws.join(".snapshots/active/s1")).expect("create active snaps");
        fs::create_dir_all(ws.join(".snapshots/ghost-snaps/old")).expect("create ghost snaps");
        fs::create_dir_all(&backups).expect("create backups");

        fs::write(ws.join("active/sub/keep.txt"), b"active workspace").expect("write active");
        fs::write(ws.join("ghost/a.txt"), vec![b'a'; 100]).expect("write ghost a");
        fs::write(ws.join("ghost/nested/b.txt"), vec![b'b'; 200]).expect("write ghost b");
        fs::write(ws.join("ghost.pre-subvol/c.txt"), vec![b'c'; 40]).expect("write c");
        fs::write(ws.join(".hidden/d.txt"), vec![b'd'; 10]).expect("write hidden");
        fs::write(
            ws.join(".snapshots/ghost-snaps/old/data.bin"),
            vec![b'x'; 60],
        )
        .expect("write ghost snapshot");

        let outside = root.join("outside");
        fs::create_dir_all(&outside).expect("create outside");
        fs::write(outside.join("secret.txt"), b"do-not-delete").expect("write outside secret");
        symlink(&outside, ws.join("escape")).expect("create escaping ws symlink");
        symlink(&outside, ws.join(".snapshots/escape")).expect("create escaping snap symlink");

        fs::write(backups.join("active-20261120-100000.tar.gz"), b"active").expect("write active");
        fs::write(
            backups.join("active-20261120-100000-workspace.tar.gz"),
            b"active-ws",
        )
        .expect("write active ws");
        fs::write(
            backups.join("dead-20261101-010203-workspace.tar.gz"),
            vec![b'z'; 64],
        )
        .expect("write dead ws");
        fs::write(backups.join("readme.txt"), b"not an archive").expect("write readme");
        fs::write(backups.join("notes.tar.gz"), b"instance-only").expect("write notes");
        fs::create_dir_all(backups.join("fake-dir-workspace.tar.gz")).expect("create fake dir");
        symlink(
            outside.join("secret.txt"),
            backups.join("link-workspace.tar.gz"),
        )
        .expect("create escaping backup symlink");

        Self { dir }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn ws(&self) -> PathBuf {
        self.root().join("ws")
    }

    fn backups(&self) -> PathBuf {
        self.root().join("backups")
    }

    fn outside(&self) -> PathBuf {
        self.root().join("outside")
    }

    fn ws_text(&self) -> String {
        text(&self.ws())
    }

    fn backups_text(&self) -> String {
        text(&self.backups())
    }

    fn environments(&self) -> Vec<Value> {
        vec![json!({
            "name": "active",
            "workspacePath": text(&self.ws().join("active")),
        })]
    }
}

fn orphan_names(orphans: &[Value], kind: &str) -> Vec<String> {
    orphans
        .iter()
        .filter(|orphan| orphan["kind"] == kind)
        .map(|orphan| orphan["name"].as_str().unwrap_or_default().to_string())
        .collect()
}

#[test]
fn detect_orphans_skips_symlinks_hidden_and_known_environments() {
    let fixture = OrphanFixture::new("orphan-detect");
    let envs = fixture.environments();
    let orphans = detect_orphans(&envs, &fixture.ws_text(), &fixture.backups_text());

    assert_eq!(
        orphan_names(&orphans, "workspace"),
        vec!["ghost", "ghost.pre-subvol"],
        "symlinked or hidden workspace dirs must never be candidates: {orphans:?}"
    );
    assert_eq!(
        orphan_names(&orphans, "workspace-snapshot"),
        vec!["ghost-snaps"]
    );
    assert_eq!(
        orphan_names(&orphans, "backup-workspace"),
        vec![
            "dead-20261101-010203-workspace.tar.gz",
            "link-workspace.tar.gz"
        ]
    );
    assert!(
        !orphans.iter().any(|orphan| {
            orphan["name"]
                .as_str()
                .is_some_and(|name| name.starts_with("active") || name == ".hidden")
        }),
        "active environment assets must not be orphans: {orphans:?}"
    );

    let ghost = orphans
        .iter()
        .find(|orphan| orphan["name"] == "ghost")
        .expect("ghost orphan");
    assert_eq!(ghost["sizeBytes"].as_i64(), Some(300));
    assert_eq!(
        ghost["path"].as_str(),
        Some(text(&fixture.ws().join("ghost")).as_str())
    );

    // Once an environment with the same name exists, its workspace and
    // snapshots (including the `.pre-subvol` migration leftover) stop matching.
    let mut known = fixture.environments();
    known.push(json!({ "name": "ghost" }));
    let known_orphans = detect_orphans(&known, &fixture.ws_text(), &fixture.backups_text());
    assert!(orphan_names(&known_orphans, "workspace").is_empty());
}

#[test]
fn validate_orphan_path_rejects_outside_paths_and_symlinks() {
    let fixture = OrphanFixture::new("orphan-validate");
    let ws = fixture.ws_text();
    let backups = fixture.backups_text();
    let ghost = text(&fixture.ws().join("ghost"));
    let snap = text(&fixture.ws().join(".snapshots/ghost-snaps"));
    let dead = text(
        &fixture
            .backups()
            .join("dead-20261101-010203-workspace.tar.gz"),
    );

    validate_orphan_path("workspace", &ghost, &ws, &backups).expect("direct child is valid");
    validate_orphan_path("workspace-snapshot", &snap, &ws, &backups).expect("snapshot dir");
    validate_orphan_path("backup-workspace", &dead, &ws, &backups).expect("paired archive");

    for (kind, rejected, what) in [
        (
            "workspace",
            text(&fixture.ws().join("ghost/nested")),
            "nested workspace path",
        ),
        (
            "workspace",
            text(&fixture.ws().join(".hidden")),
            "hidden workspace dir",
        ),
        (
            "workspace",
            text(&fixture.ws().join(".snapshots")),
            "snapshot root as workspace",
        ),
        (
            "workspace",
            text(&fixture.outside()),
            "path outside workspace base",
        ),
        (
            "workspace",
            format!("{ws}/ghost/../../outside"),
            "dotdot traversal",
        ),
        (
            "workspace",
            text(&fixture.ws().join("escape")),
            "symlinked workspace dir",
        ),
        (
            "workspace-snapshot",
            text(&fixture.ws().join(".snapshots/ghost-snaps/old")),
            "nested snapshot path",
        ),
        (
            "workspace-snapshot",
            text(&fixture.ws().join("ghost")),
            "workspace used as snapshot",
        ),
        (
            "backup-workspace",
            text(&fixture.backups().join("active-20261120-100000.tar.gz")),
            "paired instance archive",
        ),
        (
            "backup-workspace",
            text(&fixture.backups().join("link-workspace.tar.gz")),
            "symlinked archive",
        ),
        (
            "backup-workspace",
            text(&fixture.outside().join("evil-workspace.tar.gz")),
            "archive outside backups",
        ),
    ] {
        assert!(
            validate_orphan_path(kind, &rejected, &ws, &backups).is_err(),
            "{what} must be rejected"
        );
    }

    assert!(validate_orphan_path("unknown-kind", &ghost, &ws, &backups).is_err());
    assert!(validate_orphan_request("workspace", "", &ws, &backups).is_err());
    assert!(validate_orphan_request("", &ghost, &ws, &backups).is_err());

    // A path detected earlier may vanish before cleanup; validation stays
    // lexical, while the admin helper requires the path to still exist.
    let vanished = text(&fixture.ws().join("vanished"));
    validate_orphan_path("workspace", &vanished, &ws, &backups).expect("lexically valid");
    let state = fixture.root().join("state");
    let err =
        prepare_delete_orphan_as_admin("workspace", &vanished, &ws, &backups, &text(&state), true)
            .unwrap_err();
    assert!(err.contains("no longer exists"), "{err}");
}

#[test]
fn validate_orphan_path_rejects_symlinked_parent_directories() {
    let dir = common::TempDir::new("orphan-parent-link");
    let ws = dir.path().join("ws");
    fs::create_dir_all(&ws).expect("create workspace");
    let outside = dir.path().join("outside");
    fs::create_dir_all(&outside).expect("create outside dir");
    fs::write(outside.join("victim-snap"), b"keep").expect("write outside sentinel");

    // The snapshot root itself is a symlink, so the final component looks like
    // a perfectly valid direct child even though the parent resolves outside.
    symlink(&outside, ws.join(".snapshots")).expect("symlink snapshot root");
    let candidate = text(&ws.join(".snapshots/victim-snap"));
    let err = validate_orphan_path(
        "workspace-snapshot",
        &candidate,
        &text(&ws),
        &text(&dir.path().join("backups")),
    )
    .expect_err("a symlinked parent directory must be refused");
    assert!(err.contains("symlink"), "unexpected error: {err}");
    assert_eq!(
        fs::read(outside.join("victim-snap")).expect("read sentinel"),
        b"keep"
    );
}

#[test]
fn plan_and_execute_orphan_cleanup_stay_inside_allowed_directories() {
    let fixture = OrphanFixture::new("orphan-cleanup");
    let envs = fixture.environments();
    let ws = fixture.ws_text();
    let backups = fixture.backups_text();
    let ghost = text(&fixture.ws().join("ghost"));
    let dead = text(
        &fixture
            .backups()
            .join("dead-20261101-010203-workspace.tar.gz"),
    );
    let outside_secret = fixture.outside().join("secret.txt");

    let plan = plan_orphan_cleanup(&envs, &ws, &backups, None);
    assert!(plan.dry_run, "cleanup plans default to dry-run");
    assert!(plan.requires_confirmation);
    assert_eq!(plan.items.len(), 4, "items: {:?}", plan.items);
    assert!(
        !plan
            .items
            .iter()
            .any(|item| item.path.ends_with("link-workspace.tar.gz")),
        "an unvalidatable symlink must never enter the plan"
    );
    assert_eq!(
        plan.total_bytes,
        plan.items.iter().map(|item| item.size_bytes).sum::<i64>()
    );
    assert_eq!(
        plan.total_display,
        aibox_core::util::format::format_bytes(plan.total_bytes)
    );

    let selected = plan_orphan_cleanup(&envs, &ws, &backups, Some(std::slice::from_ref(&ghost)));
    assert_eq!(selected.items.len(), 1);
    assert_eq!(selected.items[0].kind, "workspace");
    assert_eq!(selected.items[0].path, ghost);

    let empty = plan_orphan_cleanup(&envs, &ws, &backups, Some(&[]));
    assert!(!empty.requires_confirmation);
    assert!(empty.items.is_empty());

    // Dry-run reports without touching the disk.
    let dry = execute_orphan_cleanup(&plan, OrphanCleanupMode::DryRun, &envs, &ws, &backups)
        .expect("dry run");
    assert!(dry.dry_run);
    assert_eq!(dry.would_delete, plan.confirmation_list);
    assert!(dry.deleted.is_empty());
    assert!(Path::new(&dead).exists());
    assert!(Path::new(&ghost).exists());

    // Execute deletes only the orphan archive; workspace removals stay as
    // explicit scripts so a root-owned file can never be silently skipped.
    let executed = execute_orphan_cleanup(&plan, OrphanCleanupMode::Execute, &envs, &ws, &backups)
        .expect("execute");
    assert!(!executed.dry_run);
    assert_eq!(executed.deleted.len(), 4);
    assert_eq!(executed.delete_scripts.len(), 3);
    assert_eq!(executed.skipped_active, Vec::<String>::new());
    assert_eq!(executed.reclaimed_bytes, plan.total_bytes);
    assert!(!Path::new(&dead).exists(), "orphan archive must be deleted");
    assert!(Path::new(&ghost).exists(), "scripts are returned, not run");
    assert!(fixture.ws().join("active/sub/keep.txt").exists());
    assert_eq!(
        fs::read(&outside_secret).expect("outside secret"),
        b"do-not-delete"
    );

    // A crafted plan that points outside the allowed roots must fail closed.
    let hostile = OrphanCleanupPlan {
        dry_run: true,
        items: vec![
            OrphanPlanItem {
                kind: "workspace".to_string(),
                name: "outside".to_string(),
                path: text(&fixture.outside()),
                size_bytes: 1,
                size_display: "1 B".to_string(),
            },
            OrphanPlanItem {
                kind: "backup-workspace".to_string(),
                name: "evil-workspace.tar.gz".to_string(),
                path: text(&fixture.outside().join("evil-workspace.tar.gz")),
                size_bytes: 1,
                size_display: "1 B".to_string(),
            },
        ],
        total_bytes: 2,
        total_display: "2 B".to_string(),
        confirmation_list: vec!["hostile".to_string()],
        requires_confirmation: true,
    };
    let err = execute_orphan_cleanup(&hostile, OrphanCleanupMode::Execute, &envs, &ws, &backups)
        .expect_err("outside paths must be rejected");
    assert!(err.contains("Refusing to delete"), "{err}");
    assert!(fixture.outside().is_dir());
    assert_eq!(
        fs::read(&outside_secret).expect("outside secret"),
        b"do-not-delete"
    );
}

#[test]
fn orphan_cleanup_rechecks_active_environments_and_newly_paired_archives() {
    let fixture = OrphanFixture::new("orphan-recheck");
    let ws = fixture.ws_text();
    let backups = fixture.backups_text();
    let ghost = text(&fixture.ws().join("ghost"));
    let dead = text(
        &fixture
            .backups()
            .join("dead-20261101-010203-workspace.tar.gz"),
    );

    let plan = plan_orphan_cleanup(&fixture.environments(), &ws, &backups, None);
    assert_eq!(plan.items.len(), 4);

    // The environment appears after the report was generated.
    let mut envs = fixture.environments();
    envs.push(json!({ "name": "ghost" }));
    let report = execute_orphan_cleanup(&plan, OrphanCleanupMode::Execute, &envs, &ws, &backups)
        .expect("execute");
    assert!(report.skipped_active.contains(&ghost));
    assert!(Path::new(&ghost).exists());
    assert!(!Path::new(&dead).exists());

    // The orphan archive got a matching instance archive after detection.
    fs::write(
        Path::new(&backups).join("dead-20261101-010203.tar.gz"),
        b"instance",
    )
    .expect("write paired instance archive");
    let recheck = plan_orphan_cleanup(&fixture.environments(), &ws, &backups, None);
    assert!(recheck
        .items
        .iter()
        .all(|item| item.kind != "backup-workspace"));
}

#[test]
fn admin_delete_helper_requires_sudo_and_writes_escaped_script() {
    let fixture = OrphanFixture::new("orphan-admin");
    let ws = fixture.ws_text();
    let backups = fixture.backups_text();
    let ghost = text(&fixture.ws().join("ghost"));
    let state = fixture.root().join("state");

    let (command, file_name) =
        prepare_delete_orphan_as_admin("workspace", &ghost, &ws, &backups, &text(&state), true)
            .expect("admin plan");
    assert_eq!(file_name, "ghost");
    assert!(command.contains("sudo -- sh"), "{command}");
    let script_path = state.join("admin-delete.sh");
    let script = fs::read_to_string(&script_path).expect("read admin script");
    assert!(script.contains("#!/bin/sh"), "{script}");
    assert!(script.contains(&format!("TARGET='{ghost}'")), "{script}");
    let mode = fs::metadata(&script_path)
        .expect("script metadata")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o700);

    let err =
        prepare_delete_orphan_as_admin("workspace", &ghost, &ws, &backups, &text(&state), false)
            .unwrap_err();
    assert!(err.contains("sudo is not available"), "{err}");
}

// ---------------------------------------------------------------------------
// Scheduled backup retention
// ---------------------------------------------------------------------------

fn archive_entry(file_name: &str, env_name: &str, mtime_secs: i64) -> ArchiveScanEntry {
    ArchiveScanEntry {
        file_name: file_name.to_string(),
        file_path: format!("/backups/{file_name}"),
        env_name: env_name.to_string(),
        size_bytes: 10,
        size_display: "10 B".to_string(),
        created_at: "2026-11-29 00:00".to_string(),
        mtime_secs,
        has_workspace_archive: true,
        workspace_archive_path: format!(
            "/backups/{}",
            file_name.replace(".tar.gz", "-workspace.tar.gz")
        ),
        workspace_archive_size_display: "5 B".to_string(),
    }
}

#[test]
fn scheduled_backups_to_prune_honours_keep_count_and_tie_break() {
    let entries = vec![
        archive_entry("dev-3.tar.gz", "dev", 300),
        archive_entry("dev-1.tar.gz", "dev", 100),
        archive_entry("dev-2.tar.gz", "dev", 200),
        archive_entry("prod-1.tar.gz", "prod", 50),
    ];

    let none = scheduled_backups_to_prune(&entries, "dev", 3);
    assert!(none.is_empty(), "keep >= count must prune nothing");

    let newest = scheduled_backups_to_prune(&entries, "dev", 1);
    assert_eq!(
        newest,
        vec![
            (
                "/backups/dev-2.tar.gz".to_string(),
                "/backups/dev-2-workspace.tar.gz".to_string()
            ),
            (
                "/backups/dev-1.tar.gz".to_string(),
                "/backups/dev-1-workspace.tar.gz".to_string()
            ),
        ],
        "retention is newest-first and carries the workspace companion"
    );

    let keep_zero = scheduled_backups_to_prune(&entries, "dev", 0);
    assert_eq!(keep_zero.len(), 3, "keep 0 prunes every matching backup");

    // Equal mtimes fall back to the filename so pruning stays deterministic.
    let tied = vec![
        archive_entry("dev-b.tar.gz", "dev", 500),
        archive_entry("dev-a.tar.gz", "dev", 500),
    ];
    assert_eq!(
        scheduled_backups_to_prune(&tied, "dev", 1),
        vec![(
            "/backups/dev-b.tar.gz".to_string(),
            "/backups/dev-b-workspace.tar.gz".to_string()
        )]
    );

    // Retention is capped at 50 archives regardless of the configured value.
    let many: Vec<ArchiveScanEntry> = (0..52)
        .map(|i| archive_entry(&format!("bulk-{i:02}.tar.gz"), "bulk", 1_000 + i))
        .collect();
    assert_eq!(scheduled_backups_to_prune(&many, "bulk", 100).len(), 2);
    assert_eq!(
        scheduled_backups_to_prune(&many, "bulk", usize::MAX).len(),
        2
    );
}

#[test]
fn scheduled_backup_interval_clamps_and_respects_retention() {
    let now = 1_795_000_000_i64;
    let day = 86_400;
    let entries = vec![
        archive_entry("dev-new.tar.gz", "dev", now - 1800),
        archive_entry("dev-old.tar.gz", "dev", now - 8 * day),
    ];

    // interval 0 clamps to one hour: the 30-minute-old backup blocks a new one.
    assert!(!should_create_scheduled_backup(&entries, "dev", now, 0));
    assert!(!should_create_scheduled_backup(&entries, "dev", now, 3600));
    // Negative intervals clamp the same way.
    assert!(!should_create_scheduled_backup(&entries, "dev", now, -5));
    // Unknown environments and empty history always want a backup.
    assert!(should_create_scheduled_backup(&entries, "other", now, 3600));
    assert!(should_create_scheduled_backup(&[], "dev", now, 3600));

    let two_days_old = vec![archive_entry("dev-2d.tar.gz", "dev", now - 2 * day)];
    assert!(should_create_scheduled_backup(
        &two_days_old,
        "dev",
        now,
        3600
    ));
    assert!(should_create_scheduled_backup(
        &two_days_old,
        "dev",
        now,
        day
    ));
    assert!(!should_create_scheduled_backup(
        &two_days_old,
        "dev",
        now,
        7 * day
    ));
    // Very long intervals clamp to a year: an 8-day-old backup is still fresh.
    assert!(!should_create_scheduled_backup(
        &entries,
        "dev",
        now,
        i64::MAX
    ));

    let policy = ScheduledBackupPolicy {
        enabled: true,
        interval_secs: day,
        include_workspace: true,
        keep_count: 1,
    };
    let dir = common::TempDir::new("scheduled-decide");
    let backups = dir.path().join("backups");
    fs::create_dir_all(&backups).expect("create backups");
    let workspace = dir.path().join("ws/dev");
    fs::create_dir_all(&workspace).expect("create workspace");
    // Names must parse back to the `dev` environment, and mtimes must be older
    // than the policy interval so the decision is independent of the host clock.
    for (name, age_days) in [
        ("dev-20261120-100000.tar.gz", 3_u64),
        ("dev-20261127-100000.tar.gz", 1_u64),
    ] {
        let archive = backups.join(name);
        fs::write(&archive, b"archive").expect("write archive");
        set_mtime(&archive, (now as u64) - age_days * day as u64);
    }
    let plan = decide_scheduled_backup(
        "dev",
        false,
        true,
        &policy,
        &text(&backups),
        &text(&workspace),
        now,
    )
    .expect("scheduled plan");
    assert_eq!(
        plan.prune_archives.len(),
        2,
        "keep_count 1 reserves the new slot"
    );
    assert!(!plan.workspace_archive_file.is_empty());
    assert!(plan.script.contains("incus export"));

    // Templates, disabled policies, and empty names never schedule anything.
    assert!(decide_scheduled_backup(
        "dev",
        true,
        true,
        &policy,
        &text(&backups),
        &text(&workspace),
        now
    )
    .is_none());
    assert!(decide_scheduled_backup(
        "dev",
        false,
        false,
        &policy,
        &text(&backups),
        &text(&workspace),
        now
    )
    .is_none());
    let disabled = ScheduledBackupPolicy {
        enabled: false,
        ..policy.clone()
    };
    assert!(decide_scheduled_backup(
        "dev",
        false,
        true,
        &disabled,
        &text(&backups),
        &text(&workspace),
        now
    )
    .is_none());
    assert!(decide_scheduled_backup(
        "   ",
        false,
        true,
        &policy,
        &text(&backups),
        &text(&workspace),
        now
    )
    .is_none());

    // A missing workspace means no companion archive is planned.
    let no_workspace = ScheduledBackupPolicy {
        enabled: true,
        interval_secs: day,
        include_workspace: false,
        keep_count: 3,
    };
    let plan = decide_scheduled_backup(
        "dev",
        false,
        true,
        &no_workspace,
        &text(&backups),
        &text(&workspace),
        now,
    )
    .expect("plan");
    assert!(plan.workspace_archive_file.is_empty());
    assert!(plan.prune_archives.is_empty());
}

// ---------------------------------------------------------------------------
// Hostile tar link targets
// ---------------------------------------------------------------------------

struct ImportHarness {
    dir: common::TempDir,
    bin_dir: PathBuf,
}

impl ImportHarness {
    fn new(prefix: &str) -> Self {
        let dir = common::TempDir::new(prefix);
        let bin_dir = dir.path().join("bin");
        fs::create_dir_all(&bin_dir).expect("create stub bin");
        let incus = bin_dir.join("incus");
        fs::write(&incus, "#!/bin/sh\nexit 0\n").expect("write incus stub");
        fs::set_permissions(&incus, fs::Permissions::from_mode(0o755)).expect("chmod stub");
        Self { dir, bin_dir }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn run_import(&self, archive: &Path, workspace: &Path) -> Output {
        let backup = self.path().join("dummy-instance.tar.gz");
        fs::write(&backup, b"\x1f\x8bnot-used-by-stub").expect("write dummy instance archive");
        let script =
            import_environment_script(&text(&backup), "env", &text(workspace), &text(archive));
        let path_var = format!(
            "{}:{}",
            self.bin_dir.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        Command::new("/bin/bash")
            .args(["-c", &script])
            .env("PATH", path_var)
            .output()
            .expect("run import script")
    }
}

struct RawMember<'a> {
    name: &'a str,
    typeflag: u8,
    linkname: &'a str,
    data: &'a [u8],
}

fn write_octal(field: &mut [u8], value: u64) {
    let digits = field.len() - 1;
    let encoded = format!("{value:0digits$o}");
    assert!(encoded.len() <= digits, "octal field overflow");
    let start = digits - encoded.len();
    field[start..digits].copy_from_slice(encoded.as_bytes());
}

fn raw_tar(members: &[RawMember<'_>]) -> Vec<u8> {
    let mut out = Vec::new();
    for member in members {
        assert!(member.name.len() < 100, "test member name too long");
        assert!(member.linkname.len() < 100, "test link name too long");
        let mut header = [0u8; 512];
        header[..member.name.len()].copy_from_slice(member.name.as_bytes());
        write_octal(&mut header[100..108], 0o644);
        write_octal(&mut header[108..116], 0);
        write_octal(&mut header[116..124], 0);
        write_octal(&mut header[124..136], member.data.len() as u64);
        write_octal(&mut header[136..148], 1_795_000_000);
        header[148..156].fill(b' ');
        header[156] = member.typeflag;
        header[157..157 + member.linkname.len()].copy_from_slice(member.linkname.as_bytes());
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        let checksum: u32 = header.iter().map(|byte| u32::from(*byte)).sum();
        let encoded = format!("{checksum:06o}\0 ");
        header[148..156].copy_from_slice(encoded.as_bytes());
        out.extend_from_slice(&header);
        out.extend_from_slice(member.data);
        let padding = (512 - member.data.len() % 512) % 512;
        out.extend(std::iter::repeat_n(0u8, padding));
    }
    out.extend(std::iter::repeat_n(0u8, 1024));
    out
}

fn write_gzip_tar(archive: &Path, members: &[RawMember<'_>]) {
    let raw_path = PathBuf::from(format!("{}.raw", archive.display()));
    fs::write(&raw_path, raw_tar(members)).expect("write raw tar");
    let output_file = fs::File::create(archive).expect("create gzip archive");
    let status = Command::new("gzip")
        .arg("-n")
        .arg("-c")
        .arg(&raw_path)
        .stdout(output_file)
        .status()
        .expect("run gzip");
    assert!(status.success(), "gzip failed");
    fs::remove_file(&raw_path).expect("remove raw tar");
}

#[test]
fn hardlink_target_outside_is_rejected_before_extraction() {
    let harness = ImportHarness::new("tar-hardlink-outside");
    let outside = harness.path().join("outside/secret.txt");
    fs::create_dir_all(outside.parent().expect("outside parent")).expect("create outside");
    fs::write(&outside, b"do-not-touch").expect("write outside secret");

    let archive = harness.path().join("hardlink-abs.tar.gz");
    write_gzip_tar(
        &archive,
        &[
            RawMember {
                name: "safe.txt",
                typeflag: b'0',
                linkname: "",
                data: b"safe-content",
            },
            RawMember {
                name: "evil.txt",
                typeflag: b'1',
                linkname: &text(&outside),
                data: b"",
            },
        ],
    );

    let workspace = harness.path().join("work/ws");
    let output = harness.run_import(&archive, &workspace);
    assert!(!output.status.success(), "absolute hardlink must fail");
    assert!(
        stderr_text(&output).contains("Unsafe archive link target"),
        "unexpected stderr: {}",
        stderr_text(&output)
    );
    assert!(!workspace.join("evil.txt").exists());
    assert!(
        !workspace.join("safe.txt").exists(),
        "guard runs before extraction"
    );
    assert_eq!(fs::read(&outside).expect("outside secret"), b"do-not-touch");
}

#[test]
fn hardlink_target_with_dotdot_is_rejected_before_extraction() {
    let harness = ImportHarness::new("tar-hardlink-dotdot");
    let archive = harness.path().join("hardlink-dotdot.tar.gz");
    write_gzip_tar(
        &archive,
        &[RawMember {
            name: "evil.txt",
            typeflag: b'1',
            linkname: "../outside/secret.txt",
            data: b"",
        }],
    );

    let workspace = harness.path().join("work/ws");
    let output = harness.run_import(&archive, &workspace);
    assert!(!output.status.success(), "dotdot hardlink must fail");
    assert!(
        stderr_text(&output).contains("Unsafe archive link target"),
        "unexpected stderr: {}",
        stderr_text(&output)
    );
    assert!(!workspace.join("evil.txt").exists());
}

#[test]
fn absolute_symlink_target_is_rejected_before_extraction() {
    let harness = ImportHarness::new("tar-symlink-abs");
    let outside = harness.path().join("outside/secret.txt");
    fs::create_dir_all(outside.parent().expect("outside parent")).expect("create outside");
    fs::write(&outside, b"do-not-touch").expect("write outside secret");

    let archive = harness.path().join("symlink-abs.tar.gz");
    write_gzip_tar(
        &archive,
        &[RawMember {
            name: "link",
            typeflag: b'2',
            linkname: &text(&outside),
            data: b"",
        }],
    );

    let workspace = harness.path().join("work/ws");
    let output = harness.run_import(&archive, &workspace);
    assert!(!output.status.success(), "absolute symlink must fail");
    assert!(
        stderr_text(&output).contains("Unsafe archive link target"),
        "unexpected stderr: {}",
        stderr_text(&output)
    );
    assert!(fs::symlink_metadata(workspace.join("link")).is_err());
    assert_eq!(fs::read(&outside).expect("outside secret"), b"do-not-touch");
}

#[test]
fn internal_relative_symlink_survives_the_link_guard() {
    let harness = ImportHarness::new("tar-symlink-internal");
    let archive = harness.path().join("symlink-internal.tar.gz");
    write_gzip_tar(
        &archive,
        &[
            RawMember {
                name: "dir/notes.txt",
                typeflag: b'0',
                linkname: "",
                data: b"internal-notes",
            },
            RawMember {
                name: "dir/link.txt",
                typeflag: b'2',
                linkname: "../dir/notes.txt",
                data: b"",
            },
        ],
    );

    let workspace = harness.path().join("work/ws");
    let output = harness.run_import(&archive, &workspace);
    assert!(
        output.status.success(),
        "internal relative symlink must extract: {}",
        stderr_text(&output)
    );
    assert_eq!(
        fs::read(workspace.join("dir/link.txt")).expect("follow internal link"),
        b"internal-notes"
    );
}

#[test]
fn non_archive_payload_is_rejected_before_extraction() {
    let harness = ImportHarness::new("tar-not-an-archive");
    let archive = harness.path().join("bogus.tar.gz");
    fs::write(&archive, b"this is not a gzip tarball").expect("write bogus archive");

    let workspace = harness.path().join("work/ws");
    let output = harness.run_import(&archive, &workspace);
    assert!(!output.status.success(), "garbage archive must fail");
    assert!(
        stderr_text(&output).contains("Cannot read archive"),
        "unexpected stderr: {}",
        stderr_text(&output)
    );
    assert!(
        fs::read_dir(&workspace)
            .expect("workspace exists")
            .next()
            .is_none(),
        "nothing may be extracted from a corrupt archive"
    );
}

#[test]
fn member_name_guard_rejects_dotdot_absolute_nul_and_entries_from_values() {
    for hostile in ["..", "../escape", "/etc/passwd", "a/../b", "a\0b", ""] {
        assert!(
            !is_safe_archive_member(hostile),
            "{hostile:?} must be unsafe"
        );
    }
    let names = vec![
        "ok.txt".to_string(),
        "..".to_string(),
        "dir/ok".to_string(),
        "/abs".to_string(),
        "nul\0byte".to_string(),
    ];
    assert_eq!(
        unsafe_archive_members(&names),
        vec![
            "..".to_string(),
            "/abs".to_string(),
            "nul\0byte".to_string()
        ]
    );

    let guard = build_archive_guard_snippet();
    assert!(guard.contains("aibox_assert_safe_archive"), "{guard}");
    assert!(guard.contains("-tvPf"), "the guard must inspect linkname");
    assert!(guard.contains("Unsafe archive link target"), "{guard}");

    // `entries_from_values` must ignore malformed rows without panicking.
    let values = vec![
        json!(null),
        json!("not-an-entry"),
        json!([]),
        json!({"fileName": 12}),
    ];
    assert!(entries_from_values(&values).is_empty());
}
