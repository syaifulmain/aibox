//! Deterministic property tests for pure helpers that accept external input.
//!
//! The release profile aborts on panic, so `proptest` cannot shrink failures
//! here. These tests use a seeded xorshift generator instead: every case is
//! reproducible, and each assertion reports the seed, case index, and input.
//! The existing `shell_quote` property test in `util::shell` is intentionally
//! not duplicated.

use std::collections::HashSet;
use std::env;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use chrono::{Local, TimeZone};
use serde_json::{json, Value};

use aibox_core::backup::export::entries_from_values;
use aibox_core::backup::{manifest_path_for, BackupManifest};
use aibox_core::config::settings::parse_diff_excludes;
use aibox_core::network::allowlist::parse_allowlist_entries;
use aibox_core::secrets::redact::{redact_secrets, redact_secrets_bytes};
use aibox_core::snapshot::auto::{is_auto_snapshot_name, parse_auto_snapshot_timestamp};
use aibox_core::util::names::sanitize_name;
use aibox_core::util::size::parse_size_bytes;
use aibox_core::workspace::diff::parse_rsync_itemize;

const CASES: usize = 300;

// Constant seeds keep every run identical; the values are arbitrary non-zero
// xorshift states so the streams do not share prefixes.
const SEED_NAMES: u64 = 0x9E37_79B9_7F4A_7C15;
const SEED_SIZE: u64 = 0xD1B5_4A32_D192_ED03;
const SEED_TIMESTAMP: u64 = 0x2545_F491_4F6C_DD1D;
const SEED_RSYNC: u64 = 0x94D0_49BB_1331_11EB;
const SEED_EXCLUDES: u64 = 0xC0FF_EE00_1234_5678;
const SEED_ALLOWLIST: u64 = 0x853C_49E6_748F_EA9B;
const SEED_REDACT: u64 = 0x2F8A_1C4D_6B9E_0375;
const SEED_MANIFEST: u64 = 0x1F83_D9AB_5BE0_CD19;

/// Shell metacharacters, whitespace, Unicode, and NUL weighted heavily.
const HOSTILE_ALPHABET: &str = "'\"\\$`!*?[]{}();&|<>~#%=/.-_:, \t\n\raZuto09\u{e9}\u{1F600}\0";

/// Adds letters that exercise Unicode lowercasing (`İ`, Kelvin sign).
const NAME_ALPHABET: &str =
    "'\"\\$`!*?[]{}();&|<>~#%=/.-_:, \t\n\raZutoik09\u{130}\u{212A}\u{e9}\u{1F600}\0";

/// Digits and unit letters so valid and malformed size strings both occur.
const SIZE_ALPHABET: &str = "0123456789. \t\n\rBKMTibkgtm-+ex,'\"$\\\u{e9}\u{1F600}\0";

/// Relative-path characters only: no `/`, NUL, or line breaks.
const PATH_ALPHABET: &str = "aZ09 .-_~$'\"\\`!*?[]{}();&|<>#%=,:\u{e9}\u{1F600}";

/// Path separators, quotes, control characters, and NUL all appear in JSON.
const MANIFEST_ALPHABET: &str = "aZ09 /._-\"'\\\t\n\r\u{e9}\u{1F600}\0";

fn alphabet(source: &str) -> Vec<char> {
    source.chars().collect()
}

/// Seeded xorshift so a failing case can be replayed from the printed seed.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        assert_ne!(seed, 0, "xorshift state must be non-zero");
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, upper: usize) -> usize {
        assert!(upper > 0, "upper bound must be positive");
        (self.next_u64() % upper as u64) as usize
    }

    fn char_from(&mut self, alphabet: &[char]) -> char {
        alphabet[self.below(alphabet.len())]
    }

    fn string(&mut self, alphabet: &[char], max_len: usize) -> String {
        let len = self.below(max_len + 1);
        (0..len).map(|_| self.char_from(alphabet)).collect()
    }
}

#[test]
fn sanitize_name_is_idempotent_and_restricted() {
    let seed = SEED_NAMES;
    let name_chars = alphabet(NAME_ALPHABET);
    let mut rng = Rng::new(seed);

    for case in 0..CASES {
        let input = rng.string(&name_chars, 24);
        let output = sanitize_name(&input);
        let context = format!("seed={seed:#x} case={case} input={input:?} output={output:?}");

        assert!(
            output
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
            "{context}: output contains a character outside [a-z0-9-]"
        );
        assert!(
            !output.starts_with('-') && !output.ends_with('-'),
            "{context}: output has a leading or trailing dash"
        );
        assert!(
            !output.contains("--"),
            "{context}: non-matching runs must collapse to a single dash"
        );

        let second = sanitize_name(&output);
        assert_eq!(second, output, "{context}: sanitize_name is not idempotent");

        if output.is_empty() {
            assert!(
                !input.chars().any(|c| c.is_ascii_alphanumeric()),
                "{context}: empty output but the input contains an ASCII alphanumeric"
            );
        }
    }
}

#[test]
fn parse_size_bytes_never_panics_and_respects_units() {
    let seed = SEED_SIZE;
    let size_chars = alphabet(SIZE_ALPHABET);
    let mut rng = Rng::new(seed);

    for case in 0..CASES {
        let input = rng.string(&size_chars, 32);
        let value = parse_size_bytes(&input);
        assert!(
            value >= 0,
            "seed={seed:#x} case={case} input={input:?}: negative size {value}"
        );
    }

    for whole in 1..=1000u64 {
        let expected = (whole as i64) * 1024 * 1024 * 1024;
        let input = format!("{whole}GiB");
        assert_eq!(
            parse_size_bytes(&input),
            expected,
            "input={input:?}: GiB must use 1024^3"
        );
        let padded = format!("  {whole} gib  ");
        assert_eq!(
            parse_size_bytes(&padded),
            expected,
            "input={padded:?}: case-insensitive units and padding must parse"
        );
    }

    // Extremely long digit strings must not panic even when they overflow f64.
    let long_digits = "9".repeat(4096);
    for input in [
        long_digits.clone(),
        format!("{long_digits}GiB"),
        format!("0.{long_digits}GiB"),
    ] {
        let value = parse_size_bytes(&input);
        assert!(value >= 0, "long input produced {value}");
    }

    for unit in ["XB", "ZiB", "PiB", "EiB", "bogus", "GBB", "gibx"] {
        let input = format!("7{unit}");
        assert_eq!(
            parse_size_bytes(&input),
            0,
            "input={input:?}: unknown units must yield 0, not panic"
        );
    }
}

/// Serializes the two timestamp tests, which are the only code reading `Local`.
static TZ_LOCK: Mutex<()> = Mutex::new(());

struct UtcTimezoneGuard {
    _lock: MutexGuard<'static, ()>,
    previous: Option<OsString>,
}

impl UtcTimezoneGuard {
    fn acquire() -> Self {
        let lock = TZ_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let previous = env::var_os("TZ");
        // libc reads `TZ` when it converts local time, so no explicit `tzset`
        // is needed as long as this runs before the first `Local` call.
        env::set_var("TZ", "UTC");
        Self {
            _lock: lock,
            previous,
        }
    }
}

impl Drop for UtcTimezoneGuard {
    fn drop(&mut self) {
        match &self.previous {
            Some(value) => env::set_var("TZ", value),
            None => env::remove_var("TZ"),
        }
    }
}

#[test]
fn auto_snapshot_timestamp_round_trips_and_rejects_manual_names() {
    let _tz = UtcTimezoneGuard::acquire();
    let seed = SEED_TIMESTAMP;
    let name_chars = alphabet(NAME_ALPHABET);
    let mut rng = Rng::new(seed);

    // Fail loudly if the guard failed to switch libc to UTC, rather than
    // silently exercising a host-dependent timezone.
    let utc_probe = Local
        .timestamp_opt(0, 0)
        .single()
        .expect("epoch zero maps to exactly one local time");
    assert_eq!(
        utc_probe.format("%H:%M").to_string(),
        "00:00",
        "TZ=UTC guard did not take effect"
    );

    // Canonical names built from a random epoch must parse back to that epoch.
    for case in 0..CASES {
        let epoch = (rng.next_u64() % 2_000_000_001) as i64;
        let generated = Local
            .timestamp_opt(epoch, 0)
            .single()
            .expect("epoch maps to exactly one UTC time");
        let name = format!("auto-{}", generated.format("%Y%m%d-%H%M%S"));

        let parsed = parse_auto_snapshot_timestamp(&name);
        assert_eq!(
            parsed.map(|value| value.timestamp()),
            Some(epoch),
            "seed={seed:#x} case={case} name={name:?}: epoch did not round-trip"
        );
        assert!(
            is_auto_snapshot_name(&name),
            "seed={seed:#x} case={case} name={name:?}: generated name lost its prefix"
        );
    }

    // Arbitrary and manual names must never panic and must stay consistent
    // with `is_auto_snapshot_name`.
    for case in 0..CASES {
        let name = rng.string(&name_chars, 20);
        let parsed = parse_auto_snapshot_timestamp(&name);
        let context = format!("seed={seed:#x} case={case} name={name:?}");
        if !is_auto_snapshot_name(&name) {
            assert!(
                parsed.is_none(),
                "{context}: manual name parsed as an auto snapshot"
            );
        }
        if let Some(value) = parsed {
            assert!(
                is_auto_snapshot_name(&name),
                "{context}: parsed a name without the auto- prefix"
            );
            let _ = value.timestamp();
        }
    }
}

const RSYNC_PREFIXES: &[&str] = &[
    ">f+++++++++",
    ">f.s.......",
    "cd+++++++++",
    "cLc........",
    "*deleting  ",
];

fn build_rsync_line(rng: &mut Rng, path: &str) -> String {
    let prefix = RSYNC_PREFIXES[rng.below(RSYNC_PREFIXES.len())];
    let size = rng.below(100_000);
    format!("{prefix} {size} {path}")
}

fn random_relative_path(rng: &mut Rng, path_chars: &[char]) -> String {
    let components = rng.below(4);
    if components == 0 {
        return ".".to_string();
    }
    let mut path = String::new();
    for index in 0..components {
        if index > 0 {
            path.push('/');
        }
        let len = 1 + rng.below(6);
        for _ in 0..len {
            path.push(rng.char_from(path_chars));
        }
    }
    path
}

fn is_safe_diff_path(path: &str) -> bool {
    !path.starts_with('/') && !path.split('/').any(|segment| segment == "..")
}

#[test]
fn parse_rsync_itemize_is_capped_and_path_safe() {
    let seed = SEED_RSYNC;
    let hostile = alphabet(HOSTILE_ALPHABET);
    let path_chars = alphabet(PATH_ALPHABET);
    let mut rng = Rng::new(seed);

    for case in 0..CASES {
        let max_entries = 1 + rng.below(20) as i32;
        let mut lines = Vec::new();
        for _ in 0..rng.below(30) {
            let path = random_relative_path(&mut rng, &path_chars);
            lines.push(build_rsync_line(&mut rng, &path));
        }
        // Out-of-domain names must never reach the UI or a restore request.
        for path in ["/etc/passwd", "../escape", "a/../../b", "..", "a/../b", "/"] {
            lines.push(build_rsync_line(&mut rng, path));
        }
        // `noise` cannot match the itemize grammar and must be ignored.
        lines.push(format!("noise {}", rng.string(&path_chars, 20)));

        let output = lines.join("\n");
        let parsed = parse_rsync_itemize(&output, max_entries);
        let context = format!("seed={seed:#x} case={case} max_entries={max_entries}");
        assert!(
            parsed.entries.len() <= max_entries as usize,
            "{context}: {} entries exceed the cap",
            parsed.entries.len()
        );
        assert_eq!(
            parsed.total_count as usize,
            parsed.entries.len(),
            "{context}: total_count disagrees with entries"
        );
        assert_eq!(
            (parsed.added_count + parsed.modified_count + parsed.deleted_count) as usize,
            parsed.entries.len(),
            "{context}: status counters disagree with entries"
        );
        if parsed.truncated {
            assert_eq!(
                parsed.entries.len(),
                max_entries as usize,
                "{context}: truncation must happen exactly at the cap"
            );
        }
        for entry in &parsed.entries {
            assert!(
                is_safe_diff_path(&entry.path),
                "{context}: unsafe path {:?}",
                entry.path
            );
        }
    }

    // Arbitrary text must never panic and may only yield safe paths.
    for case in 0..CASES {
        let text = rng.string(&hostile, 200);
        let max_entries = 1 + rng.below(10) as i32;
        let parsed = parse_rsync_itemize(&text, max_entries);
        let context = format!("seed={seed:#x} case={case} text={text:?}");
        assert!(
            parsed.entries.len() <= max_entries as usize,
            "{context}: {} entries exceed the cap",
            parsed.entries.len()
        );
        for entry in &parsed.entries {
            assert!(
                is_safe_diff_path(&entry.path),
                "{context}: unsafe path {:?}",
                entry.path
            );
        }
    }

    // Non-vacuity check: unsafe rows are dropped while safe rows still parse.
    let mixed = "*deleting   0 /etc/passwd\n\
                 >f.s....... 1 ../escape\n\
                 >f.s....... 2 safe/file.txt\n";
    let parsed = parse_rsync_itemize(mixed, 10);
    assert_eq!(parsed.entries.len(), 1, "expected only the safe row");
    assert_eq!(parsed.entries[0].path, "safe/file.txt");
}

#[test]
fn parse_diff_excludes_is_idempotent_and_newline_free() {
    let seed = SEED_EXCLUDES;
    let hostile = alphabet(HOSTILE_ALPHABET);
    let mut rng = Rng::new(seed);

    for case in 0..CASES {
        let input = rng.string(&hostile, 60);
        let output = parse_diff_excludes(&input);
        let context = format!("seed={seed:#x} case={case} input={input:?} output={output:?}");

        let mut seen = HashSet::new();
        for entry in &output {
            assert!(!entry.is_empty(), "{context}: empty exclude entry");
            assert!(
                !entry.contains('\n') && !entry.contains('\r'),
                "{context}: exclude entry contains a line break"
            );
            assert_eq!(
                entry,
                entry.trim(),
                "{context}: exclude entry is not trimmed"
            );
            assert!(
                seen.insert(entry.clone()),
                "{context}: duplicate exclude entry"
            );
        }

        // Current contract: split on `, ; CR LF`, trim, keep first occurrence.
        let mut expected: Vec<String> = Vec::new();
        for part in input.split([',', ';', '\r', '\n']) {
            let clean = part.trim();
            if !clean.is_empty() && !expected.iter().any(|existing| existing == clean) {
                expected.push(clean.to_string());
            }
        }
        assert_eq!(
            output, expected,
            "{context}: order or dedupe contract changed"
        );

        let second = parse_diff_excludes(&output.join(","));
        assert_eq!(
            second, output,
            "{context}: parse_diff_excludes is not idempotent"
        );
    }
}

fn is_safe_allowlist_token(token: &str) -> bool {
    !token.is_empty()
        && token.chars().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | ':' | '/' | '-')
        })
}

#[test]
fn parse_allowlist_entries_is_idempotent_and_normalized() {
    let seed = SEED_ALLOWLIST;
    let hostile = alphabet(HOSTILE_ALPHABET);
    let mut rng = Rng::new(seed);

    for case in 0..CASES {
        let input = rng.string(&hostile, 60);
        let output = parse_allowlist_entries(&input);
        let context = format!("seed={seed:#x} case={case} input={input:?} output={output:?}");

        let mut seen = HashSet::new();
        for entry in &output {
            assert!(
                is_safe_allowlist_token(entry),
                "{context}: allowlist token {entry:?} is not lowercase/safe"
            );
            assert!(
                seen.insert(entry.clone()),
                "{context}: duplicate allowlist entry"
            );
        }

        let second = parse_allowlist_entries(&output.join(","));
        assert_eq!(
            second, output,
            "{context}: parse_allowlist_entries is not idempotent"
        );
    }
}

#[test]
fn redact_secrets_removes_every_value_and_overlaps() {
    let seed = SEED_REDACT;
    let hostile = alphabet(HOSTILE_ALPHABET);
    let mut rng = Rng::new(seed);

    for case in 0..CASES {
        let base = format!("AIBOX_CANARY_{:016x}", rng.next_u64());
        let shared_prefix: String = base.chars().take(12).collect();
        let mut values = vec![base, shared_prefix];
        if case % 3 == 0 {
            values.push(format!("AIBOX_CANARY_{:016x}", rng.next_u64()));
        }

        let mut text = String::new();
        for _ in 0..rng.below(8) {
            match rng.below(3) {
                0 => text.push_str(values[rng.below(values.len())].as_str()),
                1 => text.push_str(&rng.string(&hostile, 8)),
                _ => text.push(' '),
            }
        }

        let output = redact_secrets(&text, &values);
        for secret in &values {
            assert!(
                !output.contains(secret.as_str()),
                "seed={seed:#x} case={case} secret={secret:?} text={text:?} output={output:?}: secret leaked"
            );
        }

        let output_bytes = redact_secrets_bytes(text.as_bytes(), &values);
        assert_eq!(
            output_bytes,
            output.as_bytes(),
            "seed={seed:#x} case={case}: str and byte redaction disagree"
        );
        let output_bytes_text = String::from_utf8_lossy(&output_bytes);
        for secret in &values {
            assert!(
                !output_bytes_text.contains(secret.as_str()),
                "seed={seed:#x} case={case} secret={secret:?}: secret leaked in byte output"
            );
        }
    }

    // Empty input or an empty/all-empty value list is returned untouched.
    let canary = "AIBOX_CANARY_EMPTY".to_string();
    assert_eq!(redact_secrets("", std::slice::from_ref(&canary)), "");
    let sample = "plain text";
    assert_eq!(redact_secrets(sample, &[]), sample);
    assert_eq!(redact_secrets(sample, &[String::new()]), sample);
    assert_eq!(
        redact_secrets_bytes(b"", std::slice::from_ref(&canary)),
        b""
    );
    assert_eq!(
        redact_secrets_bytes(sample.as_bytes(), &[]),
        sample.as_bytes()
    );
}

fn random_sha256(rng: &mut Rng) -> String {
    let mut digest = String::with_capacity(64);
    for _ in 0..4 {
        digest.push_str(&format!("{:016x}", rng.next_u64()));
    }
    digest
}

fn random_manifest(rng: &mut Rng, chars: &[char]) -> BackupManifest {
    let has_workspace = rng.below(2) == 0;
    BackupManifest {
        version: 1,
        env_name: rng.string(chars, 16),
        created_at: rng.string(chars, 24),
        compression: if rng.below(2) == 0 {
            "gzip".to_string()
        } else {
            "zstd".to_string()
        },
        archive_file: rng.string(chars, 24),
        archive_sha256: random_sha256(rng),
        archive_size_bytes: rng.next_u64(),
        workspace_archive_file: has_workspace.then(|| rng.string(chars, 16)),
        workspace_archive_sha256: has_workspace.then(|| random_sha256(rng)),
        workspace_archive_size_bytes: has_workspace.then(|| rng.next_u64()),
    }
}

#[test]
fn backup_manifest_json_round_trips_stably() {
    let seed = SEED_MANIFEST;
    let manifest_chars = alphabet(MANIFEST_ALPHABET);
    let mut rng = Rng::new(seed);

    for case in 0..CASES {
        let manifest = random_manifest(&mut rng, &manifest_chars);
        let first = serde_json::to_string(&manifest).expect("serialize manifest");
        let parsed: BackupManifest = serde_json::from_str(&first).expect("parse manifest");
        assert_eq!(
            parsed, manifest,
            "seed={seed:#x} case={case}: manifest did not round-trip"
        );

        let second = serde_json::to_string(&parsed).expect("reserialize manifest");
        assert_eq!(
            second, first,
            "seed={seed:#x} case={case}: manifest serialization is not stable"
        );

        let value: Value = serde_json::from_str(&first).expect("manifest JSON value");
        assert!(
            value.get("archiveSha256").is_some(),
            "seed={seed:#x} case={case}: missing camelCase archiveSha256"
        );
        assert!(
            value.get("archive_sha256").is_none(),
            "seed={seed:#x} case={case}: snake_case key leaked"
        );
        assert_eq!(
            manifest_path_for(&manifest.archive_file),
            PathBuf::from(format!("{}.manifest.json", manifest.archive_file)),
            "seed={seed:#x} case={case}: sidecar path changed"
        );
    }

    // Optional workspace fields stay absent from the wire when unset.
    let manifest = BackupManifest {
        version: 1,
        env_name: "dev".to_string(),
        created_at: "2026-11-29T00:00:00Z".to_string(),
        compression: "gzip".to_string(),
        archive_file: "dev.tar.gz".to_string(),
        archive_sha256: "a".repeat(64),
        archive_size_bytes: 12,
        workspace_archive_file: None,
        workspace_archive_sha256: None,
        workspace_archive_size_bytes: None,
    };
    let value: Value =
        serde_json::from_str(&serde_json::to_string(&manifest).expect("serialize")).expect("parse");
    for key in [
        "workspaceArchiveFile",
        "workspaceArchiveSha256",
        "workspaceArchiveSizeBytes",
    ] {
        assert!(value.get(key).is_none(), "{key} must be omitted when unset");
    }
}

fn random_scan_value(rng: &mut Rng, chars: &[char]) -> Value {
    match rng.below(8) {
        0 => Value::Null,
        1 => json!(rng.next_u64() as i64),
        2 => json!(rng.below(2) == 0),
        3 => json!(rng.string(chars, 20)),
        4 => json!([rng.string(chars, 8), rng.next_u64() as i64]),
        5 => json!({ "fileName": rng.string(chars, 8) }),
        6 => json!({
            "filePath": rng.string(chars, 8),
            "envName": rng.string(chars, 8),
        }),
        _ => json!({
            "fileName": rng.string(chars, 8),
            "filePath": rng.string(chars, 8),
            "envName": rng.string(chars, 8),
            "sizeBytes": rng.next_u64() as i64,
            "sizeDisplay": rng.string(chars, 8),
            "createdAt": rng.string(chars, 8),
            "mtimeSecs": rng.next_u64() as i64,
            "hasWorkspaceArchive": rng.below(2) == 0,
            "workspaceArchivePath": rng.string(chars, 8),
            "workspaceArchiveSizeDisplay": rng.string(chars, 8),
        }),
    }
}

#[test]
fn entries_from_values_ignores_malformed_rows_without_panicking() {
    let seed = SEED_MANIFEST ^ 0x5DEE_CE66_D1B5_4A32;
    let manifest_chars = alphabet(MANIFEST_ALPHABET);
    let mut rng = Rng::new(seed);

    for case in 0..CASES {
        let values: Vec<Value> = (0..rng.below(12))
            .map(|_| random_scan_value(&mut rng, &manifest_chars))
            .collect();
        let first = entries_from_values(&values);
        let second = entries_from_values(&values);
        assert_eq!(
            first, second,
            "seed={seed:#x} case={case}: conversion is not deterministic"
        );
        assert!(
            first.len() <= values.len(),
            "seed={seed:#x} case={case}: more entries than inputs"
        );
    }

    // Non-vacuity: a complete camelCase row converts and keeps its payload.
    let valid = json!({
        "fileName": "env-20261129-120000.tar.gz",
        "filePath": "/backups/env-20261129-120000.tar.gz",
        "envName": "env",
        "sizeBytes": 4096,
        "sizeDisplay": "4 KiB",
        "createdAt": "2026-11-29 12:00",
        "mtimeSecs": 42,
        "hasWorkspaceArchive": true,
        "workspaceArchivePath": "/backups/env-20261129-120000-workspace.tar.gz",
        "workspaceArchiveSizeDisplay": "1 KiB",
    });
    let entries = entries_from_values(&[valid]);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].file_name, "env-20261129-120000.tar.gz");
    assert_eq!(entries[0].env_name, "env");
    assert_eq!(entries[0].size_bytes, 4096);
    assert_eq!(entries[0].mtime_secs, 42);
    assert!(entries[0].has_workspace_archive);
}
