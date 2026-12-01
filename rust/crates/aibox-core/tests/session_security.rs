//! Session recording security tests: ANSI stripping across chunk boundaries,
//! size-capped UTF-8-safe log views, canary redaction, and retention pruning
//! that can never reach outside the sessions directory.
//!
//! Uses a real [`TempDir`] and real files; no network, Incus, or desktop.

mod common;
mod support;

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use aibox_core::secrets::store::save_secrets_store;
use aibox_core::session::{
    build_session_wrap_command, delete_recorded_session, effective_record_sessions,
    format_recorded_session_text, prepare_recorded_session_paths, prune_recorded_sessions,
    redact_session_log_file, redact_session_main, scan_recorded_sessions, sessions_dir_path,
    strip_ansi_sequences, StreamingAnsiStripper, DEFAULT_SESSION_VIEW_MAX_BYTES,
};

use common::{set_mtime, TempDir};
use support::cli_harness::EnvGuard;

// Mirrors the private streaming redactor chunk size; keep boundary fixtures in sync.
const CHUNK_BYTES: usize = 64 * 1024;

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn days_ago(days: u64) -> SystemTime {
    SystemTime::now() - std::time::Duration::from_secs(days * 86_400)
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// Writes a `<base>.log` + `<base>.timing` pair and ages both.
fn write_session(dir: &Path, base: &str, bytes: usize, when: SystemTime) -> (PathBuf, PathBuf) {
    let log = dir.join(format!("{base}.log"));
    let timing = dir.join(format!("{base}.timing"));
    fs::write(&log, vec![b'L'; bytes]).unwrap();
    fs::write(&timing, b"0.1 1\n").unwrap();
    set_mtime(&log, when);
    set_mtime(&timing, when);
    (log, timing)
}

fn mtime_ns(path: &Path) -> i128 {
    fs::metadata(path)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as i128
}

fn pair_json(log: &Path, timing: &Path, total_bytes: i64) -> Value {
    json!({
        "log_path": text(log),
        "timing_path": text(timing),
        "mtime_ms": mtime_ns(log),
        "total_bytes": total_bytes,
    })
}

const ANSI_SAMPLE: &str = "\x1b]0;htop — /workspace\x07\
                            \x1b[?1049h\x1b[?25l\x1b[1;1H\x1b(B\x1b[38;5;196mCPU:\x1b[0m 12%\r\n\
                            \x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\\r\n\
                            \x1bM\x1bE\x1bHcafé 🚀\x07\r\n\
                            \x1b[?25h\x1b[?1049l";

#[test]
fn ansi_stripping_matches_for_every_chunk_boundary() {
    let expected = "CPU: 12%\nlink\ncafé 🚀\n";
    assert_eq!(strip_ansi_sequences(ANSI_SAMPLE), expected);

    let bytes = ANSI_SAMPLE.as_bytes();
    for split in 0..=bytes.len() {
        let mut stripper = StreamingAnsiStripper::new();
        let mut out = Vec::new();
        stripper.feed_into(&bytes[..split], &mut out);
        stripper.feed_into(&bytes[split..], &mut out);
        stripper.finish_into(&mut out);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            expected,
            "mismatch when split at byte {split}"
        );
    }

    for chunk_size in [1usize, 2, 3, 5, 7] {
        let mut stripper = StreamingAnsiStripper::new();
        let mut out = Vec::new();
        for chunk in bytes.chunks(chunk_size) {
            stripper.feed_into(chunk, &mut out);
        }
        stripper.finish_into(&mut out);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            expected,
            "mismatch for chunk_size={chunk_size}"
        );
    }
}

#[test]
fn truncated_escape_sequences_flush_without_panicking() {
    assert_eq!(strip_ansi_sequences("\x1b"), "\x1b");
    assert_eq!(strip_ansi_sequences("\x1b["), "\x1b[");
    assert_eq!(strip_ansi_sequences("\x1b[1;"), "\x1b[1;");
    assert_eq!(
        strip_ansi_sequences("\x1b]0;unterminated"),
        "0;unterminated"
    );

    // An oversized OSC drops its prefix and keeps the payload as plain text.
    let oversized = format!("\x1b]{}", "x".repeat(5000));
    let out = strip_ansi_sequences(&oversized);
    assert_eq!(out.len(), 5000);
    assert!(!out.contains('\x1b'));

    // Split the truncated sequences at every byte too.
    for raw in ["\x1b", "\x1b[", "\x1b[1;", "\x1b]0;unterminated", "\x1b(B"] {
        let whole = strip_ansi_sequences(raw);
        for split in 0..=raw.len() {
            let mut stripper = StreamingAnsiStripper::new();
            let mut out = Vec::new();
            stripper.feed_into(&raw.as_bytes()[..split], &mut out);
            stripper.feed_into(&raw.as_bytes()[split..], &mut out);
            stripper.finish_into(&mut out);
            assert_eq!(String::from_utf8(out).unwrap(), whole, "raw={raw:?}");
        }
    }
}

#[test]
fn formatted_session_text_caps_size_without_splitting_utf8() {
    assert_eq!(format_recorded_session_text(b"", 1024), "");
    assert_eq!(format_recorded_session_text(b"plain\n", 1024), "plain\n");
    assert_eq!(
        format_recorded_session_text(b"\x1b[32mgreen\x1b[0m\r\n", 1024),
        "green\n"
    );

    // The cap never drops below 1 KiB, even for a tiny requested maximum.
    let small = format_recorded_session_text(&vec![b'a'; 2048], 1);
    assert!(small.starts_with("[... truncated to last 200 KB ...]\n"));
    assert!(small.len() <= 1024 + 40);

    // Cut lands on the second byte of a two-byte character.
    let mut raw = vec![b'A'; 1023];
    raw.extend_from_slice("é".as_bytes());
    raw.extend_from_slice(&vec![b'B'; 1023]);
    let out = format_recorded_session_text(&raw, 1024);
    assert!(out.starts_with("[... truncated to last 200 KB ...]\n"));
    assert!(
        !out.contains('\u{FFFD}'),
        "cap boundary split UTF-8: {out:?}"
    );

    // The raw tail window itself starts inside a multi-byte character.
    let mut raw = vec![b'a'; 101];
    raw.extend_from_slice("é".as_bytes());
    raw.extend_from_slice(&vec![b'b'; 2046]);
    let out = format_recorded_session_text(&raw, 1024);
    assert!(!out.contains('\u{FFFD}'), "raw window split UTF-8: {out:?}");

    // The default view keeps the newest tail and stays within its budget.
    let mut huge = vec![b'Z'; DEFAULT_SESSION_VIEW_MAX_BYTES as usize + 4096];
    huge.extend_from_slice("\nTAIL_AFTER_CAP\n".as_bytes());
    let out = format_recorded_session_text(&huge, DEFAULT_SESSION_VIEW_MAX_BYTES);
    assert!(out.contains("TAIL_AFTER_CAP"));
    assert!(out.len() <= DEFAULT_SESSION_VIEW_MAX_BYTES as usize + 128);
}

#[test]
fn session_log_redaction_removes_canaries_across_chunk_boundaries() {
    let dir = TempDir::new("sess-redact");
    let canary = "AIBOX_CANARY_session22_7d1f0c9a";
    let log = dir.path().join("box/1700000001.log");
    fs::create_dir_all(log.parent().unwrap()).unwrap();

    // Place the canary so it straddles the 64 KiB streaming chunk boundary and
    // append non-UTF-8 bytes that must survive untouched.
    let mut content = vec![b'a'; CHUNK_BYTES - 5];
    content.extend_from_slice(canary.as_bytes());
    content.extend_from_slice(b"\nnon-utf8:\xff\x00tail\n");
    fs::write(&log, &content).unwrap();
    fs::set_permissions(&log, fs::Permissions::from_mode(0o644)).unwrap();

    assert!(redact_session_log_file(&text(&log), &[canary.to_string()]));
    let after = fs::read(&log).unwrap();
    assert!(
        !contains_bytes(&after, canary.as_bytes()),
        "canary leaked into the redacted log"
    );
    assert!(contains_bytes(&after, b"[REDACTED]"));
    assert!(after.contains(&0xff));
    assert!(after.contains(&0x00));
    assert!(!redact_session_log_file(&text(&log), &[canary.to_string()]));
    assert_eq!(
        fs::metadata(&log).unwrap().permissions().mode() & 0o777,
        0o600
    );

    // Several canaries spread over the file all disappear.
    let second = "AIBOX_CANARY_session22_second";
    let mut content = Vec::new();
    content.extend_from_slice(b"head=");
    content.extend_from_slice(canary.as_bytes());
    content.extend_from_slice(&vec![b'f'; 70 * 1024]);
    content.extend_from_slice(b"\nmid=");
    content.extend_from_slice(second.as_bytes());
    content.extend_from_slice(b"\ntail=");
    content.extend_from_slice(canary.as_bytes());
    fs::write(&log, &content).unwrap();
    assert!(redact_session_log_file(
        &text(&log),
        &[canary.to_string(), second.to_string()]
    ));
    let after = fs::read(&log).unwrap();
    assert!(!contains_bytes(&after, canary.as_bytes()));
    assert!(!contains_bytes(&after, second.as_bytes()));

    // Nothing to do: no secrets, no file, empty log.
    assert!(!redact_session_log_file(&text(&log), &[]));
    assert!(!redact_session_log_file(
        &text(&dir.path().join("missing.log")),
        &[canary.to_string()]
    ));
    let empty_log = dir.path().join("box/1700000002.log");
    fs::write(&empty_log, b"").unwrap();
    assert!(!redact_session_log_file(
        &text(&empty_log),
        &[canary.to_string()]
    ));
}

#[test]
fn overlapping_secret_prefixes_redact_across_file_chunks() {
    let dir = TempDir::new("sess-overlap-canaries");
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time")
        .as_nanos();
    let shared = format!("AIBOX_CANARY_s43_{}_{}_shared", std::process::id(), nonce);
    let longer = format!("{shared}_extended");
    let log = dir.path().join("overlap.log");

    let mut content = vec![b'a'; CHUNK_BYTES - 7];
    content.extend_from_slice(longer.as_bytes());
    content.extend_from_slice(b"\xff\n");
    content.extend_from_slice(shared.as_bytes());
    content.push(b'\n');
    fs::write(&log, &content).unwrap();
    fs::set_permissions(&log, fs::Permissions::from_mode(0o644)).unwrap();

    let secrets = vec![shared.clone(), longer.clone()];
    assert!(redact_session_log_file(&text(&log), &secrets));
    let after = fs::read(&log).unwrap();
    assert!(
        !contains_bytes(&after, shared.as_bytes()),
        "shared canary prefix survived redaction"
    );
    assert!(!contains_bytes(&after, longer.as_bytes()));
    assert!(
        !contains_bytes(&after, b"_extended"),
        "longer secret leaked after its prefix was redacted"
    );
    assert!(contains_bytes(&after, b"[REDACTED]"));
    assert!(
        contains_bytes(&after, &[0xff]),
        "invalid byte was rewritten"
    );
    assert_eq!(
        fs::metadata(&log).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!redact_session_log_file(&text(&log), &secrets));
}

#[test]
fn prune_respects_per_environment_and_total_byte_limits() {
    let dir = TempDir::new("sess-prune");
    let root = dir.path().join("sessions");
    let alpha = root.join("alpha");
    fs::create_dir_all(&alpha).unwrap();

    let (a1, _) = write_session(&alpha, "1700000001", 100, days_ago(30));
    let (a2, _) = write_session(&alpha, "1700000002", 100, days_ago(20));
    let (a3, _) = write_session(&alpha, "1700000003", 100, days_ago(10));

    assert_eq!(prune_recorded_sessions(&text(&root), 2, 0), 1);
    assert!(!a1.exists());
    assert!(a2.exists());
    assert!(a3.exists());

    let beta = root.join("beta");
    fs::create_dir_all(&beta).unwrap();
    write_session(&beta, "1700000011", 1024, days_ago(9));
    let (b2, _) = write_session(&beta, "1700000012", 1024, days_ago(8));
    let (b3, _) = write_session(&beta, "1700000013", 1024, days_ago(7));
    let _ = b2;

    let deleted = prune_recorded_sessions(&text(&root), 10, 2500);
    assert!(deleted > 0, "global size cap deleted nothing");

    let remaining: i64 = scan_recorded_sessions(&text(&root))
        .iter()
        .map(|item| item["sizeBytes"].as_i64().unwrap())
        .sum();
    assert!(remaining <= 2500, "remaining bytes {remaining} over cap");
    assert!(b3.exists(), "the newest session must survive");

    // Every surviving path is still inside the sessions root.
    for item in scan_recorded_sessions(&text(&root)) {
        let log_path = item["logPath"].as_str().unwrap();
        assert!(Path::new(log_path).starts_with(&root));
    }
}

#[test]
fn prune_never_deletes_files_outside_the_sessions_root() {
    let dir = TempDir::new("sess-contain");
    let root = dir.path().join("sessions");
    let alpha = root.join("alpha");
    fs::create_dir_all(&alpha).unwrap();

    let (legit_old, legit_old_timing) = write_session(&alpha, "1700000001", 10, days_ago(20));
    let (legit_new, legit_new_timing) = write_session(&alpha, "1700000002", 10, days_ago(10));

    let outside = dir.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    let victim = outside.join("victim.log");
    let victim_timing = outside.join("victim.timing");
    fs::write(&victim, b"do not delete").unwrap();
    fs::write(&victim_timing, b"0.1 1\n").unwrap();

    // A tampered index points one entry outside the root while the env mtime
    // still matches, so the cached fast path is used.
    let index = json!({
        "version": 1,
        "envs": {
            "alpha": {
                "dir_mtime_ms": mtime_ns(&alpha),
                "entries": [
                    pair_json(&victim, &victim_timing, 16),
                    pair_json(&legit_old, &legit_old_timing, 10),
                    pair_json(&legit_new, &legit_new_timing, 10),
                ],
            }
        }
    });
    fs::write(root.join("sessions.idx"), index.to_string()).unwrap();

    let deleted = prune_recorded_sessions(&text(&root), 1, 0);
    assert_eq!(deleted, 1);
    assert_eq!(fs::read(&victim).unwrap(), b"do not delete");
    assert!(victim_timing.exists());
    assert!(
        !legit_old.exists(),
        "legitimate oldest session still pruned"
    );
    assert!(legit_new.exists());

    let rewritten = fs::read_to_string(root.join("sessions.idx")).unwrap();
    assert!(
        !rewritten.contains(&text(&victim)),
        "hostile index entry survived the rewrite"
    );
}

#[test]
fn prune_rejects_dotdot_and_symlinked_parent_entries() {
    let dir = TempDir::new("sess-index-hostile-parents");
    let root = dir.path().join("sessions");
    let alpha = root.join("alpha");
    fs::create_dir_all(&alpha).unwrap();

    let (legit_old, legit_old_timing) = write_session(&alpha, "1700000001", 10, days_ago(20));
    let (legit_new, legit_new_timing) = write_session(&alpha, "1700000002", 10, days_ago(10));

    let outside = dir.path().join("outside");
    fs::create_dir_all(&outside).unwrap();

    let dotdot_log = outside.join("dotdot.log");
    let dotdot_timing = outside.join("dotdot.timing");
    fs::write(&dotdot_log, b"dotdot sentinel").unwrap();
    fs::write(&dotdot_timing, b"0.1 1\n").unwrap();
    set_mtime(&dotdot_log, days_ago(40));
    set_mtime(&dotdot_timing, days_ago(40));
    let dotdot_before = fs::read(&dotdot_log).unwrap();

    let linked_log = outside.join("linked.log");
    let linked_timing = outside.join("linked.timing");
    fs::write(&linked_log, b"symlink sentinel").unwrap();
    fs::write(&linked_timing, b"0.1 1\n").unwrap();
    set_mtime(&linked_log, days_ago(35));
    set_mtime(&linked_timing, days_ago(35));
    let linked_before = fs::read(&linked_log).unwrap();
    symlink(&outside, alpha.join("linked")).unwrap();

    let dotdot_path = format!("{}/../../outside/dotdot.log", text(&alpha));
    let dotdot_timing_path = format!("{}/../../outside/dotdot.timing", text(&alpha));
    let linked_path = text(&alpha.join("linked/linked.log"));
    let linked_timing_path = text(&alpha.join("linked/linked.timing"));
    let index = json!({
        "version": 1,
        "envs": {
            "alpha": {
                "dir_mtime_ms": mtime_ns(&alpha),
                "entries": [
                    pair_json(&PathBuf::from(&dotdot_path), &PathBuf::from(&dotdot_timing_path), 21),
                    pair_json(&PathBuf::from(&linked_path), &PathBuf::from(&linked_timing_path), 22),
                    pair_json(&legit_old, &legit_old_timing, 16),
                    pair_json(&legit_new, &legit_new_timing, 16),
                ],
            }
        }
    });
    fs::write(root.join("sessions.idx"), index.to_string()).unwrap();

    assert_eq!(prune_recorded_sessions(&text(&root), 1, 0), 1);
    assert!(!legit_old.exists());
    assert!(legit_new.exists());
    assert!(legit_new_timing.exists());
    assert_eq!(fs::read(&dotdot_log).unwrap(), dotdot_before);
    assert_eq!(fs::read(&linked_log).unwrap(), linked_before);
    assert_eq!(fs::read(&dotdot_timing).unwrap(), b"0.1 1\n");
    assert_eq!(fs::read(&linked_timing).unwrap(), b"0.1 1\n");

    let rewritten = fs::read_to_string(root.join("sessions.idx")).unwrap();
    assert!(!rewritten.contains("dotdot.timing"));
    assert!(!rewritten.contains("linked.timing"));
    let parsed: Value = serde_json::from_str(&rewritten).unwrap();
    let entries = parsed["envs"]["alpha"]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["log_path"], text(&legit_new));
}

#[test]
fn prune_skips_symlinked_environment_directories() {
    let dir = TempDir::new("sess-symlink-env");
    let root = dir.path().join("sessions");
    fs::create_dir_all(&root).unwrap();
    let outside_env = dir.path().join("outside-env");
    fs::create_dir_all(&outside_env).unwrap();

    let (old_log, _) = write_session(&outside_env, "1700000001", 10, days_ago(30));
    let (new_log, _) = write_session(&outside_env, "1700000002", 10, days_ago(10));
    symlink(&outside_env, root.join("linked")).unwrap();

    assert_eq!(prune_recorded_sessions(&text(&root), 1, 0), 0);
    assert!(old_log.exists());
    assert!(new_log.exists());

    assert_eq!(
        prune_recorded_sessions(&text(&dir.path().join("missing")), 1, 0),
        0
    );
}

#[test]
fn session_paths_and_wrap_fallbacks_cover_edge_inputs() {
    let dir = TempDir::new("sess-paths-edge");
    let state = dir.path().join("state");
    let state_str = text(&state);
    assert_eq!(
        sessions_dir_path(&state_str),
        format!("{state_str}/sessions")
    );
    assert!(prepare_recorded_session_paths(&state_str, "!!!").is_none());

    let (first_log, first_timing) =
        prepare_recorded_session_paths(&state_str, "dev").expect("first paths");
    assert!(first_log.contains("/sessions/dev/"));
    assert!(first_timing.ends_with(".timing"));
    fs::write(&first_log, b"old").unwrap();
    let (second_log, _) = prepare_recorded_session_paths(&state_str, "dev").expect("new paths");
    assert_ne!(first_log, second_log, "existing log was reused");
    assert_eq!(
        fs::metadata(state.join("sessions/dev"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );

    assert!(effective_record_sessions(true, " 1 "));
    assert!(!effective_record_sessions(true, "0"));
    assert!(effective_record_sessions(false, "TRUE"));
    assert!(!effective_record_sessions(false, "inherit"));

    let inner = "incus exec dev -- bash";
    assert_eq!(
        build_session_wrap_command("", "log", "timing", "bin", "s", true),
        ""
    );
    assert_eq!(
        build_session_wrap_command(inner, "", "timing", "bin", "s", true),
        inner
    );
    assert_eq!(
        build_session_wrap_command(inner, "log", "", "bin", "s", true),
        inner
    );
    let no_redact = build_session_wrap_command(inner, "log", "timing", "", "", true);
    assert!(no_redact.contains("script -q -f"));
    assert!(!no_redact.contains("--redact-session"));
}

#[test]
fn scan_and_delete_cover_missing_root_and_timing_outside_root() {
    let dir = TempDir::new("sess-scan-delete");
    let root = dir.path().join("sessions");
    assert!(scan_recorded_sessions(&text(&root)).is_empty());
    assert_eq!(prune_recorded_sessions(&text(&root), 20, 1000), 0);

    let env_dir = root.join("dev");
    fs::create_dir_all(&env_dir).unwrap();
    fs::write(env_dir.join("notes.txt"), b"not a session").unwrap();
    let log = env_dir.join("1700000001.log");
    fs::write(&log, b"log").unwrap();
    // A non-epoch basename falls back to the file mtime for its timestamp.
    fs::write(env_dir.join("plain.log"), b"plain").unwrap();

    let items = scan_recorded_sessions(&text(&root));
    assert_eq!(items.len(), 2);
    assert!(items.iter().all(|item| item["envName"] == "dev"));
    assert!(items.iter().any(|item| item["id"] == "dev/plain"));
    assert!(items
        .iter()
        .all(|item| !item["hasTiming"].as_bool().unwrap()));

    let outside_timing = dir.path().join("outside.timing");
    fs::write(&outside_timing, b"timing").unwrap();
    assert!(delete_recorded_session(&text(&root), &text(&log), &text(&outside_timing)).is_ok());
    assert!(!log.exists());
    assert!(
        outside_timing.exists(),
        "timing outside the root was deleted"
    );
}

#[test]
fn prune_rebuilds_corrupt_and_version_mismatch_indexes() {
    let dir = TempDir::new("sess-index-edge");
    let root = dir.path().join("sessions");
    let env = root.join("dev");
    fs::create_dir_all(&env).unwrap();
    for base in ["100", "101", "102"] {
        write_session(&env, base, 8, days_ago(10));
    }
    let root_str = text(&root);
    let idx_path = root.join("sessions.idx");

    fs::write(&idx_path, b"{not json").unwrap();
    assert_eq!(prune_recorded_sessions(&root_str, 2, 1_000_000), 1);
    let rebuilt: Value =
        serde_json::from_slice(&fs::read(&idx_path).unwrap()).expect("rebuilt index");
    assert_eq!(rebuilt["version"], 1);
    assert_eq!(
        rebuilt["envs"]["dev"]["entries"].as_array().unwrap().len(),
        2
    );

    fs::write(&idx_path, json!({"version": 99, "envs": {}}).to_string()).unwrap();
    assert_eq!(prune_recorded_sessions(&root_str, 1, 1_000_000), 1);
    let rebuilt: Value =
        serde_json::from_slice(&fs::read(&idx_path).unwrap()).expect("rebuilt index again");
    assert_eq!(
        rebuilt["envs"]["dev"]["entries"].as_array().unwrap().len(),
        1
    );
}

#[test]
fn redact_session_main_uses_stores_and_prunes_sessions() {
    let dir = TempDir::new("sess-redact-main");
    let mut guard = EnvGuard::capture();
    let store = dir.path().join("secrets.json");
    guard.set("AIBOX_SECRETS_PATH", Some(&text(&store)));
    let global_canary = "AIBOX_CANARY_session34_global";
    let env_canary = "AIBOX_CANARY_session34_env";
    save_secrets_store(
        &text(&store),
        &[("GLOBAL_TOKEN".to_string(), global_canary.to_string())],
        &[],
        &[],
    )
    .unwrap();
    save_secrets_store(
        &text(&dir.path().join("secrets.d/box.json")),
        &[("ENV_TOKEN".to_string(), env_canary.to_string())],
        &[],
        &[],
    )
    .unwrap();

    let log = dir.path().join("box/1700000001.log");
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    fs::write(
        &log,
        format!("global={global_canary}\nenv={env_canary}\nsafe\n"),
    )
    .unwrap();

    let sessions = dir.path().join("sessions");
    fs::create_dir_all(sessions.join("box")).unwrap();
    for index in 1..=21 {
        write_session(
            &sessions.join("box"),
            &format!("17000000{index:02}"),
            8,
            days_ago(index),
        );
    }
    assert_eq!(redact_session_main(&text(&log), &text(&sessions)), 0);
    let after = fs::read_to_string(&log).unwrap();
    assert!(!after.contains(global_canary));
    assert!(!after.contains(env_canary));
    assert!(after.contains("[REDACTED]"));
    assert_eq!(
        fs::metadata(&log).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(scan_recorded_sessions(&text(&sessions)).len(), 20);

    // No secrets store still succeeds and enforces the 0600 log mode.
    guard.set(
        "AIBOX_SECRETS_PATH",
        Some(&text(&dir.path().join("absent/secrets.json"))),
    );
    let plain_log = dir.path().join("box/1700000002.log");
    fs::write(&plain_log, b"plain\n").unwrap();
    assert_eq!(redact_session_main(&text(&plain_log), ""), 0);
    assert_eq!(
        fs::metadata(&plain_log).unwrap().permissions().mode() & 0o777,
        0o600
    );
}
