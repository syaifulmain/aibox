//! Config precedence and migration tests for the AIBox CLI, independent of
//! Incus. Every case uses a temporary HOME/XDG tree so the real host config is
//! never read or written.

mod common;
mod support;

use std::fs;

use aibox_core::config::model::{self, Config};
use aibox_core::config::settings::parse_config_json;
use aibox_core::config::CURRENT_SCHEMA_VERSION;
use aibox_core::engine::{Engine, ResolvedPaths};
use aibox_core::secrets::store::default_secrets_store_path;
use aibox_core::util::paths::{
    clean_path, configured_system_path, default_location_file_path, resolve_project_aibox_dir,
};

use common::TempDir;
use support::cli_harness::EnvGuard;

// ---------------------------------------------------------------------------
// Configuration precedence and migration
// ---------------------------------------------------------------------------

#[test]
fn config_precedence_prefers_location_override_then_xdg_then_home() {
    let root = TempDir::new("cli-config-precedence");
    let mut guard = EnvGuard::capture();
    let home = root.path().join("home");
    let xdg = root.path().join("xdg");
    fs::create_dir_all(&home).expect("home");
    fs::create_dir_all(&xdg).expect("xdg");
    guard.set("HOME", Some(&home.to_string_lossy()));
    guard.set("XDG_CONFIG_HOME", Some(&xdg.to_string_lossy()));
    guard.set("AIBOX_LOCATION_FILE", None);

    let default_location = clean_path(&format!("{}/aibox/location.json", xdg.display()));
    assert_eq!(default_location_file_path(), default_location);
    assert_eq!(
        configured_system_path(),
        clean_path(&format!("{}/aibox", home.display()))
    );

    let location = xdg.join("aibox/location.json");
    fs::create_dir_all(location.parent().expect("parent")).expect("location dir");
    fs::write(&location, r#"{"version":1,"systemPath":"~/custom-root"}"#).expect("write location");
    assert_eq!(
        configured_system_path(),
        clean_path(&format!("{}/custom-root", home.display()))
    );

    fs::write(&location, r#"{"version":1,"systemPath":"relative-root"}"#).expect("write location");
    assert_eq!(
        configured_system_path(),
        clean_path(&format!("{}/relative-root", home.display()))
    );

    // AIBOX_LOCATION_FILE wins over XDG, including a relative systemPath.
    let override_file = root.path().join("override/location.json");
    fs::create_dir_all(override_file.parent().expect("parent")).expect("override dir");
    fs::write(
        &override_file,
        r#"{"version":1,"systemPath":"/tmp/aibox-override-root"}"#,
    )
    .expect("write override");
    guard.set(
        "AIBOX_LOCATION_FILE",
        Some(&override_file.to_string_lossy()),
    );
    assert_eq!(
        default_location_file_path(),
        clean_path(&override_file.to_string_lossy())
    );
    assert_eq!(configured_system_path(), "/tmp/aibox-override-root");

    // Whitespace-only overrides fall back to the XDG default.
    guard.set("AIBOX_LOCATION_FILE", Some("   "));
    assert_eq!(default_location_file_path(), default_location);

    // AIBOX_SECRETS_PATH is the documented secrets-store override.
    guard.set("AIBOX_SECRETS_PATH", Some("/tmp/aibox-custom-secrets.json"));
    assert_eq!(
        default_secrets_store_path(),
        "/tmp/aibox-custom-secrets.json"
    );
    guard.set("AIBOX_SECRETS_PATH", Some("   "));
    assert_eq!(
        default_secrets_store_path(),
        clean_path(&format!("{}/aibox/secrets.json", xdg.display()))
    );
}

#[test]
fn config_precedence_finds_legacy_dot_aibox_and_standard_aibox_dirs() {
    let root = TempDir::new("cli-config-project-dirs");
    let mut guard = EnvGuard::capture();
    let home = root.path().join("home");
    fs::create_dir_all(&home).expect("home");
    guard.set("HOME", Some(&home.to_string_lossy()));
    guard.set("AIBOX_LOCATION_FILE", None);

    let project = root.path().join("project");
    fs::create_dir_all(project.join(".aibox")).expect("legacy dir");
    assert_eq!(
        resolve_project_aibox_dir(&project.to_string_lossy(), "/tmp"),
        clean_path(&format!("{}/.aibox", project.display()))
    );

    // A standard `aibox/` directory wins once it exists.
    fs::create_dir_all(project.join("aibox")).expect("standard dir");
    assert_eq!(
        resolve_project_aibox_dir(&project.to_string_lossy(), "/tmp"),
        clean_path(&format!("{}/aibox", project.display()))
    );

    // An explicit path ending in `aibox` or `.aibox` is used as-is.
    assert_eq!(
        resolve_project_aibox_dir(&project.join(".aibox").to_string_lossy(), "/tmp"),
        clean_path(&format!("{}/.aibox", project.display()))
    );

    // Relative paths resolve against cwd; `~` resolves against HOME.
    assert_eq!(
        resolve_project_aibox_dir("sub/proj", "/work"),
        "/work/sub/proj/aibox"
    );
    assert_eq!(
        resolve_project_aibox_dir("~/proj", "/work"),
        clean_path(&format!("{}/proj/aibox", home.display()))
    );

    let paths = ResolvedPaths::resolve(Some(&project.to_string_lossy()), true, "/tmp");
    assert_eq!(
        paths.system_path,
        clean_path(&format!("{}/aibox", project.display()))
    );
    assert_eq!(
        paths.config_file_path,
        clean_path(&format!("{}/aibox/config.json", project.display()))
    );

    let no_override = ResolvedPaths::resolve(None, true, &project.to_string_lossy());
    assert_eq!(
        no_override.system_path,
        clean_path(&format!("{}/aibox", project.display()))
    );
}

#[test]
fn engine_reads_legacy_config_and_new_fields_use_defaults() {
    let root = TempDir::new("cli-config-legacy");
    let mut guard = EnvGuard::capture();
    let home = root.path().join("home");
    fs::create_dir_all(&home).expect("home");
    guard.set("HOME", Some(&home.to_string_lossy()));
    guard.set("AIBOX_LOCATION_FILE", None);

    let project = root.path().join("legacy-project");
    let legacy = project.join(".aibox");
    fs::create_dir_all(&legacy).expect("legacy dir");
    fs::write(
        legacy.join("config.json"),
        r#"{
            "version": 1,
            "firstRunCompleted": true,
            "workspaceBase": "~/legacy-workspaces",
            "staleDays": 45,
            "customPluginFlag": true
        }"#,
    )
    .expect("write legacy config");

    let engine = Engine::new(Some(&project.to_string_lossy()), true, "/tmp");
    assert_eq!(
        engine.paths.config_file_path,
        clean_path(&format!("{}/.aibox/config.json", project.display()))
    );
    assert!(engine.config.first_run_completed);
    assert_eq!(engine.config.stale_days, 45);
    assert_eq!(
        engine.config.workspace_base,
        clean_path(&format!("{}/legacy-workspaces", home.display()))
    );
    assert_eq!(engine.config.schema_version, CURRENT_SCHEMA_VERSION);
    assert_eq!(engine.config.theme_mode_override, "auto");
    assert_eq!(
        engine.config.extra.get("customPluginFlag"),
        Some(&serde_json::json!(true))
    );

    // Once an `aibox/` directory appears, the standard location wins even
    // though the legacy config still exists.
    fs::create_dir_all(project.join("aibox")).expect("standard dir");
    let standard = Engine::new(Some(&project.to_string_lossy()), true, "/tmp");
    assert_eq!(
        standard.paths.config_file_path,
        clean_path(&format!("{}/aibox/config.json", project.display()))
    );
    assert!(!standard.config.first_run_completed);
}

#[test]
fn legacy_and_unknown_config_fields_survive_load_save_and_corruption() {
    let root = TempDir::new("cli-config-migration");
    let mut guard = EnvGuard::capture();
    let home = root.path().join("home");
    fs::create_dir_all(&home).expect("home");
    guard.set("HOME", Some(&home.to_string_lossy()));
    guard.set("AIBOX_LOCATION_FILE", None);

    let system = root.path().join("project/aibox");
    fs::create_dir_all(&system).expect("system dir");
    let config_path = system.join("config.json");
    let config_path_str = config_path.to_string_lossy().to_string();

    fs::write(
        &config_path,
        r#"{
            "version": 1,
            "firstRunCompleted": true,
            "workspaceBase": 42,
            "autoSnapshotKeep": "lots",
            "diffExcludes": ".git/",
            "unknownPlugin": {"enabled": true}
        }"#,
    )
    .expect("write old config");

    let loaded = model::load_checked(&config_path_str, "/tmp/ws", "/tmp/os")
        .expect("old config still loads");
    assert_eq!(loaded.schema_version, CURRENT_SCHEMA_VERSION);
    assert_eq!(loaded.workspace_base, "/tmp/ws");
    assert_eq!(loaded.auto_snapshot_keep, 5);
    assert!(loaded.diff_excludes.contains(&".git/".to_string()));
    assert_eq!(
        loaded.extra.get("unknownPlugin"),
        Some(&serde_json::json!({"enabled": true}))
    );

    model::save(&config_path_str, &loaded).expect("save migrated config");
    let rewritten = fs::read_to_string(&config_path).expect("read saved config");
    assert!(!rewritten.contains("\"schemaVersion\": 1"), "{rewritten}");
    assert!(rewritten.contains("\"unknownPlugin\""), "{rewritten}");
    assert!(!rewritten.contains("\"workspaceBase\": 42"), "{rewritten}");
    let reloaded = model::load_checked(&config_path_str, "/tmp/ws", "/tmp/os")
        .expect("reload migrated config");
    assert_eq!(reloaded, loaded);

    // Wrong-shaped roots and truncated JSON return typed errors, and neither a
    // failed load nor an observing `Engine::new` rewrites the broken file.
    assert!(model::load_from_str_checked("[1,2,3]", "/tmp/ws", "/tmp/os").is_err());
    let truncated = r#"{ "version": 1, "firstRunCompleted": true"#;
    fs::write(&config_path, truncated).expect("write truncated config");
    let before = fs::read(&config_path).expect("read truncated");
    assert!(model::load_checked(&config_path_str, "/tmp/ws", "/tmp/os").is_err());
    let engine = Engine::new(Some(&system.to_string_lossy()), true, "/tmp");
    assert!(!engine.config.first_run_completed);
    assert_eq!(fs::read(&config_path).expect("read again"), before);
    let leftovers = fs::read_dir(&system)
        .expect("list system dir")
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp"))
        .count();
    assert_eq!(leftovers, 0);

    // A failed atomic save leaves the previous config byte-identical.
    fs::write(&config_path, "{\"version\":1,\"schemaVersion\":2}").expect("write valid config");
    let previous = fs::read(&config_path).expect("read previous");
    let preserved = root.path().join("preserved");
    fs::rename(&system, &preserved).expect("move system dir aside");
    fs::write(&system, b"not a directory").expect("block system path");
    let mut changed = Config::new_defaults("/tmp/ws", "/tmp/os");
    changed.stale_days = 90;
    assert!(model::save(&config_path_str, &changed).is_err());
    assert_eq!(
        fs::read(preserved.join("config.json")).expect("read preserved"),
        previous
    );

    // `config/settings` re-exports the same migration path.
    let parsed =
        parse_config_json(r#"{"version":1,"firstRunCompleted":true,"unknownPlugin":true}"#)
            .expect("settings parse");
    assert_eq!(parsed.schema_version, CURRENT_SCHEMA_VERSION);
    assert!(parsed.extra.contains_key("unknownPlugin"));
    assert!(parse_config_json("[]").is_err());
    assert!(parse_config_json("{broken").is_err());
}
