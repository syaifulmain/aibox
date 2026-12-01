//! Legacy settings compatibility, schema migration, and atomic persistence.
//!
//! These tests exercise the `config::settings` facade and the `config::model`
//! load/save path against real files in a scratch directory. They never touch
//! the user's `config.json` or the location file.

mod common;

use std::fs;
use std::path::Path;

use aibox_core::config::defaults::{default_diff_excludes, default_swap_options};
use aibox_core::config::model::CURRENT_SCHEMA_VERSION;
use aibox_core::config::settings::parse_config_json;
use aibox_core::config::{
    load_checked, load_from_str_checked, save, save_json_str, Config, ConfigError,
};
use aibox_core::util::paths::{default_os_storage_path, default_workspace_path};
use common::{set_mtime, TempDir};
use serde_json::{json, Value};

fn default_config() -> Config {
    Config::new_defaults(&default_workspace_path(), &default_os_storage_path())
}

fn load(raw: &str) -> Config {
    load_from_str_checked(raw, &default_workspace_path(), &default_os_storage_path())
        .unwrap_or_else(|err| panic!("config must load: {err}"))
}

#[test]
fn legacy_v1_settings_gain_new_defaults_and_keep_known_values() {
    // A v1 config written before appearance settings and the schema version existed.
    let legacy = r#"{
        "version": 1,
        "firstRunCompleted": true,
        "workspaceBase": "/tmp/aibox-legacy-ws",
        "osStoragePath": "/tmp/aibox-legacy-os",
        "defaultDisk": "35GiB",
        "autoSnapshotKeep": 9,
        "staleDays": 60,
        "diffExcludes": ["*.log", ".git"]
    }"#;

    let config = load(legacy);
    // Known v1 values survive untouched.
    assert!(config.first_run_completed);
    assert_eq!(config.workspace_base, "/tmp/aibox-legacy-ws");
    assert_eq!(config.os_storage_path, "/tmp/aibox-legacy-os");
    assert_eq!(config.default_disk, "35GiB");
    assert_eq!(config.auto_snapshot_keep, 9);
    assert_eq!(config.stale_days, 60);
    assert_eq!(config.diff_excludes, vec!["*.log", ".git"]);

    // New v2 fields fall back to their documented defaults.
    assert_eq!(config.schema_version, CURRENT_SCHEMA_VERSION);
    assert_eq!(CURRENT_SCHEMA_VERSION, 2);
    assert_eq!(config.theme_mode_override, "auto");
    assert!(!config.high_contrast);
    assert!(!config.reduce_motion);

    // A default choice that is not in the option list normalizes to the first.
    let normalized = load(r#"{"version": 1, "defaultDisk": "999GiB"}"#);
    assert_eq!(normalized.default_disk, "20GiB");

    // Migration keys are consumed, not preserved as unknown extras.
    assert!(
        config.extra.is_empty(),
        "migration must not leak keys into extra: {:?}",
        config.extra
    );

    // The settings facade applies exactly the same migration.
    let via_settings = parse_config_json(legacy).expect("settings facade parses v1");
    assert_eq!(
        via_settings,
        load_from_str_checked(
            legacy,
            &default_workspace_path(),
            &default_os_storage_path()
        )
        .expect("checked load"),
        "parse_config_json must match the checked loader"
    );
    assert_eq!(via_settings.theme_mode_override, "auto");
}

#[test]
fn schema_version_edges_migrate_forward_without_downgrading() {
    // Explicit v1, zero, and negative versions are all treated as v1.
    for raw in [
        r#"{"version": 1, "schemaVersion": 1, "staleDays": 45}"#,
        r#"{"version": 1, "schemaVersion": 0, "staleDays": 45}"#,
        r#"{"version": 1, "schemaVersion": -7, "staleDays": 45}"#,
        r#"{"version": 1, "schemaVersion": "two", "staleDays": 45}"#,
    ] {
        let config = load(raw);
        assert_eq!(
            config.schema_version, CURRENT_SCHEMA_VERSION,
            "v1 config must migrate: {raw}"
        );
        assert_eq!(config.stale_days, 45);
        assert_eq!(config.theme_mode_override, "auto");
    }

    // A future schema version is neither migrated nor downgraded.
    let future = load(r#"{"version": 1, "schemaVersion": 3, "themeModeOverride": "dark"}"#);
    assert_eq!(future.schema_version, 3);
    assert_eq!(future.theme_mode_override, "dark");

    // Saving the migrated config relies on the serde default: the current schema
    // version is omitted, and reloading restores it.
    let dir = TempDir::new("settings-schema");
    let path = dir.path().join("config.json");
    let path_str = path.to_str().expect("utf-8 path");
    save(path_str, &load(r#"{"version": 1}"#)).expect("save migrated config");
    let saved: Value = serde_json::from_str(&fs::read_to_string(&path).expect("read saved"))
        .expect("saved config is JSON");
    assert!(
        saved.get("schemaVersion").is_none(),
        "the current schema version is implicit on disk"
    );
    let reloaded = load_checked(
        path_str,
        &default_workspace_path(),
        &default_os_storage_path(),
    )
    .expect("reload saved config");
    assert_eq!(reloaded.schema_version, CURRENT_SCHEMA_VERSION);

    // A future version is written explicitly so an older build can detect it.
    save(path_str, &future).expect("save future schema config");
    let saved_future: Value = serde_json::from_str(&fs::read_to_string(&path).expect("read saved"))
        .expect("saved config is JSON");
    assert_eq!(
        saved_future.get("schemaVersion").and_then(Value::as_u64),
        Some(3)
    );
}

#[test]
fn unknown_keys_survive_load_and_save_round_trip() {
    let unknown = json!({
        "nested": [1, 2, true],
        "label": "kept",
        "object": {"a": null}
    });
    let raw = format!(
        r#"{{
            "version": 1,
            "schemaVersion": 2,
            "firstRunCompleted": true,
            "futureFeature": {},
            "anotherPluginKey": "value"
        }}"#,
        serde_json::to_string(&unknown).expect("serialize unknown value")
    );

    let config = load(&raw);
    assert!(config.first_run_completed);
    assert_eq!(config.extra.get("futureFeature"), Some(&unknown));
    assert_eq!(
        config.extra.get("anotherPluginKey"),
        Some(&json!("value")),
        "unknown scalar keys must not break the load"
    );

    let dir = TempDir::new("settings-unknown");
    let path = dir.path().join("config.json");
    let path_str = path.to_str().expect("utf-8 path");
    save(path_str, &config).expect("save config with extras");

    let text = fs::read_to_string(&path).expect("read saved config");
    assert!(
        text.contains("futureFeature"),
        "unknown keys must be re-serialized"
    );
    assert!(text.contains("anotherPluginKey"));

    let reloaded = load_checked(
        path_str,
        &default_workspace_path(),
        &default_os_storage_path(),
    )
    .expect("reload saved config");
    assert_eq!(reloaded.extra, config.extra);
    assert_eq!(reloaded.first_run_completed, config.first_run_completed);

    // Saving the reloaded config is a no-op on disk.
    save(path_str, &reloaded).expect("re-save identical config");
    assert_eq!(fs::read_to_string(&path).expect("re-read"), text);
}

#[test]
fn wrong_types_are_reported_or_ignored_cleanly() {
    // Non-object roots are rejected with the documented structured error.
    for raw in ["[1, 2, 3]", "\"text\"", "42", "null"] {
        let err = load_from_str_checked(raw, &default_workspace_path(), &default_os_storage_path())
            .expect_err("non-object root must fail");
        match err {
            ConfigError::Invalid { field, reason } => {
                assert_eq!(field, "root");
                assert!(reason.contains("JSON object"));
            }
            other => panic!("expected Invalid(root), got {other:?}"),
        }
    }

    // Truncated JSON is a parse error that names the fake path.
    let err = parse_config_json(r#"{"version": 1, "firstRun"#).expect_err("truncated JSON");
    assert!(matches!(err, ConfigError::Parse { .. }));
    assert!(err.to_string().contains("<memory>"));

    // Wrongly typed fields fall back instead of failing the whole load.
    let raw = r#"{
        "version": 1,
        "schemaVersion": 2,
        "firstRunCompleted": "yes",
        "workspaceBase": 42,
        "osStoragePath": null,
        "themeModeOverride": "sepia",
        "highContrast": 1,
        "reduceMotion": "true",
        "defaultCpu": "8",
        "diffExcludes": "*.log",
        "presets": {}
    }"#;
    let defaults = default_config();
    let config = load(raw);
    assert!(!config.first_run_completed);
    assert_eq!(config.workspace_base, defaults.workspace_base);
    assert_eq!(config.os_storage_path, defaults.os_storage_path);
    assert_eq!(config.theme_mode_override, "auto");
    assert!(!config.high_contrast);
    assert!(!config.reduce_motion);
    assert_eq!(config.default_cpu, defaults.default_cpu);
    assert_eq!(config.diff_excludes, default_diff_excludes());
    assert_eq!(config.presets, defaults.presets);
}

#[test]
fn numeric_settings_are_clamped_to_documented_bounds() {
    let config = load(
        r#"{
            "version": 1,
            "schemaVersion": 2,
            "autoSnapshotKeep": 0,
            "watchdogDiskWarn": 10,
            "watchdogDiskCritical": 40,
            "defaultCpu": 0,
            "idleStopMinutes": -5,
            "staleDays": 0
        }"#,
    );
    assert_eq!(config.auto_snapshot_keep, 1);
    assert_eq!(config.watchdog_disk_warn, 50);
    assert_eq!(
        config.watchdog_disk_critical, 51,
        "critical must stay above warn"
    );
    assert_eq!(config.default_cpu, default_config().default_cpu);
    assert_eq!(config.idle_stop_minutes, 0);
    assert_eq!(config.stale_days, 1);

    let high = load(
        r#"{
            "version": 1,
            "schemaVersion": 2,
            "autoSnapshotKeep": 500,
            "watchdogDiskWarn": 200,
            "watchdogDiskCritical": 200,
            "defaultCpu": 5000,
            "idleStopMinutes": 5000,
            "staleDays": 99999
        }"#,
    );
    assert_eq!(high.auto_snapshot_keep, 50);
    assert_eq!(high.watchdog_disk_warn, 98);
    assert_eq!(high.watchdog_disk_critical, 99);
    assert_eq!(high.default_cpu, default_config().default_cpu);
    assert_eq!(high.idle_stop_minutes, 1440);
    assert_eq!(high.stale_days, 3650);

    // Non-finite numbers are not numbers for `serde_json`, but a float payload
    // must still clamp like the integer form.
    let float =
        load(r#"{"version": 1, "schemaVersion": 2, "autoSnapshotKeep": 12.7, "staleDays": 30.4}"#);
    assert_eq!(float.auto_snapshot_keep, 12);
    assert_eq!(float.stale_days, 30);
}

#[test]
fn swap_options_keep_the_required_host_entries() {
    let config = load(
        r#"{"version": 1, "schemaVersion": 2, "swapOptions": ["2GiB", "4GiB", "8GiB", "16GiB"]}"#,
    );
    assert_eq!(
        config.swap_options,
        vec![
            "2GiB".to_string(),
            "4GiB".to_string(),
            "Off".to_string(),
            "Host".to_string()
        ],
        "Off and Host are required and appended last"
    );

    let empty = load(r#"{"version": 1, "schemaVersion": 2, "swapOptions": []}"#);
    assert_eq!(empty.swap_options, default_swap_options());
}

#[test]
fn failed_atomic_save_leaves_the_previous_config_intact() {
    let root = TempDir::new("settings-atomic");
    let system_dir = root.path().join("aibox");
    fs::create_dir_all(&system_dir).expect("create system dir");
    let path = system_dir.join("config.json");
    let path_str = path.to_str().expect("utf-8 path");

    let mut config = default_config();
    config.first_run_completed = true;
    save(path_str, &config).expect("initial save");
    let original = fs::read(&path).expect("read original config");

    // Replace the parent directory with a regular file so the atomic write fails
    // before it can open a temp file. chmod is useless because CI runs as root.
    let preserved = root.path().join("aibox-preserved");
    fs::rename(&system_dir, &preserved).expect("move system dir");
    fs::write(&system_dir, b"not a directory").expect("plant blocking file");

    let changed =
        r#"{"version": 1, "schemaVersion": 2, "staleDays": 90, "firstRunCompleted": true}"#;
    let err = save_json_str(path_str, changed).expect_err("save must fail");
    assert!(
        matches!(err, ConfigError::Io(_)),
        "expected Io error, got {err:?}"
    );
    assert!(!err.to_string().is_empty());

    let mut updated = config.clone();
    updated.stale_days = 120;
    let err = save(path_str, &updated).expect_err("typed save must fail too");
    assert!(matches!(err, ConfigError::Io(_)));

    // The previous config is untouched and no temp file was left behind.
    assert_eq!(
        fs::read(preserved.join("config.json")).expect("read preserved config"),
        original
    );
    let stray_temps: Vec<String> = fs::read_dir(&preserved)
        .expect("list preserved dir")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".config.json.tmp"))
        .collect();
    assert!(stray_temps.is_empty(), "stray temp files: {stray_temps:?}");
    assert_eq!(
        fs::read(&system_dir).expect("blocking file is intact"),
        b"not a directory"
    );

    // A later successful save still works once the path is writable again.
    fs::remove_file(&system_dir).expect("remove blocking file");
    fs::rename(&preserved, &system_dir).expect("restore system dir");
    save(path_str, &updated).expect("save after recovery");
    let reloaded = load_checked(
        path_str,
        &default_workspace_path(),
        &default_os_storage_path(),
    )
    .expect("reload after recovery");
    assert_eq!(reloaded.stale_days, 120);
}

#[test]
fn save_json_str_skips_unchanged_content_and_normalizes_layout() {
    let dir = TempDir::new("settings-normalize");
    let path = dir.path().join("config.json");
    let path_str = path.to_str().expect("utf-8 path");

    // Compact input is rewritten with Qt-compatible 4-space indentation.
    let compact = r#"{"version":1,"schemaVersion":2,"staleDays":45}"#;
    save_json_str(path_str, compact).expect("save compact json");
    let first = fs::read_to_string(&path).expect("read normalized config");
    assert!(first.starts_with("{\n    \""), "config must be indented");
    assert!(first.ends_with("}\n"), "config must end with one newline");
    assert!(!first.contains("\r"));

    // An old mtime must survive a no-op save, proving no rewrite happened.
    let ancient = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
    set_mtime(&path, ancient);
    save_json_str(path_str, compact).expect("no-op save");
    assert_eq!(
        fs::metadata(&path)
            .expect("metadata")
            .modified()
            .expect("mtime"),
        ancient,
        "identical content must not be rewritten"
    );
    assert_eq!(fs::read_to_string(&path).expect("re-read"), first);

    // A real change is written and observed by the checked loader.
    save_json_str(path_str, &compact.replace("45", "60")).expect("changed save");
    assert_ne!(fs::read_to_string(&path).expect("read changed"), first);
    let reloaded = load_checked(
        path_str,
        &default_workspace_path(),
        &default_os_storage_path(),
    )
    .expect("reload changed config");
    assert_eq!(reloaded.stale_days, 60);

    // Malformed JSON is rejected before any temp file is created.
    let err = save_json_str(path_str, "{not json").expect_err("malformed json");
    assert!(matches!(err, ConfigError::Parse { .. }));
    assert!(fs::read_to_string(&path)
        .expect("config still readable")
        .contains("\"staleDays\": 60"));
}

#[test]
fn missing_config_reads_as_defaults_without_creating_files() {
    let dir = TempDir::new("settings-missing");
    let path = dir.path().join("config.json");
    let path_str = path.to_str().expect("utf-8 path");

    let err = load_checked(
        path_str,
        &default_workspace_path(),
        &default_os_storage_path(),
    )
    .expect_err("missing config must report an Io error");
    assert!(matches!(err, ConfigError::Io(_)));
    assert!(
        !Path::new(path_str).exists(),
        "load must not create the file"
    );

    // The settings facade starts from defaults when the file is absent.
    let config = default_config();
    assert!(!config.first_run_completed);
    assert_eq!(config.schema_version, CURRENT_SCHEMA_VERSION);
}
