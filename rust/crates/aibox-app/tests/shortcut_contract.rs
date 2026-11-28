//! Keeps `ShortcutMap.qml`, `HelpOverlay.qml`, and the README shortcut table in
//! sync. Pure text parsing, so it needs no Qt, display, or Incus daemon.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Shortcuts that intentionally stay undocumented (for example debug-only
/// bindings). Keep this empty unless there is a real reason.
const INTERNAL_ONLY_SHORTCUTS: &[&str] = &[];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn read_repo_file(relative_path: &str) -> String {
    let path = repo_root().join(relative_path);
    fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()))
}

/// Returns the first double-quoted value that follows `marker` on a line.
fn quoted_after<'a>(line: &'a str, marker: &str) -> Option<&'a str> {
    let start = line.find(marker)? + marker.len();
    let rest = &line[start..];
    let rest = rest.trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(&rest[..end])
}

fn shortcut_map_tokens() -> BTreeSet<String> {
    let source = read_repo_file("src/qml/ShortcutMap.qml");
    source
        .lines()
        .filter_map(|line| quoted_after(line, "sequence:"))
        .filter_map(normalize_shortcut)
        .collect()
}

fn help_overlay_tokens() -> BTreeSet<String> {
    let source = read_repo_file("src/qml/dialogs/HelpOverlay.qml");
    let mut tokens = BTreeSet::new();
    for line in source.lines() {
        let Some(display) = quoted_after(line, "{ k:") else {
            continue;
        };
        for part in display.split(" / ") {
            if let Some(token) = normalize_shortcut(part) {
                tokens.insert(token);
            }
        }
    }
    tokens
}

fn readme_tokens() -> BTreeSet<String> {
    let source = read_repo_file("README.md");
    let mut tokens = BTreeSet::new();
    let mut in_section = false;
    for line in source.lines() {
        let trimmed = line.trim();
        if trimmed == "## Keyboard Shortcuts" {
            in_section = true;
            continue;
        }
        if in_section && trimmed.starts_with("## ") {
            break;
        }
        if !in_section || !trimmed.starts_with('|') {
            continue;
        }
        let cells: Vec<&str> = line.split('|').collect();
        let Some(first) = cells.get(1).map(|cell| cell.trim()) else {
            continue;
        };
        if first.is_empty() || first == "Key" || first.chars().all(|c| c == '-' || c == ':') {
            continue;
        }
        for part in first.split(" / ") {
            if let Some(token) = normalize_shortcut(part) {
                tokens.insert(token);
            }
        }
    }
    tokens
}

fn normalize_key(key: &str) -> Option<String> {
    let cleaned = key.trim().trim_matches('`').trim();
    if cleaned.is_empty() {
        return None;
    }
    let normalized = match cleaned {
        "Esc" | "Escape" => "Escape",
        "Return" | "Enter" => "Enter",
        "Space" | "Spacebar" => "Space",
        "Up" | "↑" => "ArrowUp",
        "Down" | "↓" => "ArrowDown",
        "Left" | "←" => "ArrowLeft",
        "Right" | "→" => "ArrowRight",
        "Delete" | "Del" => "Delete",
        "Tab" => "Tab",
        single if single.chars().count() == 1 => {
            return Some(single.to_ascii_uppercase());
        }
        other => other,
    };
    Some(normalized.to_string())
}

/// Canonicalizes a shortcut spelling so aliases (`Esc`/`Escape`, `Return`/
/// `Enter`, arrow words/symbols) compare equal across the three sources.
fn normalize_shortcut(raw: &str) -> Option<String> {
    let raw = raw.trim().trim_matches('`').trim();
    if raw.is_empty() {
        return None;
    }

    let mut modifiers = BTreeSet::new();
    let mut key = raw;
    for part in raw.split('+') {
        let part = part.trim();
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => {
                modifiers.insert("Ctrl");
            }
            "shift" => {
                modifiers.insert("Shift");
            }
            "alt" => {
                modifiers.insert("Alt");
            }
            "meta" | "super" => {
                modifiers.insert("Meta");
            }
            _ => key = part,
        }
    }

    let mut normalized = String::new();
    for modifier in ["Ctrl", "Shift", "Alt", "Meta"] {
        if modifiers.contains(modifier) {
            normalized.push_str(modifier);
            normalized.push('+');
        }
    }
    normalized.push_str(&normalize_key(key)?);
    Some(normalized)
}

#[test]
fn shortcut_map_is_documented_in_help_overlay_and_readme() {
    let shortcuts = shortcut_map_tokens();
    let help = help_overlay_tokens();
    let readme = readme_tokens();

    assert!(
        !shortcuts.is_empty(),
        "no `sequence: \"...\"` entries found in src/qml/ShortcutMap.qml"
    );

    let mut problems = Vec::new();
    for shortcut in &shortcuts {
        if INTERNAL_ONLY_SHORTCUTS.contains(&shortcut.as_str()) {
            continue;
        }
        if !help.contains(shortcut) {
            problems.push(format!(
                "`{shortcut}` is bound in src/qml/ShortcutMap.qml but missing from src/qml/dialogs/HelpOverlay.qml"
            ));
        }
        if !readme.contains(shortcut) {
            problems.push(format!(
                "`{shortcut}` is bound in src/qml/ShortcutMap.qml but missing from the Keyboard Shortcuts table in README.md"
            ));
        }
    }

    assert!(
        problems.is_empty(),
        "Shortcut contract failed ({} problem(s)):\n{}",
        problems.len(),
        problems.join("\n")
    );
}

#[test]
fn documented_shortcuts_are_bound_in_shortcut_map() {
    let shortcuts = shortcut_map_tokens();
    let help = help_overlay_tokens();
    let readme = readme_tokens();

    let mut problems = Vec::new();
    for shortcut in help.difference(&shortcuts) {
        problems.push(format!(
            "src/qml/dialogs/HelpOverlay.qml documents `{shortcut}` but src/qml/ShortcutMap.qml does not bind it"
        ));
    }
    for shortcut in readme.difference(&shortcuts) {
        problems.push(format!(
            "README.md documents `{shortcut}` but src/qml/ShortcutMap.qml does not bind it"
        ));
    }

    assert!(
        problems.is_empty(),
        "Shortcut contract failed ({} problem(s)):\n{}",
        problems.len(),
        problems.join("\n")
    );
}

#[test]
fn normalization_treats_aliases_as_equal() {
    let cases = [
        ("Escape", "Esc"),
        ("Return", "Enter"),
        ("Up", "↑"),
        ("Down", "↓"),
        ("n", "N"),
        ("Ctrl+Shift+T", "shift+ctrl+t"),
    ];
    for (left, right) in cases {
        assert_eq!(
            normalize_shortcut(left),
            normalize_shortcut(right),
            "`{left}` and `{right}` should normalize to the same shortcut"
        );
    }
    assert_eq!(normalize_shortcut("Space").as_deref(), Some("Space"));
    assert_eq!(
        normalize_shortcut("Ctrl+Shift+T").as_deref(),
        Some("Ctrl+Shift+T")
    );
}
