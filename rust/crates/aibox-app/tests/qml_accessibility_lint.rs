//! Static accessibility contract for the QML surface (session 32).
//!
//! This is an explicit list, not a heuristic scan: each reusable control and
//! each named primary action below must keep its accessible identity, Tab
//! presence and keyboard activation. `qml_interactions` covers the same
//! controls at runtime through ten keyboard-only dialog flows.

use std::fs;
use std::path::{Path, PathBuf};

/// (QML file, tokens that must all be present).
const ACCESSIBLE_CONTROLS: &[(&str, &[&str])] = &[
    (
        "components/ActionButton.qml",
        &[
            "Accessible.role: Accessible.Button",
            "Accessible.name:",
            "Accessible.description:",
            "activeFocusOnTab:",
            "Keys.onReturnPressed",
            "Keys.onSpacePressed",
        ],
    ),
    (
        "components/FlatInput.qml",
        &[
            "Accessible.role: Accessible.EditableText",
            "Accessible.name:",
            "Accessible.description:",
            "activeFocusOnTab:",
        ],
    ),
    (
        "components/ToggleChip.qml",
        &[
            "Accessible.role: Accessible.Switch",
            "Accessible.name:",
            "Accessible.description:",
            "Accessible.checked:",
            "activeFocusOnTab:",
            "Keys.onReturnPressed",
        ],
    ),
    (
        "components/SelectChip.qml",
        &[
            "Accessible.role: Accessible.Button",
            "Accessible.name:",
            "Accessible.checked:",
            "activeFocusOnTab:",
            "Keys.onReturnPressed",
        ],
    ),
    (
        "components/SelectCard.qml",
        &[
            "Accessible.role: Accessible.RadioButton",
            "Accessible.name:",
            "Accessible.checked:",
            "activeFocusOnTab:",
            "Keys.onReturnPressed",
        ],
    ),
    (
        "components/CheckRow.qml",
        &[
            "Accessible.role: Accessible.CheckBox",
            "Accessible.name:",
            "Accessible.checked:",
            "activeFocusOnTab:",
            "Keys.onReturnPressed",
        ],
    ),
    (
        "components/MenuRow.qml",
        &[
            "Accessible.role: Accessible.MenuItem",
            "Accessible.name:",
            "Accessible.description:",
            "activeFocusOnTab:",
            "Keys.onReturnPressed",
        ],
    ),
    (
        "components/SegmentedTabs.qml",
        &[
            "Accessible.role: Accessible.PageTab",
            "Accessible.name:",
            "Accessible.checked:",
            "activeFocusOnTab:",
            "Keys.onReturnPressed",
        ],
    ),
    (
        "components/ChipInput.qml",
        &[
            "Accessible.role: Accessible.EditableText",
            "Accessible.name:",
            "Accessible.description:",
            "activeFocusOnTab:",
        ],
    ),
    (
        "components/ModalHeader.qml",
        &[
            "accessibleName: qsTr(\"Close dialog\")",
            "accessibleDescription:",
        ],
    ),
    (
        "panels/AppHeader.qml",
        &[
            "accessibleName: qsTr(\"Settings\")",
            "accessibleName: qsTr(\"Keyboard Shortcuts\")",
        ],
    ),
    (
        "panels/EnvironmentList.qml",
        &[
            "Accessible.role: Accessible.ListItem",
            "Accessible.name:",
            "activeFocusOnTab:",
        ],
    ),
    (
        "dialogs/HistoryDialog.qml",
        &[
            "Accessible.role: Accessible.ListItem",
            "Accessible.name:",
            "Keys.onReturnPressed",
        ],
    ),
];

/// Named controls that the keyboard-only scenarios depend on. Keeping the
/// names explicit prevents a silent rename from turning a Tab flow into a no-op.
const NAMED_CONTROLS: &[(&str, &str)] = &[
    ("components/ModalHeader.qml", "modalCloseButton"),
    ("panels/AppHeader.qml", "headerToolsButton"),
    ("panels/MainContent.qml", "emptyStateCreateButton"),
    (
        "panels/settings/SafetySection.qml",
        "settingsAutoSnapshotToggle",
    ),
    ("dialogs/CreateDialog.qml", "createSubmitButton"),
    ("dialogs/create/WorkspaceSection.qml", "createNameField"),
    ("dialogs/CloneDialog.qml", "cloneNameField"),
    ("dialogs/CloneDialog.qml", "cloneSubmitButton"),
    ("dialogs/SecretsDialog.qml", "secretNameField"),
    ("dialogs/SecretsDialog.qml", "secretSaveButton"),
    ("dialogs/PortsDialog.qml", "portsAddButton"),
    ("dialogs/MountsDialog.qml", "mountsAddButton"),
    ("dialogs/EditQuotasDialog.qml", "quotaSaveButton"),
    ("dialogs/BackupsDialog.qml", "backupsSelectButton"),
    ("dialogs/ToolsDialog.qml", "toolsBackupsRow"),
    ("dialogs/RestoreDialog.qml", "restoreConfirmButton"),
    ("dialogs/StopDialog.qml", "stopConfirmButton"),
    ("dialogs/FirstRunDialog.qml", "firstRunContinueButton"),
    ("dialogs/HelpOverlay.qml", "helpShortcutsScroll"),
];

fn qml_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../src/qml")
}

fn read_qml(relative: &str) -> String {
    let path = qml_root().join(relative);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

#[test]
fn shared_controls_expose_accessible_identity_and_keyboard_path() {
    for (relative, tokens) in ACCESSIBLE_CONTROLS {
        let source = read_qml(relative);
        for token in *tokens {
            assert!(
                source.contains(token),
                "{relative} is missing accessibility contract '{token}'"
            );
        }
    }
}

#[test]
fn primary_controls_keep_their_object_names() {
    for (relative, object_name) in NAMED_CONTROLS {
        let source = read_qml(relative);
        let marker = format!("objectName: \"{object_name}\"");
        assert!(
            source.contains(&marker) || source.contains(&format!("objectName: '{object_name}'")),
            "{relative} no longer declares objectName '{object_name}'"
        );
    }
}

#[test]
fn accessible_strings_are_in_the_english_catalog() {
    let catalog_path = qml_root().join("../i18n/en.json");
    let catalog = fs::read_to_string(&catalog_path)
        .unwrap_or_else(|e| panic!("read {}: {e}", catalog_path.display()));
    let mut missing = Vec::new();
    for (relative, _) in ACCESSIBLE_CONTROLS {
        for line in read_qml(relative).lines() {
            if !line.contains("Accessible.name")
                && !line.contains("Accessible.description")
                && !line.contains("accessibleName:")
                && !line.contains("accessibleDescription:")
            {
                continue;
            }
            let Some(start) = line.find("qsTr(\"") else {
                continue;
            };
            let rest = &line[start + 6..];
            let Some(end) = rest.find('"') else {
                continue;
            };
            let key = &rest[..end];
            let marker = format!("\"{key}\":");
            if !catalog.contains(&marker) {
                missing.push(format!("{relative}: {key}"));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "accessible strings missing from src/i18n/en.json:\n  {}",
        missing.join("\n  ")
    );
}
