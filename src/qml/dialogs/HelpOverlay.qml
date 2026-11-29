import QtQuick
import QtQuick.Layouts
import QtQuick.Controls
import "../components"

ModalDialog {
    id: helpOverlayRoot
    property QtObject app: null
    open: app.helpVisible
    zOrder: Style.zHelpOverlay
    size: "sm"
    clipCard: true
    cardHeight: parent ? Math.min(parent.height - Style.modalGutter, Style.modalHeightCompact) : Style.modalHeightCompact
    contentSpacing: Style.gap
    onDismissed: app.helpVisible = false

    ModalHeader {
        title: qsTr("Keyboard Shortcuts")
        onClosed: app.helpVisible = false
    }

    ScrollView {
        id: shortcutsScroll
        objectName: "helpShortcutsScroll"
        Layout.fillWidth: true
        Layout.fillHeight: true
        clip: true
        ScrollBar.horizontal.policy: ScrollBar.AlwaysOff
        ScrollBar.vertical.policy: ScrollBar.AsNeeded

        ColumnLayout {
            width: shortcutsScroll.availableWidth
            spacing: Style.gap

            Repeater {
        model: [
            { k: "Space / Enter", d: qsTr("Enter selected OS terminal in %1").arg(backend.containerWorkspacePath) },
            { k: "↑ / ↓", d: qsTr("Select previous or next environment") },
            { k: "N", d: qsTr("Create a new isolated OS environment") },
            { k: "F", d: qsTr("Open shared workspace folder on Host") },
            { k: "S", d: qsTr("Start or stop selected environment (stop asks for confirmation)") },
            { k: "P", d: qsTr("Create instant 1-second Btrfs snapshot") },
            { k: "V", d: qsTr("Review %1 changes since a snapshot").arg(backend.containerWorkspacePath) },
            { k: "D", d: qsTr("Clone selected environment") },
            { k: "E", d: qsTr("Edit quotas and limits of selected environment") },
            { k: "T", d: qsTr("Mark or unmark environment as template") },
            { k: "K", d: qsTr("Kill or restore environment network") },
            { k: "C", d: qsTr("Copy AI agent execution command") },
            { k: "I", d: qsTr("Save clipboard image to workspace and copy its path") },
            { k: "H", d: qsTr("View operation history and full task logs") },
            { k: "B", d: qsTr("Export and import environment backups") },
            { k: "A", d: qsTr("Manage global and per-environment secrets") },
            { k: "U", d: qsTr("Inspect stale environments & disk orphans") },
            { k: "Delete", d: qsTr("Wipe / destroy selected environment") },
            { k: "1 / 2", d: qsTr("Switch between Environments and OS Catalog") },
            { k: "3", d: qsTr("Open the configuration menu") },
            { k: "R", d: qsTr("Refresh status and disk usage") },
            { k: "?", d: qsTr("Toggle this shortcuts overlay") },
            { k: "Ctrl+Shift+T", d: qsTr("Toggle theme token debug overlay") },
            { k: "Esc", d: qsTr("Close inline editor, active dialog, or clear error") },
            { k: "Q", d: qsTr("Quit AIBox") }
        ]
        delegate: RowLayout {
            required property var modelData
            Layout.fillWidth: true
            spacing: Style.padCard

            Rectangle {
                Layout.preferredWidth: Style.buttonMinWidth + Style.padSection
                Layout.preferredHeight: Style.controlHeightCompact
                radius: Math.min(Style.radiusSm, theme.radius)
                color: theme.surfaceInput
                border.width: Style.hairline
                border.color: theme.borderSubtle
                Text {
                    anchors.centerIn: parent
                    text: modelData.k
                    color: theme.accentText
                    font.family: Style.fontMono
                    font.pixelSize: Style.fontCaption
                }
            }

                    Text {
                        Layout.fillWidth: true
                        text: modelData.d
                        color: theme.textSecondary
                        font.family: Style.fontSans
                        font.pixelSize: Style.fontBody
                    }
                }
            }
        }
    }
}
