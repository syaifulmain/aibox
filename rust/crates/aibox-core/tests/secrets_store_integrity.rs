//! Integrity tests for the on-disk secrets store.
//!
//! The store must survive corrupt input, failed writes, and two concurrent
//! writers without ever turning into invalid JSON or leaking a secret value.
//! Every scenario uses a random `AIBOX_CANARY_*` value and asserts that a
//! failed path never writes it to a file, a temp file, or an error message.

mod common;

use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aibox_core::secrets::{
    build_secret_env_file_content, environment_secrets_dir_path, environment_secrets_store_path,
    is_safe_environment_file_name, load_secret_name_list, load_secrets_store, save_secrets_store,
    SecretsError, SecretsState,
};

/// Deterministic-yet-unique canary so a leak can never be confused with data.
fn test_canary() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!(
        "AIBOX_CANARY_{:08x}{nanos:032x}{seq:04x}",
        std::process::id()
    )
}

fn store_path(dir: &Path) -> PathBuf {
    dir.join("config").join("secrets.json")
}

fn path_str(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

type ToleratedStoreCase = (&'static str, &'static [u8], Vec<(String, String)>);

fn mode_of(path: &Path) -> u32 {
    fs::metadata(path)
        .unwrap_or_else(|e| panic!("stat {}: {e}", path.display()))
        .permissions()
        .mode()
        & 0o777
}

/// Writes a fixture store with the `0600` mode the loader requires.
fn write_fixture(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create fixture parent");
    }
    fs::write(path, bytes).expect("write fixture");
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).expect("chmod fixture");
}

/// The loader checks the mode bit explicitly, so loosening a fixture works
/// even when the suite runs as root.
fn make_loose_store(path: &Path, pairs: &[(String, String)], hidden: &[String]) {
    save_secrets_store(&path_str(path), pairs, &[], hidden).expect("seed loose store");
    fs::set_permissions(path, fs::Permissions::from_mode(0o644)).expect("loosen fixture mode");
    assert_eq!(mode_of(path), 0o644);
}

/// Seeds a per-environment store whose disabled list must survive repair.
fn make_loose_environment_store(path: &Path, pairs: &[(String, String)], disabled: &[String]) {
    save_secrets_store(&path_str(path), pairs, disabled, &[]).expect("seed loose env store");
    fs::set_permissions(path, fs::Permissions::from_mode(0o644)).expect("loosen fixture mode");
    assert_eq!(mode_of(path), 0o644);
}

fn temp_entries(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return found;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().contains(".tmp."))
        {
            found.push(path);
        }
    }
    found
}

fn assert_tree_has_no_needle(dir: &Path, needle: &str) {
    for entry in fs::read_dir(dir).unwrap_or_else(|e| panic!("read {}: {e}", dir.display())) {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            assert_tree_has_no_needle(&path, needle);
        } else {
            let bytes = fs::read(&path).expect("read file");
            assert!(
                !String::from_utf8_lossy(&bytes).contains(needle),
                "secret canary leaked into {}",
                path.display()
            );
        }
    }
}

fn file_names_under(dir: &Path) -> Vec<String> {
    let mut names = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return names;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            names.extend(file_names_under(&path));
        } else if let Some(name) = path.file_name() {
            names.push(name.to_string_lossy().into_owned());
        }
    }
    names
}

fn wait_for_file(path: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if path.exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    path.exists()
}

fn helper_binary() -> PathBuf {
    env::current_exe().expect("path of the running test binary")
}

fn spawn_helper(test_name: &str, variables: &[(&str, String)]) -> Child {
    let mut command = Command::new(helper_binary());
    command
        .args(["--exact", test_name, "--ignored", "--nocapture"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (key, value) in variables {
        command.env(key, value);
    }
    command.spawn().expect("spawn helper process")
}

fn assert_success(mut child: Child, label: &str) {
    let status = child.wait().expect("wait for helper");
    assert!(
        status.success(),
        "{label} helper failed with {status}; see the helper's exit code"
    );
}

#[test]
fn store_and_directory_modes_are_0600_and_0700() {
    let dir = common::TempDir::new("secrets-modes");
    let store = store_path(dir.path());
    let store_str = path_str(&store);
    let canary = test_canary();

    save_secrets_store(
        &store_str,
        &[("GLOBAL_MODE_KEY".to_string(), canary.clone())],
        &[],
        &[],
    )
    .expect("save global store");

    assert_eq!(mode_of(&store), 0o600, "global store must be 0600");
    assert_eq!(
        mode_of(store.parent().expect("store parent")),
        0o700,
        "global store directory must be 0700"
    );

    let mut state = SecretsState::new(store_str.clone());
    state.reload_secrets(false);
    assert!(state.secrets_error.is_empty(), "{}", state.secrets_error);
    state
        .save_environment_secret("alpha", "ENV_MODE_KEY", &canary, &[], false)
        .expect("save environment store");

    let env_store = environment_secrets_store_path(&store_str, "alpha");
    let env_path = Path::new(&env_store);
    let env_dir = PathBuf::from(environment_secrets_dir_path(&store_str));
    assert_eq!(env_dir, store.parent().unwrap().join("secrets.d"));
    assert_eq!(env_path.parent(), Some(env_dir.as_path()));
    assert_eq!(mode_of(env_path), 0o600, "environment store must be 0600");
    assert_eq!(mode_of(&env_dir), 0o700, "secrets.d must be 0700");

    // The lock anchor left behind for later writers must not be readable by
    // group or others either.
    let env_lock = PathBuf::from(format!("{env_store}.lock"));
    assert_eq!(mode_of(&env_lock), 0o600, "lock anchor must be 0600");

    // A loose mode on the store is refused on load instead of being trusted.
    fs::set_permissions(&store, fs::Permissions::from_mode(0o640)).expect("loosen store mode");
    let err = load_secrets_store(&store_str).expect_err("loose mode must be refused");
    assert!(
        matches!(err, SecretsError::InsecurePermissions { .. }),
        "expected InsecurePermissions, got {err}"
    );
}

#[test]
fn corrupt_store_inputs_fail_cleanly_or_load_empty() {
    let dir = common::TempDir::new("secrets-corrupt");
    let canary = test_canary();

    let parse_cases: &[(&str, Vec<u8>)] = &[
        (
            "truncated.json",
            format!("{{\"secrets\":[{{\"name\":\"CUT_KEY\",\"value\":\"{canary}\"").into_bytes(),
        ),
        ("not_json.json", b"this is not json\n".to_vec()),
        ("empty.json", Vec::new()),
        (
            "invalid_utf8.json",
            b"{\"secrets\":[{\"name\":\"BAD\",\"value\":\"\xff\xfe\"}]}".to_vec(),
        ),
        ("nul_bytes.json", b"{\"secrets\":\0}".to_vec()),
    ];
    for (name, bytes) in parse_cases {
        let path = dir.path().join(name);
        write_fixture(&path, bytes);
        let err = load_secrets_store(&path_str(&path))
            .expect_err("malformed JSON must return a clean error");
        let message = err.to_string();
        assert!(
            !message.contains(&canary),
            "{name}: parse error leaked the canary: {message}"
        );
        assert!(
            matches!(err, SecretsError::Io(_) | SecretsError::Parse { .. }),
            "{name}: unexpected error kind: {err}"
        );
    }

    let ok_cases: &[ToleratedStoreCase] = &[
        (
            "wrong_types.json",
            br#"{"secrets":"nope","disabled":"x","hiddenInInstances":7}"#,
            Vec::new(),
        ),
        (
            "array_with_garbage.json",
            br#"[42,null,{"name":7,"value":[]},{"name":"OK_KEY","value":"kept"}]"#,
            vec![("OK_KEY".to_string(), "kept".to_string())],
        ),
        (
            "duplicate_names.json",
            br#"[{"name":"DUP_KEY","value":"first"},{"name":"DUP_KEY","value":"second"}]"#,
            vec![("DUP_KEY".to_string(), "first".to_string())],
        ),
        (
            "duplicate_json_keys.json",
            br#"[{"name":"FIRST_KEY","name":"LAST_KEY","value":"v"}]"#,
            vec![("LAST_KEY".to_string(), "v".to_string())],
        ),
        ("top_level_object.json", br#"{}"#, Vec::new()),
        ("top_level_array.json", br#"[]"#, Vec::new()),
        ("top_level_scalar.json", br#""text""#, Vec::new()),
    ];
    for (name, bytes, expected) in ok_cases {
        let path = dir.path().join(name);
        write_fixture(&path, bytes);
        let loaded = load_secrets_store(&path_str(&path))
            .unwrap_or_else(|e| panic!("{name}: expected a tolerated document, got {e}"));
        assert_eq!(&loaded, expected, "{name}: unexpected pairs");
    }

    // The name-list accessor degrades to an empty list rather than failing the
    // whole UI when only that key or the file itself is malformed.
    let malformed = dir.path().join("disabled_malformed.json");
    write_fixture(
        &malformed,
        br#"{"disabled":[1,"OK_KEY","OK_KEY","bad-name"]}"#,
    );
    assert_eq!(
        aibox_core::secrets::load_secret_name_list(&path_str(&malformed), "disabled"),
        vec!["OK_KEY".to_string()]
    );
    let broken = dir.path().join("disabled_broken.json");
    write_fixture(&broken, b"{not valid");
    assert!(aibox_core::secrets::load_secret_name_list(&path_str(&broken), "disabled").is_empty());
}

#[test]
fn corrupt_store_is_never_overwritten_by_a_save() {
    let dir = common::TempDir::new("secrets-corrupt-save");
    let store = store_path(dir.path());
    let store_str = path_str(&store);
    let existing_canary = test_canary();
    let new_canary = test_canary();
    let corrupted =
        format!("{{\"secrets\":[{{\"name\":\"CUT_KEY\",\"value\":\"{existing_canary}\"");
    write_fixture(&store, corrupted.as_bytes());

    let mut state = SecretsState::new(store_str.clone());
    state.reload_secrets(false);
    assert!(
        !state.secrets_error.is_empty(),
        "a truncated store must be reported"
    );
    assert!(state.secrets.is_empty());

    let err = state
        .save_secret("NEW_KEY", &new_canary, false)
        .expect_err("saving over a corrupt store must fail");
    assert!(!err.to_string().contains(&new_canary));

    assert_eq!(
        fs::read(&store).expect("read store"),
        corrupted.as_bytes(),
        "the corrupt file must be preserved for manual recovery"
    );
    assert_eq!(mode_of(&store), 0o600);
    assert!(
        temp_entries(store.parent().unwrap()).is_empty(),
        "a failed save must not leave temp files behind"
    );
    assert_tree_has_no_needle(dir.path(), &new_canary);
}

#[test]
fn hostile_environment_names_are_rejected_and_contained() {
    let dir = common::TempDir::new("secrets-traversal");
    let store = store_path(dir.path());
    let store_str = path_str(&store);
    save_secrets_store(&store_str, &[], &[], &[]).expect("create empty store");

    let long_name = "a".repeat(65);
    let hostile: &[&str] = &[
        "",
        " ",
        ".",
        "..",
        "../escape",
        "../../etc/passwd",
        "alpha/beta",
        "alpha\\beta",
        "/etc/passwd",
        "..\\escape",
        "UPPER",
        "with space",
        "tab\tname",
        "newline\nname",
        "nul\0name",
        "control\u{7f}name",
        "-leading-dash",
        "dot.name",
        "alpha.json",
        long_name.as_str(),
        "caf\u{e9}",
    ];
    for name in hostile {
        assert!(
            !is_safe_environment_file_name(name),
            "{name:?} must not be accepted as a store file name"
        );
        assert_eq!(
            environment_secrets_store_path(&store_str, name),
            "",
            "{name:?} must not resolve to a store path"
        );
    }

    for name in ["alpha", "a", "a1", "1alpha", "alpha-beta", &"a".repeat(64)] {
        assert!(
            is_safe_environment_file_name(name),
            "{name:?} must stay valid"
        );
        let resolved = environment_secrets_store_path(&store_str, name);
        let expected_name = format!("{name}.json");
        assert_eq!(
            Path::new(&resolved).file_name(),
            Some(std::ffi::OsStr::new(&expected_name))
        );
        assert_eq!(
            Path::new(&resolved).parent(),
            Some(Path::new(&environment_secrets_dir_path(&store_str)))
        );
    }

    let mut state = SecretsState::new(store_str.clone());
    let canary = test_canary();
    for name in ["../escape", "alpha/beta", "..", ""] {
        let err = state
            .save_environment_secret(name, "ESCAPE_KEY", &canary, &[], false)
            .expect_err("hostile environment name must be rejected");
        assert!(
            matches!(err, SecretsError::NoEnvironmentSelected { .. }),
            "{name:?}: unexpected error {err}"
        );
    }

    let names = file_names_under(dir.path());
    assert!(
        !names
            .iter()
            .any(|name| name == "escape.json" || name == "escape"),
        "a hostile name created a file outside the store: {names:?}"
    );
    assert_tree_has_no_needle(dir.path(), &canary);
}

#[test]
fn two_concurrent_processes_keep_both_secrets() {
    let dir = common::TempDir::new("secrets-concurrent");
    let store = store_path(dir.path());
    let store_str = path_str(&store);
    let base_canary = test_canary();
    let alpha_canary = test_canary();
    let beta_canary = test_canary();
    save_secrets_store(
        &store_str,
        &[("BASE_KEY".to_string(), base_canary.clone())],
        &[],
        &[],
    )
    .expect("seed store");

    let go = dir.path().join("go");
    // Many sequential saves per writer widen the read-modify-write window, so
    // an unlocked implementation loses updates instead of occasionally winning
    // the race by luck.
    const SAVES_PER_WRITER: usize = 25;
    let alpha = spawn_helper(
        "secrets_writer_helper",
        &[
            ("AIBOX_TEST_SECRETS_STORE", store_str.clone()),
            ("AIBOX_TEST_SECRET_PREFIX", "ALPHA_KEY_".to_string()),
            ("AIBOX_TEST_SECRET_COUNT", SAVES_PER_WRITER.to_string()),
            ("AIBOX_TEST_SECRET_VALUE", alpha_canary.clone()),
            ("AIBOX_TEST_SECRET_GO", path_str(&go)),
        ],
    );
    let beta = spawn_helper(
        "secrets_writer_helper",
        &[
            ("AIBOX_TEST_SECRETS_STORE", store_str.clone()),
            ("AIBOX_TEST_SECRET_PREFIX", "BETA_KEY_".to_string()),
            ("AIBOX_TEST_SECRET_COUNT", SAVES_PER_WRITER.to_string()),
            ("AIBOX_TEST_SECRET_VALUE", beta_canary.clone()),
            ("AIBOX_TEST_SECRET_GO", path_str(&go)),
        ],
    );
    fs::write(&go, b"go").expect("release the writers");
    assert_success(alpha, "alpha writer");
    assert_success(beta, "beta writer");

    // The serialized read-modify-write must keep every update, so the file is
    // valid JSON with all keys instead of the last writer winning.
    let bytes = fs::read(&store).expect("read store");
    let document: serde_json::Value =
        serde_json::from_slice(&bytes).expect("store must stay valid JSON");
    assert_eq!(
        document["secrets"].as_array().map(Vec::len),
        Some(1 + 2 * SAVES_PER_WRITER),
        "lost update: {document}"
    );
    let loaded = load_secrets_store(&store_str).expect("reload store");
    assert!(
        loaded
            .iter()
            .any(|(existing, found)| existing == "BASE_KEY" && found == &base_canary),
        "the seeded secret was lost: {loaded:?}"
    );
    for (prefix, base) in [("ALPHA_KEY_", &alpha_canary), ("BETA_KEY_", &beta_canary)] {
        for index in 0..SAVES_PER_WRITER {
            let name = format!("{prefix}{index}");
            let expected = format!("{base}-{index}");
            assert!(
                loaded
                    .iter()
                    .any(|(existing, found)| existing == &name && found == &expected),
                "{name} was lost: {loaded:?}"
            );
        }
    }
    assert_eq!(mode_of(&store), 0o600);
    assert!(
        temp_entries(store.parent().unwrap()).is_empty(),
        "concurrent writers must not leave temp files"
    );
}

#[test]
fn failed_environment_store_write_keeps_previous_file() {
    let dir = common::TempDir::new("secrets-env-atomic");
    let store = store_path(dir.path());
    let store_str = path_str(&store);
    let old_canary = test_canary();
    let new_canary = test_canary();

    let mut state = SecretsState::new(store_str.clone());
    state.reload_secrets(false);
    state
        .save_environment_secret("alpha", "OLD_KEY", &old_canary, &[], false)
        .expect("seed environment store");
    let env_path = PathBuf::from(environment_secrets_store_path(&store_str, "alpha"));
    let original = fs::read(&env_path).expect("read environment store");

    let go = dir.path().join("go");
    let pid_file = dir.path().join("helper.pid");
    let error_file = dir.path().join("helper.error");
    let child = spawn_helper(
        "secrets_environment_failure_helper",
        &[
            ("AIBOX_TEST_SECRETS_STORE", store_str.clone()),
            ("AIBOX_TEST_ENV_NAME", "alpha".to_string()),
            ("AIBOX_TEST_SECRET_NAME", "NEW_KEY".to_string()),
            ("AIBOX_TEST_SECRET_VALUE", new_canary.clone()),
            ("AIBOX_TEST_PID_FILE", path_str(&pid_file)),
            ("AIBOX_TEST_ERROR_FILE", path_str(&error_file)),
            ("AIBOX_TEST_SECRET_GO", path_str(&go)),
        ],
    );

    assert!(
        wait_for_file(&pid_file, Duration::from_secs(20)),
        "helper did not report its pid"
    );
    let pid: u32 = fs::read_to_string(&pid_file)
        .expect("read helper pid")
        .trim()
        .parse()
        .expect("helper pid is a number");
    let file_name = env_path
        .file_name()
        .expect("environment store file name")
        .to_string_lossy()
        .into_owned();

    // Exhaust the sixteenth-and-fewer sibling temp names so `create_new` fails
    // for every attempt, without relying on directory permissions (root).
    let mut planted = Vec::new();
    for seq in 0..64 {
        let candidate = env_path
            .parent()
            .expect("store parent")
            .join(format!(".{file_name}.tmp.{pid}.{seq}"));
        fs::write(&candidate, b"").expect("plant temp candidate");
        fs::set_permissions(&candidate, fs::Permissions::from_mode(0o600))
            .expect("chmod temp candidate");
        planted.push(candidate);
    }

    fs::write(&go, b"go").expect("release the failing writer");
    assert_success(child, "environment writer");

    let message = fs::read_to_string(&error_file).expect("read helper error");
    assert!(!message.is_empty(), "the helper must record the failure");
    assert!(!message.contains(&new_canary), "error leaked the canary");
    assert_eq!(
        fs::read(&env_path).expect("read environment store"),
        original,
        "a failed environment write must keep the previous file byte-identical"
    );
    assert_eq!(mode_of(&env_path), 0o600);
    for candidate in &planted {
        assert!(
            candidate.exists() && fs::read(candidate).expect("read candidate").is_empty(),
            "the writer must not have written through a planted temp candidate"
        );
    }
    assert_tree_has_no_needle(dir.path(), &new_canary);
}

#[test]
fn secret_assignment_and_visibility_updates_are_idempotent() {
    let dir = common::TempDir::new("secrets-idempotent");
    let store = store_path(dir.path());
    let store_str = path_str(&store);
    let global_canary = test_canary();
    let local_canary = test_canary();
    save_secrets_store(
        &store_str,
        &[("GLOBAL_KEY".to_string(), global_canary)],
        &[],
        &[],
    )
    .expect("seed global store");

    let mut state = SecretsState::new(store_str.clone());
    state.reload_secrets(false);
    state
        .save_environment_secret("alpha", "ALPHA_LOCAL", &local_canary, &[], false)
        .expect("save environment secret");
    state.reload_environment_secrets("alpha", &[], false);
    assert!(state.environment_secrets_error.is_empty());
    assert_eq!(state.environment_secrets.len(), 2);

    assert!(state.update_environment_secret_assignments("alpha", &["GLOBAL_KEY".to_string()]));
    let assigned = state.environment_secrets.clone();
    assert!(
        !state.update_environment_secret_assignments("alpha", &["GLOBAL_KEY".to_string()]),
        "repeating the same assignment must not report a change"
    );
    assert_eq!(state.environment_secrets, assigned);

    // A mismatched environment never mutates the cached rows.
    assert!(!state.update_environment_secret_assignments("beta", &[]));
    assert_eq!(state.environment_secrets, assigned);

    // Environment-local rows keep their own assigned flag.
    assert!(state.update_environment_secret_assignments("alpha", &[]));
    let local = state
        .environment_secrets
        .iter()
        .find(|row| row.name == "ALPHA_LOCAL")
        .expect("local row");
    assert!(local.assigned);

    // Hiding the same global secret twice persists one entry only.
    state
        .set_global_secret_environment_visible("GLOBAL_KEY", false, false)
        .expect("hide global secret");
    state
        .set_global_secret_environment_visible("GLOBAL_KEY", false, false)
        .expect("hide global secret twice");
    assert_eq!(state.hidden_global_secrets, vec!["GLOBAL_KEY".to_string()]);
    state.reload_secrets(false);
    assert_eq!(state.hidden_global_secrets, vec!["GLOBAL_KEY".to_string()]);

    state
        .set_global_secret_environment_visible("GLOBAL_KEY", true, false)
        .expect("show global secret");
    state
        .set_global_secret_environment_visible("GLOBAL_KEY", true, false)
        .expect("show global secret twice");
    assert!(state.hidden_global_secrets.is_empty());
    state.reload_secrets(false);
    assert!(state.hidden_global_secrets.is_empty());

    let err = state
        .set_global_secret_environment_visible("MISSING_KEY", false, false)
        .expect_err("unknown secret must be reported");
    assert!(matches!(err, SecretsError::SecretNotFound { .. }));
    assert!(state.hidden_global_secrets.is_empty());
}

#[test]
fn environment_secret_deletions_are_scoped_and_idempotent() {
    let dir = common::TempDir::new("secrets-scoped-delete");
    let store = store_path(dir.path());
    let store_str = path_str(&store);
    let global_canary = test_canary();
    let alpha_canary = test_canary();
    let beta_canary = test_canary();
    save_secrets_store(
        &store_str,
        &[("GLOBAL_KEY".to_string(), global_canary.clone())],
        &[],
        &[],
    )
    .expect("seed global store");

    let mut state = SecretsState::new(store_str.clone());
    state.reload_secrets(false);
    state
        .save_environment_secret("alpha", "SHARED_LOCAL", &alpha_canary, &[], false)
        .expect("save alpha secret");
    state
        .save_environment_secret("beta", "SHARED_LOCAL", &beta_canary, &[], false)
        .expect("save beta secret");

    state
        .delete_environment_secret("alpha", "SHARED_LOCAL", &[], false)
        .expect("delete alpha secret");
    let err = state
        .delete_environment_secret("alpha", "SHARED_LOCAL", &[], false)
        .expect_err("deleting twice must fail cleanly");
    assert!(matches!(err, SecretsError::SecretNotFound { .. }));

    let beta_resolved = state
        .resolve_environment_secrets("beta", &[], false)
        .expect("resolve beta");
    assert_eq!(
        beta_resolved,
        vec![("SHARED_LOCAL".to_string(), beta_canary.clone())],
        "deleting alpha's secret must not touch beta's"
    );
    assert!(state
        .resolve_environment_secrets("alpha", &[], false)
        .expect("resolve alpha")
        .is_empty());

    // Disabling is local to one environment and reversible.
    state
        .set_environment_local_secret_enabled("beta", "SHARED_LOCAL", false, &[], false)
        .expect("disable beta secret");
    assert!(state
        .resolve_environment_secrets("beta", &[], false)
        .expect("resolve disabled beta")
        .is_empty());
    state
        .set_environment_local_secret_enabled("beta", "SHARED_LOCAL", true, &[], false)
        .expect("enable beta secret");
    assert_eq!(
        state
            .resolve_environment_secrets("beta", &[], false)
            .expect("resolve enabled beta")
            .len(),
        1
    );

    // Global secrets stay read-only from an environment.
    let err = state
        .delete_environment_secret("beta", "GLOBAL_KEY", &[], false)
        .expect_err("global secrets cannot be deleted from an environment");
    assert!(matches!(err, SecretsError::GlobalSecretReadOnly { .. }));
    let resolved = state
        .resolve_environment_secrets("beta", &["GLOBAL_KEY".to_string()], false)
        .expect("resolve global");
    assert!(
        resolved
            .iter()
            .any(|(name, value)| name == "GLOBAL_KEY" && value == &global_canary),
        "the global secret must still resolve: {resolved:?}"
    );
    assert_eq!(resolved.len(), 2, "beta's own secret must still resolve");

    // Deleting the global secret leaves both environment files intact.
    state
        .delete_secret("GLOBAL_KEY", false)
        .expect("delete global");
    assert_eq!(
        state
            .resolve_environment_secrets("beta", &[], false)
            .expect("resolve beta after global delete"),
        vec![("SHARED_LOCAL".to_string(), beta_canary)]
    );
    assert_eq!(
        load_secrets_store(&store_str).expect("reload global"),
        Vec::new()
    );
}

#[test]
fn loose_global_store_delete_repairs_mode() {
    let dir = common::TempDir::new("secrets-loose-delete");
    let store = store_path(dir.path());
    let store_str = path_str(&store);
    let target_canary = test_canary();
    let kept_canary = test_canary();
    make_loose_store(
        &store,
        &[
            ("DELETE_KEY".to_string(), target_canary.clone()),
            ("KEEP_KEY".to_string(), kept_canary.clone()),
        ],
        &["KEEP_KEY".to_string()],
    );

    let mut state = SecretsState::new(store_str.clone());
    state.reload_secrets(false);
    assert!(
        !state.secrets_error.is_empty(),
        "loose mode must be refused"
    );
    state
        .delete_secret("DELETE_KEY", false)
        .expect("delete from loose store");

    assert_eq!(mode_of(&store), 0o600);
    assert!(state.secrets_error.is_empty());
    assert!(!state.secrets_error.contains(&target_canary));
    let pairs = load_secrets_store(&store_str).expect("store readable after repair");
    assert!(!pairs.iter().any(|(name, _)| name == "DELETE_KEY"));
    assert!(pairs
        .iter()
        .any(|(name, value)| name == "KEEP_KEY" && value == &kept_canary));
    assert!(
        load_secret_name_list(&store_str, "hiddenInInstances").contains(&"KEEP_KEY".to_string()),
        "repair must preserve existing visibility bindings"
    );
    assert!(!state.secrets.iter().any(|(name, _)| name == "DELETE_KEY"));
    assert_tree_has_no_needle(dir.path(), &target_canary);
}

#[test]
fn loose_global_store_visibility_repairs_mode() {
    let dir = common::TempDir::new("secrets-loose-visibility");
    let store = store_path(dir.path());
    let store_str = path_str(&store);
    let canary = test_canary();
    make_loose_store(&store, &[("VISIBLE_KEY".to_string(), canary.clone())], &[]);

    let mut state = SecretsState::new(store_str.clone());
    state.reload_secrets(false);
    state
        .set_global_secret_environment_visible("VISIBLE_KEY", false, false)
        .expect("hide secret in loose store");
    assert_eq!(mode_of(&store), 0o600);
    assert_eq!(
        load_secret_name_list(&store_str, "hiddenInInstances"),
        vec!["VISIBLE_KEY".to_string()]
    );

    state
        .set_global_secret_environment_visible("VISIBLE_KEY", false, false)
        .expect("hiding twice must stay idempotent");
    assert_eq!(
        load_secret_name_list(&store_str, "hiddenInInstances"),
        vec!["VISIBLE_KEY".to_string()]
    );

    let pairs = load_secrets_store(&store_str).expect("store readable after repair");
    assert!(pairs
        .iter()
        .any(|(name, value)| name == "VISIBLE_KEY" && value == &canary));

    state
        .set_global_secret_environment_visible("VISIBLE_KEY", true, false)
        .expect("show secret");
    assert_eq!(mode_of(&store), 0o600);
    assert!(load_secret_name_list(&store_str, "hiddenInInstances").is_empty());
    assert!(!state.secrets_error.contains(&canary));
}

#[test]
fn loose_environment_store_write_paths_repair_mode() {
    let dir = common::TempDir::new("secrets-loose-environment");
    let store = store_path(dir.path());
    let store_str = path_str(&store);
    save_secrets_store(&store_str, &[], &[], &[]).expect("seed global store");
    let env_store = PathBuf::from(environment_secrets_store_path(&store_str, "alpha"));
    let env_str = path_str(&env_store);
    let add_canary = test_canary();
    let keep_canary = test_canary();
    let survivor_canary = test_canary();
    make_loose_environment_store(
        &env_store,
        &[
            ("KEEP_KEY".to_string(), keep_canary.clone()),
            ("SURVIVOR_KEY".to_string(), survivor_canary.clone()),
        ],
        &["SURVIVOR_KEY".to_string()],
    );

    let mut state = SecretsState::new(store_str.clone());
    state.reload_secrets(false);
    state.reload_environment_secrets("alpha", &[], false);

    state
        .save_environment_secret("alpha", "ADD_KEY", &add_canary, &[], false)
        .expect("add to loose environment store");
    assert_eq!(mode_of(&env_store), 0o600);
    state
        .delete_environment_secret("alpha", "KEEP_KEY", &[], false)
        .expect("delete from loose environment store");
    assert_eq!(mode_of(&env_store), 0o600);
    state
        .set_environment_local_secret_enabled("alpha", "ADD_KEY", false, &[], false)
        .expect("disable secret in loose environment store");
    assert_eq!(mode_of(&env_store), 0o600);

    let pairs = load_secrets_store(&env_str).expect("environment store readable after repair");
    assert!(pairs
        .iter()
        .any(|(name, value)| name == "ADD_KEY" && value == &add_canary));
    assert!(!pairs.iter().any(|(name, _)| name == "KEEP_KEY"));
    let disabled = load_secret_name_list(&env_str, "disabled");
    assert!(disabled.contains(&"SURVIVOR_KEY".to_string()));
    assert!(disabled.contains(&"ADD_KEY".to_string()));
    assert!(!state.environment_secrets_error.contains(&add_canary));
}

#[test]
fn corrupt_loose_store_is_not_partially_rewritten() {
    let dir = common::TempDir::new("secrets-loose-corrupt");
    let store = store_path(dir.path());
    let store_str = path_str(&store);
    let canary = test_canary();
    let corrupt = b"{\"secrets\":[{\"name\":\"TARGET_KEY\"";
    if let Some(parent) = store.parent() {
        fs::create_dir_all(parent).expect("create fixture parent");
    }
    fs::write(&store, corrupt).expect("write corrupt fixture");
    fs::set_permissions(&store, fs::Permissions::from_mode(0o644)).expect("loosen fixture mode");
    let original = fs::read(&store).expect("read corrupt fixture");

    let mut state = SecretsState::new(store_str.clone());
    let err = state
        .save_secret("NEW_KEY", &canary, false)
        .expect_err("corrupt store must return a parse error");
    assert!(matches!(err, SecretsError::Parse { .. }), "{err}");
    assert!(!err.to_string().contains(&canary));
    assert_eq!(fs::read(&store).expect("reread fixture"), original);
    assert_eq!(mode_of(&store), 0o644);

    let err = state
        .delete_secret("TARGET_KEY", false)
        .expect_err("delete must surface the parse error");
    assert!(matches!(err, SecretsError::Parse { .. }), "{err}");
    assert!(!err.to_string().contains(&canary));
    assert_eq!(fs::read(&store).expect("reread fixture"), original);
    assert_eq!(mode_of(&store), 0o644);

    let err = state
        .set_global_secret_environment_visible("TARGET_KEY", false, false)
        .expect_err("visibility toggle must surface the parse error");
    assert!(matches!(err, SecretsError::Parse { .. }), "{err}");
    assert!(!err.to_string().contains(&canary));
    assert_eq!(fs::read(&store).expect("reread fixture"), original);
    assert_eq!(mode_of(&store), 0o644);
    assert_tree_has_no_needle(dir.path(), &canary);
}

#[test]
fn loose_environment_store_is_refused_on_read_without_repair() {
    let dir = common::TempDir::new("secrets-loose-read");
    let store = store_path(dir.path());
    let store_str = path_str(&store);
    let env_store = PathBuf::from(environment_secrets_store_path(&store_str, "alpha"));
    let canary = test_canary();
    save_secrets_store(
        &path_str(&env_store),
        &[("LOCAL_KEY".to_string(), canary.clone())],
        &[],
        &[],
    )
    .expect("seed environment store");
    fs::set_permissions(&env_store, fs::Permissions::from_mode(0o644)).expect("loosen store mode");
    let original = fs::read(&env_store).expect("read fixture");

    let state = SecretsState::new(store_str.clone());
    let err = state
        .resolve_environment_secrets("alpha", &[], false)
        .expect_err("loose environment store must be refused on read");
    assert!(
        matches!(err, SecretsError::InsecurePermissions { .. }),
        "{err}"
    );
    assert!(err.to_string().contains("chmod 600"), "{err}");
    assert!(!err.to_string().contains(&canary));
    assert_eq!(fs::read(&env_store).expect("reread fixture"), original);
    assert_eq!(
        mode_of(&env_store),
        0o644,
        "reading must not repair the mode silently"
    );

    let mut state = SecretsState::new(store_str);
    state
        .save_environment_secret("alpha", "SECOND_KEY", "value", &[], false)
        .expect("the write path repairs the mode");
    assert_eq!(mode_of(&env_store), 0o600);
    let resolved = state
        .resolve_environment_secrets("alpha", &[], false)
        .expect("resolve after repair");
    assert!(resolved
        .iter()
        .any(|(name, value)| name == "LOCAL_KEY" && value == &canary));
}

#[test]
fn environment_file_export_hides_secrets() {
    let dir = common::TempDir::new("secrets-env-export");
    let store = store_path(dir.path());
    let store_str = path_str(&store);
    let visible_canary = test_canary();
    let hidden_canary = test_canary();
    let local_canary = test_canary();
    save_secrets_store(
        &store_str,
        &[
            ("VISIBLE_KEY".to_string(), visible_canary.clone()),
            ("HIDDEN_KEY".to_string(), hidden_canary.clone()),
        ],
        &[],
        &["HIDDEN_KEY".to_string()],
    )
    .expect("seed global store");
    let env_store = PathBuf::from(environment_secrets_store_path(&store_str, "alpha"));
    save_secrets_store(
        &path_str(&env_store),
        &[("LOCAL_KEY".to_string(), local_canary.clone())],
        &[],
        &[],
    )
    .expect("seed environment store");

    let mut state = SecretsState::new(store_str.clone());
    state.reload_secrets(false);
    let resolved = state
        .resolve_environment_secrets(
            "alpha",
            &["VISIBLE_KEY".to_string(), "HIDDEN_KEY".to_string()],
            false,
        )
        .expect("resolve secrets for export");
    let content = build_secret_env_file_content(&resolved);
    let export_path = dir.path().join("exported.env");
    fs::write(&export_path, &content).expect("write exported env file");
    fs::set_permissions(&export_path, fs::Permissions::from_mode(0o600))
        .expect("chmod exported env file");
    let written = fs::read_to_string(&export_path).expect("read exported env file");

    assert!(written.contains(&format!("VISIBLE_KEY='{visible_canary}'\n")));
    assert!(written.contains(&format!("LOCAL_KEY='{local_canary}'\n")));
    assert!(!written.contains(&hidden_canary));
    assert!(!path_str(&export_path).contains(&hidden_canary));
    assert!(!written.contains("HIDDEN_KEY="));
    assert!(!state.secrets_error.contains(&hidden_canary));
    assert!(!state.environment_secrets_error.contains(&hidden_canary));
}

#[test]
fn concurrent_writer_survives_permission_recovery() {
    let dir = common::TempDir::new("secrets-loose-concurrent");
    let store = store_path(dir.path());
    let store_str = path_str(&store);
    let base_canary = test_canary();
    let parent_canary = test_canary();
    let alpha_canary = test_canary();
    let beta_canary = test_canary();
    make_loose_store(
        &store,
        &[("BASE_KEY".to_string(), base_canary.clone())],
        &[],
    );

    let go = dir.path().join("go");
    let alpha = spawn_helper(
        "secrets_writer_helper",
        &[
            ("AIBOX_TEST_SECRETS_STORE", store_str.clone()),
            ("AIBOX_TEST_SECRET_PREFIX", "ALPHA_KEY_".to_string()),
            ("AIBOX_TEST_SECRET_COUNT", "8".to_string()),
            ("AIBOX_TEST_SECRET_VALUE", alpha_canary.clone()),
            ("AIBOX_TEST_SECRET_GO", path_str(&go)),
        ],
    );
    let beta = spawn_helper(
        "secrets_writer_helper",
        &[
            ("AIBOX_TEST_SECRETS_STORE", store_str.clone()),
            ("AIBOX_TEST_SECRET_PREFIX", "BETA_KEY_".to_string()),
            ("AIBOX_TEST_SECRET_COUNT", "8".to_string()),
            ("AIBOX_TEST_SECRET_VALUE", beta_canary.clone()),
            ("AIBOX_TEST_SECRET_GO", path_str(&go)),
        ],
    );

    fs::write(&go, b"go").expect("release both writers");
    assert_success(alpha, "alpha writer");
    assert_success(beta, "beta writer");

    let pairs = load_secrets_store(&store_str).expect("store readable after both writers");
    assert_eq!(pairs.len(), 17, "both writers must keep every update");
    assert!(pairs
        .iter()
        .any(|(name, value)| name == "BASE_KEY" && value == &base_canary));
    for index in 0..8 {
        let alpha_name = format!("ALPHA_KEY_{index}");
        let beta_name = format!("BETA_KEY_{index}");
        assert!(pairs.iter().any(
            |(name, value)| name == &alpha_name && value == &format!("{alpha_canary}-{index}")
        ));
        assert!(pairs
            .iter()
            .any(|(name, value)| name == &beta_name && value == &format!("{beta_canary}-{index}")));
    }
    assert_eq!(mode_of(&store), 0o600);
    assert!(temp_entries(store.parent().expect("store parent")).is_empty());

    // A fresh writer can acquire the lock immediately after the children exit.
    let mut state = SecretsState::new(store_str.clone());
    state.reload_secrets(false);
    state
        .save_secret("PARENT_KEY", &parent_canary, false)
        .expect("parent writer must acquire the released lock");
    assert_eq!(mode_of(&store), 0o600);
    assert!(load_secrets_store(&store_str)
        .expect("store after parent write")
        .iter()
        .any(|(name, value)| name == "PARENT_KEY" && value == &parent_canary));
}

/// Seeded xorshift keeps the round-trip property deterministic in the release
/// profile, where `panic = "abort"` rules out a shrinking proptest harness.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        assert_ne!(seed, 0);
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, upper: usize) -> usize {
        (self.next_u64() % upper as u64) as usize
    }
}

/// NUL is excluded because environment values cannot carry it end to end.
const VALUE_ALPHABET: &str = "aZ09 '\"\\$`!*?[]{}();&|<>~#%=,.:/_+-\t\n\u{e9}\u{1F600}";

fn random_value(rng: &mut Rng, max_len: usize) -> String {
    let alphabet: Vec<char> = VALUE_ALPHABET.chars().collect();
    let len = rng.below(max_len + 1);
    (0..len)
        .map(|_| alphabet[rng.below(alphabet.len())])
        .collect()
}

fn assert_env_file_round_trips(path: &Path, name: &str, value: &str, context: &str) {
    let content = build_secret_env_file_content(&[(name.to_string(), value.to_string())]);
    fs::write(path, &content).expect("write env fixture");
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).expect("chmod env fixture");

    let syntax = Command::new("/bin/bash")
        .arg("-n")
        .arg(path)
        .output()
        .expect("run bash -n");
    assert!(
        syntax.status.success(),
        "{context}: bash -n rejected {:?}: {}",
        value,
        String::from_utf8_lossy(&syntax.stderr)
    );

    let output = Command::new("/bin/bash")
        .args([
            "-c",
            ". \"$1\"; printf '%s' \"${!2}\"",
            "bash",
            &path.to_string_lossy(),
            name,
        ])
        .output()
        .expect("source env file");
    assert!(
        output.status.success(),
        "{context}: sourcing failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("utf8 output"),
        value,
        "{context}: value changed through the env file"
    );
}

#[test]
fn arbitrary_values_round_trip_through_env_file_and_bash() {
    let dir = common::TempDir::new("secrets-round-trip");
    let path = dir.path().join("values.env");

    let fixed = [
        "",
        "line1\nline2",
        "it's $HOME $(id) `uname` \\ end",
        "\"quoted\" = tab\tend",
        "\u{e9}\u{1F600} unicode",
        "'",
        "\\",
        "\n",
    ];
    for (idx, value) in fixed.iter().enumerate() {
        assert_env_file_round_trips(&path, "ROUND_TRIP_KEY", value, &format!("fixed case {idx}"));
    }

    let mut rng = Rng::new(0x7A11_0C5E_1234_ABCD);
    for case in 0..40 {
        let value = random_value(&mut rng, 24);
        assert_env_file_round_trips(
            &path,
            &format!("ROUND_TRIP_{case}"),
            &value,
            &format!("random case {case}"),
        );
    }
}

/// Child process entry point used by the concurrency test. It is `#[ignore]`d
/// so a normal suite run never executes it in the parent process.
#[test]
#[ignore = "spawned by two_concurrent_processes_keep_both_secrets"]
fn secrets_writer_helper() {
    let Ok(store) = env::var("AIBOX_TEST_SECRETS_STORE") else {
        return;
    };
    let prefix = env::var("AIBOX_TEST_SECRET_PREFIX").expect("secret name prefix");
    let count: usize = env::var("AIBOX_TEST_SECRET_COUNT")
        .expect("secret count")
        .parse()
        .expect("numeric secret count");
    let value = env::var("AIBOX_TEST_SECRET_VALUE").expect("secret value");
    let go = env::var("AIBOX_TEST_SECRET_GO").expect("go path");
    if !wait_for_file(Path::new(&go), Duration::from_secs(20)) {
        std::process::exit(3);
    }

    let mut state = SecretsState::new(store);
    state.reload_secrets(false);
    for index in 0..count {
        let name = format!("{prefix}{index}");
        let secret = format!("{value}-{index}");
        if state.save_secret(&name, &secret, false).is_err() {
            std::process::exit(2);
        }
    }
}

/// Child process entry point used by the failed-write test. It reports its pid,
/// waits for the planted temp candidates, then proves the save fails.
#[test]
#[ignore = "spawned by failed_environment_store_write_keeps_previous_file"]
fn secrets_environment_failure_helper() {
    let Ok(store) = env::var("AIBOX_TEST_SECRETS_STORE") else {
        return;
    };
    let env_name = env::var("AIBOX_TEST_ENV_NAME").expect("environment name");
    let name = env::var("AIBOX_TEST_SECRET_NAME").expect("secret name");
    let value = env::var("AIBOX_TEST_SECRET_VALUE").expect("secret value");
    let pid_file = env::var("AIBOX_TEST_PID_FILE").expect("pid file");
    let error_file = env::var("AIBOX_TEST_ERROR_FILE").expect("error file");
    let go = env::var("AIBOX_TEST_SECRET_GO").expect("go path");

    fs::write(&pid_file, std::process::id().to_string()).expect("write helper pid");
    if !wait_for_file(Path::new(&go), Duration::from_secs(20)) {
        std::process::exit(3);
    }

    let mut state = SecretsState::new(store);
    state.reload_secrets(false);
    match state.save_environment_secret(&env_name, &name, &value, &[], false) {
        Ok(()) => std::process::exit(4),
        Err(err) => {
            fs::write(&error_file, err.to_string()).expect("record helper error");
        }
    }
}
