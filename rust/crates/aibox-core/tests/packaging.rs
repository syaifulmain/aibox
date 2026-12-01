//! Packaging, desktop entry, and sandbox install/uninstall contracts.
//!
//! Everything here is read-only against the repository or writes under a
//! temporary `DESTDIR`/`HOME`/`XDG_*` sandbox. No test needs root, pacman,
//! makepkg with dependencies, a network, or a real desktop session.

mod common;

use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::SystemTime;

use aibox_core::cli::{execute_with, parse_args, CliIo};
use aibox_core::process::SystemRunner;

use common::TempDir;

const ENV_KEYS: [&str; 6] = [
    "HOME",
    "XDG_BIN_HOME",
    "XDG_DATA_HOME",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "AIBOX_THEME_DIR",
];

static ENV_LOCK: Mutex<()> = Mutex::new(());

/// Restores every environment variable a render-icon test changes.
struct SandboxEnv {
    _lock: MutexGuard<'static, ()>,
    saved: Vec<(&'static str, Option<OsString>)>,
}

impl SandboxEnv {
    fn set(values: &[(&str, &str)]) -> Self {
        let lock = ENV_LOCK.lock().unwrap_or_else(|err| err.into_inner());
        let saved = ENV_KEYS
            .iter()
            .map(|key| (*key, env::var_os(key)))
            .collect();
        for (key, value) in values {
            env::set_var(key, value);
        }
        env::remove_var("AIBOX_THEME_DIR");
        Self { _lock: lock, saved }
    }
}

impl Drop for SandboxEnv {
    fn drop(&mut self) {
        for (key, value) in &self.saved {
            match value {
                Some(value) => env::set_var(key, value),
                None => env::remove_var(key),
            }
        }
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .expect("repo root")
        .to_path_buf()
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
}

fn file_mode(path: &Path) -> u32 {
    fs::metadata(path)
        .unwrap_or_else(|err| panic!("stat {}: {err}", path.display()))
        .permissions()
        .mode()
        & 0o777
}

fn run_script(script: &Path, variables: &[(&str, &str)]) -> String {
    let mut command = Command::new(script);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    for (key, value) in variables {
        command.env(key, value);
    }
    let output = command
        .output()
        .unwrap_or_else(|err| panic!("run {}: {err}", script.display()));
    assert!(
        output.status.success(),
        "{} failed ({}): {}",
        script.display(),
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn tool_available(name: &str) -> bool {
    Command::new(name)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn workspace_version() -> String {
    let cargo = read(&repo_root().join("rust/Cargo.toml"));
    let mut in_package = false;
    for line in cargo.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_package = line == "[workspace.package]";
            continue;
        }
        if in_package {
            if let Some(value) = line.strip_prefix("version") {
                if let Some(value) = value.trim().strip_prefix('=') {
                    return value.trim().trim_matches('"').to_string();
                }
            }
        }
    }
    panic!("rust/Cargo.toml has no [workspace.package] version");
}

fn desktop_fields(text: &str) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    for line in text.lines() {
        if line.starts_with('[') || line.trim().is_empty() {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            fields.insert(key.trim().to_string(), value.trim().to_string());
        }
    }
    fields
}

/// A locale qualifier is only meaningful when a matching `src/i18n/<locale>.json`
/// catalog exists; stale qualifiers make launchers advertise missing translations.
fn orphan_locales(text: &str, available: &[String]) -> Vec<String> {
    let mut stale = Vec::new();
    for line in text.lines() {
        let Some((key, _)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let Some(locale) = key.strip_prefix("Name[").or_else(|| {
            key.strip_prefix("Comment[")
                .or_else(|| key.strip_prefix("Keywords["))
                .or_else(|| key.strip_prefix("GenericName["))
        }) else {
            continue;
        };
        let Some(locale) = locale.strip_suffix(']') else {
            continue;
        };
        if !available.iter().any(|item| item == locale) {
            stale.push(key.to_string());
        }
    }
    stale
}

/// Minimal, dependency-free XML check: balanced tags and one `<svg>` root.
/// `xmllint` provides the strict check when it is installed (see below).
fn validate_svg(text: &str) -> Result<(), String> {
    let mut stack: Vec<String> = Vec::new();
    let mut root_seen = false;
    let mut cursor = 0;
    while let Some(offset) = text[cursor..].find('<') {
        cursor += offset;
        if text[cursor..].starts_with("<!--") {
            let end = text[cursor + 4..]
                .find("-->")
                .ok_or("unclosed XML comment")?;
            cursor += 4 + end + 3;
            continue;
        }
        if text[cursor..].starts_with("<?") {
            let end = text[cursor + 2..]
                .find("?>")
                .ok_or("unclosed processing instruction")?;
            cursor += 2 + end + 2;
            continue;
        }
        if text[cursor..].starts_with("<!") {
            let end = text[cursor + 2..].find('>').ok_or("unclosed declaration")?;
            cursor += 2 + end + 1;
            continue;
        }
        let end = find_tag_end(&text[cursor..]).ok_or("unclosed tag")?;
        let raw = &text[cursor + 1..cursor + end];
        cursor += end + 1;
        let is_closing = raw.starts_with('/');
        let name_part = if is_closing { &raw[1..] } else { raw };
        let name = name_part
            .split(|ch: char| ch.is_whitespace() || ch == '/')
            .next()
            .unwrap_or("")
            .trim();
        if name.is_empty() {
            return Err("empty tag name".to_string());
        }
        if !is_closing && raw.trim_end().ends_with('/') {
            continue;
        }
        if is_closing {
            let opened = stack.pop().ok_or_else(|| format!("unexpected </{name}>"))?;
            if opened != name {
                return Err(format!("</{name}> closes <{opened}>"));
            }
        } else {
            if !root_seen {
                if name != "svg" {
                    return Err(format!("root is <{name}>, expected <svg>"));
                }
                root_seen = true;
            }
            stack.push(name.to_string());
        }
    }
    if !stack.is_empty() {
        return Err(format!("unclosed tags: {}", stack.join(", ")));
    }
    if !root_seen {
        return Err("no <svg> root".to_string());
    }
    Ok(())
}

fn find_tag_end(text: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (offset, ch) in text.char_indices().skip(1) {
        match quote {
            Some(delimiter) if ch == delimiter => quote = None,
            Some(_) => {}
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch == '>' => return Some(offset),
            _ => {}
        }
    }
    None
}

fn marker(path: &Path) -> Option<(u64, Option<SystemTime>)> {
    fs::metadata(path)
        .ok()
        .map(|meta| (meta.len(), meta.modified().ok()))
}

struct QuietIo {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl QuietIo {
    fn new() -> Self {
        Self {
            stdout: Vec::new(),
            stderr: Vec::new(),
        }
    }
}

impl CliIo for QuietIo {
    fn write_stdout(&mut self, data: &[u8]) {
        self.stdout.extend_from_slice(data);
    }

    fn write_stderr(&mut self, data: &[u8]) {
        self.stderr.extend_from_slice(data);
    }

    fn read_line(&mut self) -> Option<String> {
        None
    }

    fn run_forwarded(&mut self, _program: &str, _args: &[String]) -> i32 {
        99
    }

    fn exec_replace(&mut self, _program: &str, _args: &[String]) -> i32 {
        99
    }
}

fn running_as_root() -> bool {
    use std::os::unix::fs::MetadataExt;
    fs::metadata("/proc/self")
        .map(|meta| meta.uid() == 0)
        .unwrap_or(false)
}

#[test]
fn pkgbuild_tracks_workspace_version_and_installs_documented_files() {
    let root = repo_root();
    let version = workspace_version();
    let pkgbuild = read(&root.join("pkgbuild/PKGBUILD"));

    let pkgver = pkgbuild
        .lines()
        .find_map(|line| line.strip_prefix("pkgver="))
        .expect("PKGBUILD has pkgver");
    assert_eq!(
        pkgver.trim(),
        version,
        "PKGBUILD pkgver must match Cargo.toml"
    );

    for expected in [
        "install -Dm755 rust/target/release/aibox \"$pkgdir/usr/bin/aibox\"",
        "install -Dm644 LICENSE \"$pkgdir/usr/share/licenses/$pkgname/LICENSE\"",
        "install -Dm644 \"$startdir/aibox.svg\" \"$pkgdir/usr/share/icons/hicolor/scalable/apps/aibox.svg\"",
        "install -Dm644 \"$startdir/aibox.desktop\" \"$pkgdir/usr/share/applications/aibox.desktop\"",
    ] {
        assert!(pkgbuild.contains(expected), "package() missing: {expected}");
    }

    let depends = pkgbuild
        .lines()
        .find(|line| line.starts_with("depends="))
        .expect("PKGBUILD has depends");
    for dependency in ["qt6-base", "qt6-declarative", "incus", "acl"] {
        assert!(
            depends.contains(dependency),
            "depends missing {dependency}: {depends}"
        );
    }

    // makepkg refuses to run as root, which is how CI and lab containers run.
    if tool_available("makepkg") && running_as_root() {
        eprintln!("SKIP: makepkg refuses root; --printsrcinfo not checked");
    } else if tool_available("makepkg") {
        let output = Command::new("makepkg")
            .arg("--printsrcinfo")
            .current_dir(root.join("pkgbuild"))
            .output()
            .expect("run makepkg --printsrcinfo");
        assert!(
            output.status.success(),
            "makepkg --printsrcinfo failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let srcinfo = String::from_utf8_lossy(&output.stdout);
        assert!(
            srcinfo.contains(&format!("pkgver = {version}")),
            ".SRCINFO does not carry the workspace version: {srcinfo}"
        );
    } else {
        eprintln!("SKIP: makepkg is not installed; --printsrcinfo not checked");
    }
}

#[test]
fn desktop_entry_is_valid_and_has_no_orphan_locales() {
    let root = repo_root();
    let path = root.join("pkgbuild/aibox.desktop");
    let text = read(&path);
    let fields = desktop_fields(&text);

    assert_eq!(fields.get("Type").map(String::as_str), Some("Application"));
    assert_eq!(fields.get("Icon").map(String::as_str), Some("aibox"));
    assert_eq!(
        fields.get("StartupWMClass").map(String::as_str),
        Some("aibox")
    );
    assert_eq!(fields.get("Exec").map(String::as_str), Some("aibox %f"));

    let i18n = root.join("src/i18n");
    let mut available = Vec::new();
    for entry in
        fs::read_dir(&i18n).unwrap_or_else(|err| panic!("read_dir {}: {err}", i18n.display()))
    {
        let entry = entry.expect("readable i18n entry");
        if entry.path().extension().and_then(|ext| ext.to_str()) == Some("json") {
            if let Some(stem) = entry.path().file_stem().and_then(|stem| stem.to_str()) {
                available.push(stem.to_string());
            }
        }
    }
    available.sort();
    assert!(
        available.contains(&"en".to_string()),
        "English catalog missing"
    );

    assert!(
        orphan_locales(&text, &available).is_empty(),
        "desktop entry has locales without a catalog: {:?}",
        orphan_locales(&text, &available)
    );

    if tool_available("desktop-file-validate") {
        let output = Command::new("desktop-file-validate")
            .arg(&path)
            .output()
            .expect("run desktop-file-validate");
        assert!(
            output.status.success(),
            "desktop-file-validate failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    } else {
        eprintln!("SKIP: desktop-file-validate is not installed");
    }
}

#[test]
fn orphan_locale_detector_rejects_removed_catalogs() {
    let available = vec!["en".to_string()];
    let text = "[Desktop Entry]\nName=AIBox\nName[en]=AIBox\nName[da]=AIBox\nComment[fr]=Salut\n";
    let mut stale = orphan_locales(text, &available);
    stale.sort();
    assert_eq!(stale, vec!["Comment[fr]", "Name[da]"]);
}

#[test]
fn svg_assets_are_well_formed_and_rendered_icon_has_no_placeholders() {
    let root = repo_root();
    let icon = root.join("pkgbuild/aibox.svg");
    let template = root.join("pkgbuild/aibox.svg.tpl");
    let static_svg = read(&icon);
    let template_svg = read(&template);

    validate_svg(&static_svg).unwrap_or_else(|err| panic!("{}: {err}", icon.display()));
    validate_svg(&template_svg).unwrap_or_else(|err| panic!("{}: {err}", template.display()));
    assert!(
        !static_svg.contains("{{"),
        "shipped icon must be fully rendered"
    );
    assert!(
        template_svg.contains("{{bg_top}}"),
        "template lost its tokens"
    );

    if tool_available("xmllint") {
        for path in [&icon, &template] {
            let output = Command::new("xmllint")
                .arg("--noout")
                .arg(path)
                .output()
                .expect("run xmllint");
            assert!(
                output.status.success(),
                "xmllint rejected {}: {}",
                path.display(),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    } else {
        eprintln!("SKIP: xmllint is not installed; structural SVG check only");
    }
}

#[test]
fn svg_validator_rejects_unbalanced_tags() {
    assert!(validate_svg("<svg><rect></svg>").is_err());
    assert!(validate_svg("<box/>").is_err());
    assert!(validate_svg("<svg><rect/></svg>").is_ok());
}

#[test]
fn install_uninstall_round_trip_stays_inside_sandbox() {
    let root = repo_root();
    // The render-icon test changes process-wide HOME; keep the real-home
    // comparison deterministic when tests run in parallel.
    let _env_lock = ENV_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let real_home = PathBuf::from(env::var("HOME").expect("HOME is set"));
    let scratch = TempDir::new("packaging");
    let dest = scratch.path().join("sandbox");
    let home = dest.join("home");
    fs::create_dir_all(&home).expect("create sandbox home");

    let bin_dir = home.join(".local/bin");
    let data_dir = home.join(".local/share");
    let config_dir = home.join(".config");
    let installed = [
        bin_dir.join("aibox"),
        data_dir.join("applications/aibox.desktop"),
        data_dir.join("icons/hicolor/scalable/apps/aibox.svg"),
        data_dir.join("licenses/aibox/LICENSE"),
        config_dir.join("omarchy/hooks/theme-set.d/50-aibox-icon"),
    ];
    let host_markers: Vec<_> = installed
        .iter()
        .map(|path| real_home.join(path.strip_prefix(&home).expect("sandbox path")))
        .map(|path| marker(&path))
        .collect();
    assert_ne!(
        real_home, home,
        "sandbox HOME must differ from the real HOME"
    );

    let stub = scratch.path().join("fake-aibox");
    fs::write(&stub, "#!/bin/sh\nexit 0\n").expect("write stub binary");
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).expect("chmod stub binary");

    let secrets = config_dir.join("aibox/secrets.json");
    let state = home.join("aibox/state/task.pid");
    let unrelated = data_dir.join("applications/user-custom.desktop");
    let cache = home.join(".cache/aibox/marker");
    for (path, content) in [
        (&secrets, "AIBOX_CANARY_SANDBOX_SECRET"),
        (&state, "4242"),
        (&unrelated, "[Desktop Entry]\nName=Custom\n"),
        (&cache, "cache canary"),
    ] {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create user data parent");
        }
        fs::write(path, content).expect("seed user data");
    }

    let variables = [
        ("HOME", home.to_string_lossy().into_owned()),
        ("DESTDIR", dest.to_string_lossy().into_owned()),
        ("XDG_BIN_HOME", "home/.local/bin".to_string()),
        ("XDG_DATA_HOME", "home/.local/share".to_string()),
        ("XDG_CONFIG_HOME", "home/.config".to_string()),
        ("XDG_CACHE_HOME", "home/.cache".to_string()),
        ("AIBOX_TEST_MODE", "1".to_string()),
        ("AIBOX_INSTALL_SKIP_BUILD", "1".to_string()),
        ("AIBOX_INSTALL_BINARY", stub.to_string_lossy().into_owned()),
    ];
    let borrowed: Vec<(&str, &str)> = variables
        .iter()
        .map(|(key, value)| (*key, value.as_str()))
        .collect();

    let output = run_script(&root.join("bin/install"), &borrowed);
    assert!(
        output.contains("Installed"),
        "unexpected install output: {output}"
    );

    assert_eq!(file_mode(&installed[0]), 0o755, "aibox binary mode");
    for path in &installed[1..4] {
        assert_eq!(file_mode(path), 0o644, "{} mode", path.display());
    }
    assert_eq!(file_mode(&installed[4]), 0o755, "theme hook mode");
    let launcher = read(&installed[1]);
    assert!(
        launcher.contains(&format!("Exec={} %f", installed[0].display())),
        "launcher was not rebased: {launcher}"
    );
    let hook = read(&installed[4]);
    assert!(
        hook.contains(&format!("\"{}\" theme render-icon", installed[0].display())),
        "hook does not target the sandboxed binary: {hook}"
    );

    run_script(&root.join("bin/uninstall"), &borrowed);
    for path in &installed {
        assert!(!path.exists(), "{} survived uninstall", path.display());
    }
    assert!(
        !home.join(".cache/aibox").exists(),
        "cache directory survived"
    );
    for path in [&secrets, &state, &unrelated] {
        assert!(
            path.exists(),
            "user data removed by uninstall: {}",
            path.display()
        );
    }
    assert_eq!(read(&secrets), "AIBOX_CANARY_SANDBOX_SECRET");
    assert_eq!(read(&state), "4242");
    assert_eq!(read(&unrelated), "[Desktop Entry]\nName=Custom\n");

    let after: Vec<_> = installed
        .iter()
        .map(|path| real_home.join(path.strip_prefix(&home).expect("sandbox path")))
        .map(|path| marker(&path))
        .collect();
    assert_eq!(
        host_markers, after,
        "real HOME changed during sandbox install"
    );
}

#[test]
fn theme_render_icon_writes_only_to_sandbox() {
    let root = repo_root();
    let scratch = TempDir::new("packaging-icon");
    let home = scratch.path().join("home");
    let data = scratch.path().join("share");
    let config = scratch.path().join("config");
    for dir in [&home, &data, &config] {
        fs::create_dir_all(dir).expect("create sandbox dir");
    }
    let real_default_icon = aibox_core::theme::icon::default_icon_output_path();
    let real_marker = marker(&real_default_icon);

    let values = [
        ("HOME", home.to_string_lossy().into_owned()),
        ("XDG_DATA_HOME", data.to_string_lossy().into_owned()),
        ("XDG_CONFIG_HOME", config.to_string_lossy().into_owned()),
    ];
    let borrowed: Vec<(&str, &str)> = values
        .iter()
        .map(|(key, value)| (*key, value.as_str()))
        .collect();
    let _guard = SandboxEnv::set(&borrowed);

    let theme_dir = root.join("rust/crates/aibox-core/tests/fixtures/themes/catppuccin-latte.toml");
    let explicit = scratch.path().join("rendered.svg");
    let args: Vec<String> = [
        "theme",
        "render-icon",
        "--output",
        &explicit.to_string_lossy(),
        "--theme-dir",
        &theme_dir.to_string_lossy(),
    ]
    .iter()
    .map(|arg| (*arg).to_string())
    .collect();
    let parsed = parse_args(&args);
    assert!(parsed.valid, "parse failed: {}", parsed.error_message);
    let mut io = QuietIo::new();
    assert_eq!(execute_with(&parsed, &mut io, &SystemRunner, "/"), 0);
    assert!(io.stderr.is_empty(), "render-icon stderr: {:?}", io.stderr);
    let svg = read(&explicit);
    validate_svg(&svg).expect("rendered SVG must be valid");
    assert!(!svg.contains("{{"), "rendered SVG kept template tokens");

    let default_args: Vec<String> = [
        "theme",
        "render-icon",
        "--theme-dir",
        &theme_dir.to_string_lossy(),
    ]
    .iter()
    .map(|arg| (*arg).to_string())
    .collect();
    let parsed = parse_args(&default_args);
    assert!(parsed.valid, "parse failed: {}", parsed.error_message);
    let mut io = QuietIo::new();
    assert_eq!(execute_with(&parsed, &mut io, &SystemRunner, "/"), 0);

    let sandbox_default = data.join("icons/hicolor/scalable/apps/aibox.svg");
    validate_svg(&read(&sandbox_default)).expect("default SVG must be valid");
    assert_eq!(
        marker(&real_default_icon),
        real_marker,
        "real HOME icon changed"
    );
}
