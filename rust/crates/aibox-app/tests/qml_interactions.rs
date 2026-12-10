mod support;

use std::ffi::CString;
use std::fs;
use std::os::raw::{c_char, c_int};
use std::path::{Path, PathBuf};

use aibox_app as _;

extern "C" {
    fn aibox_test_init_gui_app();
    fn aibox_test_shutdown_gui_app();
    fn aibox_test_qml_scenario(
        theme_dir: *const c_char,
        scenario: *const c_char,
        err_buf: *mut c_char,
        err_buf_len: c_int,
    ) -> c_int;
}

const SCENARIOS: &[&str] = &[
    "create_validation",
    "create_template_mode",
    "clone_validation",
    "settings_toggle",
    "secrets_validation",
    "shortcut_n",
    "shortcut_help",
    "escape_order",
    "focus_trap",
    "focus_return",
    "backups_import_selection",
    "backups_focus_trap",
    "history_tabs",
    "stale_confirm_flow",
    "ports_validation",
    "mounts_validation",
    "egress_empty_state",
    "quotas_validation",
    "network_allowlist_editor",
    "restore_options",
    "tools_flow",
    "stop_dialog",
    "first_run_dialog",
    "help_overlay_content",
    "readme_editor",
    "environment_selection",
    "environment_grouping",
    // Session 32: keyboard-only dialog flows. Each one Tabs to the primary
    // control, activates it with Enter, then closes with Escape.
    "create_keyboard",
    "clone_keyboard",
    "ports_keyboard",
    "mounts_keyboard",
    "quotas_keyboard",
    "backups_keyboard",
    "tools_keyboard",
    "settings_keyboard",
    "help_keyboard",
    "restore_keyboard",
];

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let mut path = std::env::temp_dir();
        let pid = std::process::id();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        path.push(format!("aibox-qml-interactions-{prefix}-{pid}-{nanos}"));
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn scenario_message(buf: &[u8]) -> String {
    let end = buf.iter().position(|&byte| byte == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

/// Session 28: the backend status mapping and the ChangeReviewDialog glyphs are
/// a single contract. Keep the QML side pinned so `added` stays `+` and
/// `deleted` stays `-` after the rsync mapping fix.
fn check_change_review_glyphs() -> Result<(), String> {
    let qml_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("src/qml/dialogs/ChangeReviewDialog.qml");
    let source = fs::read_to_string(&qml_path)
        .map_err(|err| format!("read {}: {err}", qml_path.display()))?;
    for expected in [
        "modelData.status === \"added\" ? \"+\"",
        "modelData.status === \"deleted\" ? \"-\" : \"~\"",
        "+%1 Added   ~%2 Modified   -%3 Deleted",
    ] {
        if !source.contains(expected) {
            return Err(format!("missing glyph contract: {expected}"));
        }
    }
    Ok(())
}

/// The list delegate must never be the drag target: moving a ListView delegate
/// leaves rows visually stacked when a drag is cancelled. Only the overlay
/// ghost follows the cursor, and DropArea still receives the environment name
/// through `Drag.source`.
fn check_environment_drag_uses_ghost_overlay() -> Result<(), String> {
    let qml_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("src/qml/panels/EnvironmentList.qml");
    let source = fs::read_to_string(&qml_path)
        .map_err(|err| format!("read {}: {err}", qml_path.display()))?;
    for expected in [
        "drag.target: dragGhost",
        "Drag.source: dragGhost",
        "function dropEnvironmentAt",
    ] {
        if !source.contains(expected) {
            return Err(format!("missing drag contract: {expected}"));
        }
    }
    if source.contains("drag.target: envRow") {
        return Err("the ListView delegate itself must not be a drag target".to_string());
    }
    Ok(())
}

/// Badges live in layouts. An explicit width is invisible to the layout, so a
/// badge whose text arrives after the first pass grew over its neighbour
/// instead of moving it. Keep the label size implicit so the layout reflows.
fn check_tag_badge_uses_implicit_sizes() -> Result<(), String> {
    let qml_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("src/qml/components/TagBadge.qml");
    let source = fs::read_to_string(&qml_path)
        .map_err(|err| format!("read {}: {err}", qml_path.display()))?;
    for expected in [
        "implicitHeight: badgeHeight",
        "implicitWidth: (dotVisible ? dotRow.implicitWidth",
    ] {
        if !source.contains(expected) {
            return Err(format!("missing implicit size contract: {expected}"));
        }
    }
    for explicit in ["\n    width:", "\n    height:"] {
        if source.contains(explicit) {
            return Err(format!(
                "TagBadge must not bind {explicit}; layouts ignore it"
            ));
        }
    }
    Ok(())
}

fn main() {
    if support::nextest_list_only("qml_interactions") {
        return;
    }

    let _ = aibox_app::ensure_cxx_qt_linked();
    unsafe { aibox_test_init_gui_app() };

    let fixtures_dir =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../aibox-core/tests/fixtures/themes");
    let tmp = TempDir::new("tokyo-night");
    let theme_subdir = tmp.0.join("theme");
    fs::create_dir_all(&theme_subdir).expect("create theme dir");
    fs::copy(
        fixtures_dir.join("tokyo-night.toml"),
        theme_subdir.join("colors.toml"),
    )
    .expect("copy theme fixture");

    let c_dir = CString::new(tmp.0.to_string_lossy().as_ref()).expect("theme path");
    let mut failures = 0;
    if let Err(message) = check_change_review_glyphs() {
        failures += 1;
        eprintln!("change_review_glyph_contract failed: {message}");
    }
    if let Err(message) = check_environment_drag_uses_ghost_overlay() {
        failures += 1;
        eprintln!("environment_drag_ghost_contract failed: {message}");
    }
    if let Err(message) = check_tag_badge_uses_implicit_sizes() {
        failures += 1;
        eprintln!("tag_badge_implicit_size_contract failed: {message}");
    }

    for scenario in SCENARIOS {
        let c_scenario = CString::new(*scenario).expect("scenario name");
        let mut buf = vec![0u8; 16384];
        let rc = unsafe {
            aibox_test_qml_scenario(
                c_dir.as_ptr(),
                c_scenario.as_ptr(),
                buf.as_mut_ptr() as *mut c_char,
                buf.len() as c_int,
            )
        };
        if rc == 0 {
            println!("test qml_interaction_{scenario} ... ok");
        } else {
            failures += 1;
            eprintln!(
                "qml_interaction_{scenario} failed ({rc} warning(s)/error(s)):\n{}",
                scenario_message(&buf)
            );
        }
    }

    unsafe { aibox_test_shutdown_gui_app() };

    println!(
        "test result: {}. {} passed; {} failed",
        if failures == 0 { "ok" } else { "FAILED" },
        SCENARIOS.len() - failures,
        failures
    );
    if failures > 0 {
        std::process::exit(1);
    }
}
