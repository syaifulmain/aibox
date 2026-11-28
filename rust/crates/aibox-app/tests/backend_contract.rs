//! Contract test for the `Backend` QObject surface and the golden dispatchers.
//!
//! Every `#[qinvokable]` must have a trace: a golden dispatcher that replays its
//! pure logic, a reference from an integration test (Rust test or C++ shim), or
//! an explicit allowlist entry with a reason. Every golden dispatcher must have
//! at least one `.jsonl` row, and every row must resolve to a dispatcher, so a
//! fixture that no test can run is caught here instead of at runtime.
//!
//! Everything is plain text parsing, so the test needs no Qt, display, or Incus
//! daemon.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Invokables with no direct test trace, as `(public name, reason, dispatcher)`.
///
/// The optional dispatcher names the golden function that covers the pure logic
/// the invokable delegates to; the test verifies that the dispatcher exists and
/// has rows. `None` means the body only mutates QML state or orchestrates Qt, so
/// there is no pure function to replay. Keep this list honest: an entry is
/// rejected when the invokable already has another trace.
const ALLOWLIST: &[(&str, &str, Option<&str>)] = &[
    (
        "environmentSecretsStorePath",
        "Builds the per-environment secret store path from the replayed default path.",
        Some("Backend::defaultSecretsStorePath"),
    ),
    (
        "restoreSingleFile",
        "Restores one file inside the workspace; the path guard is replayed by golden.",
        Some("Backend::isSafeRelativePath"),
    ),
    (
        "checkExportSpace",
        "Measures free space before an export; the check is replayed by golden.",
        Some("Backend::hasSufficientDiskSpace"),
    ),
    (
        "readOperationLog",
        "Reads and redacts an operation log file.",
        Some("Backend::redactSessionLogFile"),
    ),
    (
        "clearOperationHistory",
        "Deletes the operation history file; no pure function to replay.",
        None,
    ),
    (
        "acknowledgeOperationHistory",
        "Persists the history seen marker; no pure function to replay.",
        None,
    ),
    (
        "deleteSecret",
        "Deletes a secret and rewrites the host store replayed by golden.",
        Some("Backend::saveSecretsStore"),
    ),
    (
        "poolWarningForCreate",
        "Overcommit warning for the create form; the evaluator is replayed by golden.",
        Some("Backend::evaluatePoolOvercommitWarning"),
    ),
    (
        "poolWarningForQuotaEdit",
        "Overcommit warning for the quota editor; the evaluator is replayed by golden.",
        Some("Backend::evaluatePoolOvercommitWarning"),
    ),
    (
        "validateStoragePoolResize",
        "Validates a pool size spec; the parser is replayed by golden.",
        Some("Backend::parsePoolSizeSpec"),
    ),
    (
        "saveAppearanceSettings",
        "Persists appearance overrides through the config writer replayed by golden.",
        Some("Backend::saveConfig"),
    ),
    (
        "readRecordedSessionLog",
        "Reads and redacts a recorded session log.",
        Some("Backend::redactSessionLogFile"),
    ),
    (
        "deleteRecordedSession",
        "Deletes recording files from disk; no pure function to replay.",
        None,
    ),
    (
        "setSelectedIndex",
        "QML list selection setter: writes selected_index and derived properties only.",
        None,
    ),
    (
        "setWindowActive",
        "QML window-focus flag used to throttle background refresh.",
        None,
    ),
    (
        "cancelTask",
        "Signals the detached task process group; cancellation itself is covered by the task-lock tests.",
        None,
    ),
    (
        "createEnvironment",
        "Spawns a detached task; the generated script is replayed by the golden dispatcher.",
        Some("Backend::createEnvironmentScript"),
    ),
    (
        "cloneEnvironment",
        "Spawns a detached task; the generated script is replayed by the golden dispatcher.",
        Some("Backend::cloneEnvironmentScript"),
    ),
    (
        "pathToUrl",
        "Qt URL conversion with no domain logic.",
        None,
    ),
    (
        "localPath",
        "Qt URL conversion with no domain logic.",
        None,
    ),
    (
        "openWorkspaceFolder",
        "Launches the host file manager through Qt.",
        None,
    ),
    (
        "toggleStartStop",
        "Chooses start or stop from the current state; both scripts are replayed by golden.",
        Some("Backend::startEnvironmentScript"),
    ),
    (
        "createSnapshot",
        "Spawns a detached task; the generated script is replayed by golden.",
        Some("Backend::createSnapshotScript"),
    ),
    (
        "restoreSnapshot",
        "Spawns a detached task; the generated script is replayed by golden.",
        Some("Backend::restoreSnapshotScript"),
    ),
    (
        "deleteSnapshot",
        "Spawns a detached task; the generated script is replayed by golden.",
        Some("Backend::deleteSnapshotScript"),
    ),
    (
        "setEnvironmentWorkspaceSnapshot",
        "Persists a per-environment flag; the snapshot snippet is replayed by golden.",
        Some("Backend::workspaceSnapshotSnippet"),
    ),
    (
        "convertWorkspaceToSubvolume",
        "Spawns a detached task; the generated script is replayed by golden.",
        Some("Backend::convertWorkspaceToSubvolumeScript"),
    ),
    (
        "deletePreSubvolBackup",
        "Deletes a host directory tree; no pure function to replay.",
        None,
    ),
    (
        "loadWorkspaceDiff",
        "Runs rsync in a background task; the argument builder is replayed by golden.",
        Some("Backend::buildWorkspaceDiffArgs"),
    ),
    (
        "loadFileDiff",
        "Reads file bytes into the diff pane; the line cap is replayed by golden.",
        Some("Backend::capDiffLines"),
    ),
    (
        "wipeEnvironment",
        "Spawns a detached task; the generated script is replayed by golden.",
        Some("Backend::wipeEnvironmentScript"),
    ),
    (
        "setEnvironmentTemplate",
        "Persists a per-environment flag; no pure function to replay.",
        None,
    ),
    (
        "setEnvironmentAutoSnapshot",
        "Persists a flag and rewrites the scheduler hook replayed by golden.",
        Some("Backend::autoSnapshotShellSnippet"),
    ),
    (
        "setEnvironmentAutoStop",
        "Persists a flag; the idle decision it feeds is replayed by golden.",
        Some("Backend::evaluateIdleDecision"),
    ),
    (
        "setEnvironmentAutostart",
        "Persists autostart metadata; no pure function to replay.",
        None,
    ),
    (
        "setEnvironmentDesktop",
        "Persists an integration flag; the session wrapper it feeds is replayed by golden.",
        Some("Backend::buildSessionWrapCommand"),
    ),
    (
        "setEnvironmentAudio",
        "Persists an integration flag; the session wrapper it feeds is replayed by golden.",
        Some("Backend::buildSessionWrapCommand"),
    ),
    (
        "testEnvironmentAudio",
        "Runs a device probe inside the environment; no pure function to replay.",
        None,
    ),
    (
        "testEnvironmentGpu",
        "Runs a device probe inside the environment; no pure function to replay.",
        None,
    ),
    (
        "setEnvironmentDbus",
        "Persists an integration flag; the session wrapper it feeds is replayed by golden.",
        Some("Backend::buildSessionWrapCommand"),
    ),
    (
        "testEnvironmentDbus",
        "Runs a bus probe inside the environment; no pure function to replay.",
        None,
    ),
    (
        "setEnvironmentExtraDevice",
        "Persists a device flag; no pure function to replay.",
        None,
    ),
    (
        "setEnvironmentIdleStop",
        "Persists an idle threshold; the effective value is replayed by golden.",
        Some("Backend::effectiveIdleStopMinutes"),
    ),
    (
        "setNetworkMode",
        "Spawns a detached task; the generated script is replayed by golden.",
        Some("Backend::networkControlScript"),
    ),
    (
        "refreshNetworkAllowlist",
        "Resolves and renders an allowlist; CIDR resolution is replayed by golden.",
        Some("Backend::resolveAllowlistCidrs"),
    ),
    (
        "setEgressRecording",
        "Toggles the egress ACL snippet replayed by golden.",
        Some("aclApplyShellSnippet"),
    ),
    (
        "refreshEgressLog",
        "Parses the kernel egress log replayed by golden.",
        Some("Backend::parseKernelEgressLogs"),
    ),
    (
        "addEgressDestinationToAllowlist",
        "Parses the destination into an allowlist entry replayed by golden.",
        Some("Backend::parseAllowlistEntries"),
    ),
    (
        "addPortForwardWithBind",
        "Spawns a detached task; the generated script is replayed by golden.",
        Some("Backend::addPortForwardScript"),
    ),
    (
        "localDomainSetupCommand",
        "Renders host DNS instructions for the clipboard; no pure function to replay.",
        None,
    ),
    (
        "removePortForward",
        "Removes an Incus proxy device; device naming is replayed by golden.",
        Some("Backend::proxyDeviceName"),
    ),
    (
        "openForwardedPort",
        "Opens a URL through Qt.",
        None,
    ),
    (
        "removeExtraMount",
        "Removes an Incus disk device; device naming is replayed by golden.",
        Some("Backend::extraMountDeviceName"),
    ),
    (
        "validateExtraMountCandidate",
        "Validates a host path; the path check is replayed by golden.",
        Some("Backend::validateExtraMountPath"),
    ),
    (
        "updateEnvironmentResources",
        "Spawns a detached task; the generated script is replayed by golden.",
        Some("Backend::updateResourcesScript"),
    ),
    (
        "refreshBackups",
        "Scans archive metadata; the scanner is replayed by golden.",
        Some("Backend::scanBackupArchives"),
    ),
    (
        "refreshExportSpace",
        "Measures free space; the disk-space check is replayed by golden.",
        Some("Backend::hasSufficientDiskSpace"),
    ),
    (
        "deleteBackup",
        "Deletes archive files from disk; no pure function to replay.",
        None,
    ),
    (
        "copyAiCommand",
        "Renders the enter command for the clipboard; the command is replayed by golden.",
        Some("Backend::buildEnterCommand"),
    ),
    (
        "copyText",
        "Writes text to the Qt clipboard.",
        None,
    ),
    (
        "pasteImageToWorkspace",
        "Decodes clipboard image data and writes it into the workspace.",
        None,
    ),
    (
        "copySecret",
        "Writes a secret value to the Qt clipboard without logging it.",
        None,
    ),
    (
        "setEnvironmentSecrets",
        "Persists the selected secret names; parsing is replayed by golden.",
        Some("Backend::parseEnvSecretNames"),
    ),
    (
        "copyEnvironmentSecret",
        "Writes an environment secret to the Qt clipboard without logging it.",
        None,
    ),
    (
        "setGlobalSecretInstanceVisible",
        "Persists a per-instance visibility flag.",
        None,
    ),
    (
        "resizeStoragePool",
        "Spawns a detached task; the generated script is replayed by golden.",
        Some("Backend::resizeStoragePoolScript"),
    ),
    (
        "refreshStaleReport",
        "Builds the stale report replayed by golden.",
        Some("Backend::buildStaleReport"),
    ),
    (
        "exportAndWipeEnvironment",
        "Spawns a detached task; the generated script is replayed by golden.",
        Some("Backend::exportAndWipeEnvironmentScript"),
    ),
    (
        "openOrphanFolder",
        "Launches the host file manager through Qt.",
        None,
    ),
    (
        "deleteOrphanAsAdmin",
        "Renders an admin delete command replayed by golden.",
        Some("Backend::adminDeleteScriptText"),
    ),
    (
        "setEnvironmentRecordSessions",
        "Persists a recording mode; the effective mode is replayed by golden.",
        Some("Backend::effectiveRecordSessions"),
    ),
    (
        "refreshRecordedSessions",
        "Scans and prunes recordings; the scan is replayed by golden.",
        Some("Backend::pruneAndScanRecordedSessions"),
    ),
    (
        "replayRecordedSession",
        "Feeds a recording to the terminal; its formatter is replayed by golden.",
        Some("Backend::formatRecordedSessionText"),
    ),
    (
        "downloadOsImage",
        "Spawns a detached image download; the image script has no pure dispatcher.",
        None,
    ),
    (
        "removeOsImage",
        "Deletes cached image files; no pure function to replay.",
        None,
    ),
    (
        "prefetchOsImage",
        "Starts a background prefetch; no pure function to replay.",
        None,
    ),
];

struct Invokable {
    rust_name: String,
    public_name: String,
    file: String,
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn read_file(path: &Path) -> String {
    fs::read_to_string(path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()))
}

fn snake_to_camel(name: &str) -> String {
    let mut parts = name.split('_');
    let mut out = parts.next().unwrap_or_default().to_string();
    for part in parts {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.extend(chars);
        }
    }
    out
}

/// Extracts `#[qinvokable]` declarations from one `qt_backend*.rs` file.
fn parse_invokables(source: &str, file: &str) -> Vec<Invokable> {
    let lines: Vec<&str> = source.lines().collect();
    let mut out = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        if lines[index].trim() != "#[qinvokable]" {
            index += 1;
            continue;
        }
        let mut cursor = index + 1;
        let mut cxx_name: Option<String> = None;
        while cursor < lines.len() {
            let trimmed = lines[cursor].trim();
            if trimmed.is_empty() || trimmed.starts_with("//") {
                cursor += 1;
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("#[cxx_name") {
                if let Some(open) = rest.find('"') {
                    if let Some(close) = rest[open + 1..].find('"') {
                        cxx_name = Some(rest[open + 1..open + 1 + close].to_string());
                    }
                }
                cursor += 1;
                continue;
            }
            break;
        }
        let declaration = lines
            .get(cursor)
            .map(|line| line.trim())
            .unwrap_or_default();
        let rust_name = declaration.strip_prefix("fn ").and_then(|rest| {
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(rest.len());
            (end > 0).then(|| rest[..end].to_string())
        });
        match rust_name {
            Some(rust_name) => out.push(Invokable {
                public_name: cxx_name.unwrap_or_else(|| snake_to_camel(&rust_name)),
                rust_name,
                file: file.to_string(),
            }),
            None => panic!(
                "{file}:{}: `#[qinvokable]` is not followed by a `fn` declaration",
                cursor + 1
            ),
        }
        index = cursor + 1;
    }
    out
}

fn invokables() -> Vec<Invokable> {
    let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files: Vec<PathBuf> = fs::read_dir(&src_dir)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", src_dir.display()))
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("qt_backend") && name.ends_with(".rs"))
        })
        .collect();
    files.sort();

    let mut found = Vec::new();
    for path in files {
        let source = read_file(&path);
        let file = path
            .strip_prefix(repo_root())
            .unwrap_or(&path)
            .display()
            .to_string();
        found.extend(parse_invokables(&source, &file));
    }
    assert!(
        found.len() >= 100,
        "only {} `#[qinvokable]` declarations found in rust/crates/aibox-app/src/qt_backend*.rs",
        found.len()
    );
    found
}

/// Returns the string literal starting at `chars[start] == '"'`, plus the index
/// just past the closing quote. Returns `None` when the literal is unterminated.
fn read_literal(chars: &[char], start: usize) -> Option<(String, usize)> {
    let mut lit = String::new();
    let mut index = start + 1;
    while index < chars.len() {
        match chars[index] {
            '\\' => {
                index += 1;
                lit.push(*chars.get(index)?);
            }
            '"' => return Some((lit, index + 1)),
            other => lit.push(other),
        }
        index += 1;
    }
    None
}

/// Collects the arm names of the top-level `match fn_name {` in a golden
/// dispatcher. Nested matches dispatch on case names, not on `fn`, so only
/// depth-one arms count.
fn match_arms(source: &str) -> BTreeSet<String> {
    let chars: Vec<char> = source.chars().collect();
    let needle: Vec<char> = "match fn_name {".chars().collect();
    let mut names = BTreeSet::new();
    let mut start = 0;
    while start + needle.len() <= chars.len() {
        let matches = chars[start..start + needle.len()] == needle[..];
        if !matches {
            start += 1;
            continue;
        }
        let mut index = start + needle.len();
        let mut depth = 1usize;
        while index < chars.len() {
            match chars[index] {
                '"' => {
                    let Some((literal, next)) = read_literal(&chars, index) else {
                        break;
                    };
                    let mut probe = next;
                    while probe < chars.len() && chars[probe].is_whitespace() {
                        probe += 1;
                    }
                    if depth == 1
                        && probe + 1 < chars.len()
                        && chars[probe] == '='
                        && chars[probe + 1] == '>'
                    {
                        names.insert(literal);
                    }
                    index = next;
                }
                '{' => {
                    depth += 1;
                    index += 1;
                }
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                    index += 1;
                }
                _ => index += 1,
            }
        }
        start = index + 1;
    }
    names
}

/// Dispatchers can also branch with `if fn_name == "..."`, as the health
/// dispatcher does before its match.
fn comparison_dispatchers(source: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for line in source.lines() {
        if !(line.contains("fn_name ==") || line.contains("== fn_name")) {
            continue;
        }
        if let Some(open) = line.find('"') {
            if let Some(close) = line[open + 1..].find('"') {
                names.insert(line[open + 1..open + 1 + close].to_string());
            }
        }
    }
    names
}

fn golden_docs() -> (BTreeMap<String, String>, BTreeSet<String>) {
    let dir = repo_root().join("rust/crates/aibox-core/tests/golden");
    let mut dispatchers = BTreeMap::new();
    let mut rows = BTreeSet::new();
    let mut entries: Vec<PathBuf> = fs::read_dir(&dir)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", dir.display()))
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    entries.sort();

    for path in entries {
        let Some(extension) = path.extension().and_then(|ext| ext.to_str()) else {
            continue;
        };
        let file = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_string();
        match extension {
            "rs" => {
                let source = read_file(&path);
                let names = match_arms(&source);
                assert!(
                    !names.is_empty(),
                    "no `match fn_name` arms found in {}",
                    path.display()
                );
                for name in names.into_iter().chain(comparison_dispatchers(&source)) {
                    if let Some(previous) = dispatchers.insert(name.clone(), file.clone()) {
                        assert_eq!(
                            previous, file,
                            "golden dispatcher `{name}` is declared in both {previous} and {file}"
                        );
                    }
                }
            }
            "jsonl" => {
                for (number, line) in read_file(&path).lines().enumerate() {
                    if line.trim().is_empty() {
                        continue;
                    }
                    let row: serde_json::Value = serde_json::from_str(line).unwrap_or_else(|err| {
                        panic!("{}:{}: invalid JSON: {err}", path.display(), number + 1)
                    });
                    let Some(name) = row.get("fn").and_then(serde_json::Value::as_str) else {
                        panic!("{}:{}: row has no `fn`", path.display(), number + 1);
                    };
                    rows.insert(name.to_string());
                }
            }
            _ => {}
        }
    }
    assert!(
        dispatchers.len() >= 100,
        "only {} golden dispatchers found",
        dispatchers.len()
    );
    assert!(!rows.is_empty(), "no golden rows found");
    (dispatchers, rows)
}

fn has_dispatcher(dispatchers: &BTreeMap<String, String>, name: &str) -> bool {
    dispatchers.contains_key(name) || dispatchers.contains_key(&format!("Backend::{name}"))
}

/// Concatenates every file that can reference an invokable from a test:
/// integration tests, the C++ test shims that call QObject methods, and the
/// core sources whose functions the invokables delegate to. This test file is
/// excluded so its own allowlist cannot count as a reference.
fn trace_corpus() -> String {
    let root = repo_root();
    let mut corpus = String::new();
    let mut stack = vec![
        root.join("rust/crates/aibox-app/tests"),
        root.join("rust/crates/aibox-app/cpp"),
        root.join("rust/crates/aibox-core/src"),
    ];
    let mut visited = BTreeSet::new();
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let Some(extension) = path.extension().and_then(|ext| ext.to_str()) else {
                continue;
            };
            if !matches!(extension, "rs" | "cpp" | "h" | "hpp") {
                continue;
            }
            if !visited.insert(path.clone()) {
                continue;
            }
            if path.ends_with("tests/backend_contract.rs") {
                continue;
            }
            corpus.push_str(&read_file(&path));
            corpus.push('\n');
        }
    }
    assert!(!corpus.is_empty(), "trace corpus is empty");
    corpus
}

fn mentions(corpus: &str, name: &str) -> bool {
    let quoted = format!("\"{name}\"");
    if corpus.contains(&quoted) {
        return true;
    }
    let mut from = 0;
    while let Some(found) = corpus[from..].find(name) {
        let start = from + found;
        let before = corpus[..start].chars().next_back();
        let after = &corpus[start + name.len()..];
        let is_call = (before == Some('.') || before == Some('>') || before.is_none())
            && after.trim_start().starts_with('(');
        if is_call {
            return true;
        }
        from = start + name.len();
    }
    false
}

struct Coverage {
    public_name: String,
    rust_name: String,
    file: String,
    trace: Option<String>,
}

fn coverage() -> Vec<Coverage> {
    let (dispatchers, _) = golden_docs();
    let corpus = trace_corpus();
    let allowlist: BTreeMap<&str, (&str, Option<&str>)> = ALLOWLIST
        .iter()
        .map(|(name, reason, dispatcher)| (*name, (*reason, *dispatcher)))
        .collect();

    invokables()
        .into_iter()
        .map(|invokable| {
            let trace = if has_dispatcher(&dispatchers, &invokable.public_name)
                || has_dispatcher(&dispatchers, &invokable.rust_name)
            {
                Some("golden dispatcher".to_string())
            } else if mentions(&corpus, &invokable.public_name)
                || mentions(&corpus, &invokable.rust_name)
            {
                Some("integration test".to_string())
            } else if let Some((reason, dispatcher)) = allowlist.get(invokable.public_name.as_str())
            {
                match dispatcher {
                    Some(dispatcher) => Some(format!("allowlist -> {dispatcher} ({reason})")),
                    None => Some(format!("allowlist ({reason})")),
                }
            } else {
                None
            };
            Coverage {
                public_name: invokable.public_name,
                rust_name: invokable.rust_name,
                file: invokable.file,
                trace,
            }
        })
        .collect()
}

#[test]
fn every_invokable_has_a_test_or_allowlisted_reason() {
    let coverage = coverage();
    let mut problems = Vec::new();
    for entry in &coverage {
        if entry.trace.is_none() {
            problems.push(format!(
                "`{}` (fn {}, {}) has no golden dispatcher, test reference, or allowlist entry",
                entry.public_name, entry.rust_name, entry.file
            ));
        }
    }
    let total = coverage.len();
    let covered = coverage
        .iter()
        .filter(|entry| entry.trace.is_some())
        .count();
    println!("invokable coverage: {covered}/{total}");
    for entry in &coverage {
        let trace = entry.trace.as_deref().unwrap_or("MISSING");
        println!("  {:<44} {}", entry.public_name, trace);
    }
    assert!(
        problems.is_empty(),
        "Backend invokable contract failed ({} uncovered):\n{}",
        problems.len(),
        problems.join("\n")
    );
}

#[test]
fn every_golden_dispatcher_has_a_row() {
    let (dispatchers, rows) = golden_docs();
    let missing: Vec<String> = dispatchers
        .iter()
        .filter(|(name, _)| !rows.contains(name.as_str()))
        .map(|(name, file)| format!("`{name}` in golden/{file} has no `.jsonl` row"))
        .collect();
    assert!(
        missing.is_empty(),
        "golden dispatcher contract failed ({} without rows):\n{}",
        missing.len(),
        missing.join("\n")
    );
}

#[test]
fn every_golden_row_has_a_dispatcher() {
    let (dispatchers, rows) = golden_docs();
    let missing: Vec<String> = rows
        .iter()
        .filter(|name| !dispatchers.contains_key(name.as_str()))
        .map(|name| format!("`.jsonl` row `{name}` has no dispatcher arm"))
        .collect();
    assert!(
        missing.is_empty(),
        "golden row contract failed ({} without dispatchers):\n{}",
        missing.len(),
        missing.join("\n")
    );
}

#[test]
fn allowlist_entries_are_real_and_not_stale() {
    let (dispatchers, rows) = golden_docs();
    let corpus = trace_corpus();
    let invokables = invokables();
    let by_public: BTreeMap<&str, Vec<&Invokable>> = invokables
        .iter()
        .map(|invokable| (invokable.public_name.as_str(), invokable))
        .fold(BTreeMap::new(), |mut map, (name, invokable)| {
            map.entry(name).or_default().push(invokable);
            map
        });

    let mut problems = Vec::new();
    let mut seen = BTreeSet::new();
    for (name, reason, dispatcher) in ALLOWLIST {
        if !seen.insert(*name) {
            problems.push(format!("`{name}` is listed twice in the allowlist"));
        }
        if !by_public.contains_key(name) {
            problems.push(format!(
                "`{name}` is allowlisted but no `#[qinvokable]` uses it"
            ));
        }
        if reason.trim().is_empty() {
            problems.push(format!("`{name}` has an empty allowlist reason"));
        }
        let already_tested = has_dispatcher(&dispatchers, name)
            || by_public.get(name).is_some_and(|matches| {
                matches.iter().any(|invokable| {
                    mentions(&corpus, &invokable.public_name)
                        || mentions(&corpus, &invokable.rust_name)
                })
            });
        if already_tested {
            problems.push(format!(
                "`{name}` is allowlisted but already has a test trace; remove the stale entry"
            ));
        }
        if let Some(dispatcher) = dispatcher {
            match dispatchers.get(*dispatcher) {
                Some(_) => {
                    if !rows.contains(*dispatcher) {
                        problems.push(format!(
                            "`{name}` points at golden dispatcher `{dispatcher}`, which has no row"
                        ));
                    }
                }
                None => problems.push(format!(
                    "`{name}` points at unknown golden dispatcher `{dispatcher}`"
                )),
            }
        }
    }
    assert!(
        problems.is_empty(),
        "allowlist contract failed ({} problem(s)):\n{}",
        problems.len(),
        problems.join("\n")
    );
}

#[test]
fn camel_case_conversion_matches_cxx_names() {
    assert_eq!(snake_to_camel("refresh"), "refresh");
    assert_eq!(snake_to_camel("save_settings"), "saveSettings");
    assert_eq!(
        snake_to_camel("set_environment_extra_device"),
        "setEnvironmentExtraDevice"
    );

    // Every explicit cxx_name must already be camelCase, otherwise the derived
    // public name and the QML-visible name would disagree.
    for invokable in invokables() {
        let first = invokable.public_name.chars().next().unwrap_or_default();
        assert!(
            !invokable.public_name.contains('_'),
            "{}: public name `{}` must not contain `_`",
            invokable.file,
            invokable.public_name
        );
        assert!(
            first.is_ascii_lowercase(),
            "{}: public name `{}` must start lowercase",
            invokable.file,
            invokable.public_name
        );
    }
}
