//! Backup containment, busy ordering, import validation, and workspace-archive scenarios.
//!
//! These cases share the `backend_ops_edges` fixture: fake Incus, stubbed desktop helpers,
//! and a private temp-dir project. No live Incus, network, or desktop session is used.

use super::*;

fn backup_archive_paths(fixture: &Fixture) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(fixture.backups_dir()) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".tar.gz") || name.ends_with(".tar.zst"))
        })
        .collect();
    paths.sort();
    paths
}

pub fn test_backup_delete_path_containment_edges() {
    let fixture = Fixture::new("ops-backup-delete-contained");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    let backups = fixture.backups_dir();
    let inside = backups.join("inside.tar.gz");
    write_file(&inside, "inside payload");
    let outside = fixture.temp.path().join("sentinel.tar.gz");
    write_file(&outside, "outside payload");
    let outside_workspace = fixture.temp.path().join("outside-workspace.tar.gz");
    write_file(&outside_workspace, "outside workspace payload");
    let escaped = fixture.os_storage.join("escaped.tar.gz");
    write_file(&escaped, "escaped payload");
    let wrong_suffix = backups.join("notes.txt");
    write_file(&wrong_suffix, "not an archive");

    let targets = [
        outside.to_string_lossy().into_owned(),
        backups
            .join("../escaped.tar.gz")
            .to_string_lossy()
            .into_owned(),
        wrong_suffix.to_string_lossy().into_owned(),
    ];
    for target in targets {
        backend.clear_error();
        backend.invoke("deleteBackup", json!([target, ""]));
        assert!(
            error_message(&backend).contains("Refusing to delete"),
            "uncontained delete was accepted: {}",
            error_message(&backend)
        );
        assert_ne!(
            backend.string_property("statusMessage"),
            "Backup archive deleted."
        );
    }
    assert!(outside.exists(), "outside sentinel was deleted");
    assert!(escaped.exists(), "parent traversal sentinel was deleted");
    assert!(wrong_suffix.exists(), "non-archive file was deleted");

    backend.clear_error();
    backend.invoke(
        "deleteBackup",
        json!([
            inside.to_string_lossy(),
            outside_workspace.to_string_lossy()
        ]),
    );
    assert!(error_message(&backend).contains("Refusing to delete"));
    assert!(
        inside.exists(),
        "archive was deleted with an outside companion"
    );
    assert!(outside_workspace.exists(), "outside companion was deleted");
    assert_ne!(
        backend.string_property("statusMessage"),
        "Backup archive deleted."
    );

    let workspace = backups.join("inside-workspace.tar.gz");
    write_file(&workspace, "workspace payload");
    write_backup_manifest(
        "dev",
        inside.to_string_lossy().as_ref(),
        Some(workspace.to_string_lossy().as_ref()),
        CompressionCodec::Gzip,
        1_700_000_000,
    )
    .expect("write paired manifest");
    let manifest = PathBuf::from(format!("{}.manifest.json", inside.display()));
    assert!(manifest.exists());

    backend.clear_error();
    backend.invoke(
        "deleteBackup",
        json!([inside.to_string_lossy(), workspace.to_string_lossy()]),
    );
    assert!(error_message(&backend).is_empty());
    assert_eq!(
        backend.string_property("statusMessage"),
        "Backup archive deleted."
    );
    assert!(!inside.exists());
    assert!(!workspace.exists());
    assert!(!manifest.exists(), "derived manifest survived deletion");
    assert!(!backend.busy());
    assert!(!fixture.task_lock_active(false));
}

pub fn test_backup_delete_busy_edges() {
    let fixture = Fixture::new("ops-backup-delete-busy");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    let archive = fixture.backups_dir().join("busy.tar.gz");
    write_file(&archive, "keep me");

    with_slow_task(
        &fixture,
        &backend,
        "export dev ",
        || {
            backend.invoke("exportEnvironment", json!(["dev", false]));
        },
        || {
            backend.invoke("deleteBackup", json!([archive.to_string_lossy(), ""]));
            assert_eq!(
                error_message(&backend),
                "Another operation is currently running."
            );
            assert!(archive.exists(), "busy delete removed the archive");
            assert_ne!(
                backend.string_property("statusMessage"),
                "Backup archive deleted."
            );
            assert!(backend.busy());
            backend.clear_error();
        },
    );
    assert!(archive.exists());
    assert!(!backend.busy());
}

pub fn test_backup_orphan_busy_ordering_edges() {
    let fixture = Fixture::new("ops-backup-orphan-busy");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    let archive = fixture
        .backups_dir()
        .join("ghost-20260101-workspace.tar.gz");
    write_file(&archive, "orphan");
    let orphan_dir = fixture.workspaces.join("ghost-workspace");
    write_file(&orphan_dir.join("stale.bin"), "orphan\n");

    with_slow_task(
        &fixture,
        &backend,
        "export dev ",
        || {
            backend.invoke("exportEnvironment", json!(["dev", false]));
        },
        || {
            let workspace = backend.invoke(
                "deleteOrphan",
                json!(["workspace", orphan_dir.to_string_lossy()]),
            );
            let backup = backend.invoke(
                "deleteOrphan",
                json!(["backup-workspace", archive.to_string_lossy()]),
            );
            for result in [&workspace, &backup] {
                assert_error_contains(result, "Another operation is currently running.");
            }
            assert!(orphan_dir.exists(), "busy orphan workspace was deleted");
            assert!(archive.exists(), "busy orphan archive was deleted");
            assert!(backend.busy());
        },
    );
    assert!(orphan_dir.exists());
    assert!(archive.exists());

    backend.clear_error();
    assert_eq!(
        backend.invoke(
            "deleteOrphan",
            json!(["backup-workspace", archive.to_string_lossy()])
        ),
        json!("")
    );
    assert!(!archive.exists(), "idle orphan archive deletion broke");
    assert!(!backend.busy());
}

pub fn test_backup_import_checksum_and_gzip_edges() {
    let fixture = Fixture::new("ops-backup-import-checksum");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    let backups = fixture.backups_dir();
    let missing = backups.join("missing.tar.gz");
    assert_error_contains(
        &backend.invoke(
            "importEnvironment",
            json!([missing.to_string_lossy(), "restored", ""]),
        ),
        "Backup archive not found: ",
    );
    assert!(!backend.busy());
    assert!(!fixture.task_lock_active(false));
    backend.clear_error();

    let archive = backups.join("tampered.tar.gz");
    write_file(&archive, "AAAAAAAA");
    write_backup_manifest(
        "dev",
        archive.to_string_lossy().as_ref(),
        None,
        CompressionCodec::Gzip,
        1_700_000_000,
    )
    .expect("write original manifest");
    write_file(&archive, "BBBBBBBB");
    assert_eq!(
        backend.invoke(
            "importEnvironment",
            json!([archive.to_string_lossy(), "restored", ""]),
        ),
        json!("")
    );
    backend.wait_for("checksum mismatch rejection", || {
        error_message(&backend).contains("checksum mismatch")
    });
    assert!(!backend.busy());
    assert!(!fixture.task_lock_active(false));
    backend.clear_error();

    let legacy = backups.join("legacy.tar.gz");
    write_file(&legacy, "not gzip bytes");
    assert_eq!(
        backend.invoke(
            "importEnvironment",
            json!([legacy.to_string_lossy(), "restored", ""]),
        ),
        json!("")
    );
    backend.wait_for("invalid gzip rejection", || {
        error_message(&backend).contains("invalid gzip archive header")
    });
    assert!(!backend.busy());
    assert!(!fixture.task_lock_active(false));
    backend.clear_error();
}

pub fn test_backup_export_wipe_workspace_archive_edges() {
    let fixture = Fixture::new("ops-backup-export-workspace");
    let backend = BackendHandle::new();
    backend.configure(&fixture.project, true);
    backend.wait_for_environments(2);

    backend.invoke("exportEnvironment", json!(["dev", false]));
    backend.wait_for_idle(&fixture);
    let first = backup_archive_paths(&fixture);
    assert_eq!(first.len(), 1, "expected one archive: {first:?}");
    assert!(
        !first.iter().any(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.contains("-workspace."))
        }),
        "workspace archive created without opt-in: {first:?}"
    );
    backend.invoke("refreshBackups", json!([]));
    backend.wait_for("first backup scan", || {
        backend
            .property("backupArchives")
            .as_array()
            .is_some_and(|rows| rows.len() == 1)
    });
    assert_eq!(
        backend.property("backupArchives")[0]["hasWorkspaceArchive"],
        json!(false)
    );

    backend.clear_error();
    backend.invoke("exportEnvironment", json!(["dev", true]));
    backend.wait_for_idle(&fixture);
    let second = backup_archive_paths(&fixture);
    assert!(
        second.len() >= 2,
        "expected a paired export (same-second stamps may overwrite): {second:?}"
    );
    let workspace_archives: Vec<&PathBuf> = second
        .iter()
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.contains("-workspace."))
        })
        .collect();
    assert_eq!(workspace_archives.len(), 1, "missing workspace archive");
    backend.invoke("refreshBackups", json!([]));
    backend.wait_for("paired backup scan", || {
        backend
            .property("backupArchives")
            .as_array()
            .is_some_and(|rows| {
                rows.iter()
                    .any(|row| row["hasWorkspaceArchive"] == json!(true))
            })
    });
    let rows = backend
        .property("backupArchives")
        .as_array()
        .expect("backup archive rows")
        .clone();
    let paired = rows
        .iter()
        .find(|row| row["hasWorkspaceArchive"] == json!(true))
        .expect("paired archive row");
    assert_eq!(
        paired["workspaceArchivePath"],
        json!(workspace_archives[0].to_string_lossy())
    );

    let manifest_only = fixture.backups_dir().join("manifest-only.tar.gz");
    let absent_workspace = fixture.backups_dir().join("absent-workspace.tar.gz");
    write_file(&manifest_only, "payload");
    write_file(&absent_workspace, "temporary payload");
    write_backup_manifest(
        "dev",
        manifest_only.to_string_lossy().as_ref(),
        Some(absent_workspace.to_string_lossy().as_ref()),
        CompressionCodec::Gzip,
        1_700_000_000,
    )
    .expect("write manifest with absent workspace");
    fs::remove_file(&absent_workspace).expect("remove workspace companion");
    assert_eq!(
        backend.invoke(
            "importEnvironment",
            json!([
                manifest_only.to_string_lossy(),
                "restored",
                absent_workspace.to_string_lossy()
            ]),
        ),
        json!("")
    );
    backend.wait_for("absent workspace rejection", || {
        error_message(&backend).contains("Backup archive not found")
    });
    assert!(!backend.busy());
    assert!(!fixture.task_lock_active(false));
    backend.clear_error();
}
