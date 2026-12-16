import QtQuick
import QtQuick.Window
import "components"

// Lazy-loads modal dialogs and overlays on demand so startup only parses and
// instantiates the main window until a dialog is opened.
Item {
    id: host
    property QtObject app: null
    // Last focused control in the main window. A modal returns focus here when
    // it closes, so the keyboard does not jump to the window shell.
    property Item lastWindowFocusItem: null
    anchors.fill: parent

    readonly property Item createDialog: createLoader.item
    readonly property Item settingsPanel: settingsLoader.item

    Connections {
        target: host.app
        function onActiveFocusItemChanged() {
            if (!host.app || host.app.anyModalOpen)
                return
            const focused = host.app.activeFocusItem
            if (!focused || focused.objectName === "windowShell")
                return
            host.lastWindowFocusItem = focused
        }
        function onAnyModalOpenChanged() {
            if (!host.app || host.app.anyModalOpen || host.lastWindowFocusItem === null)
                return
            const origin = host.lastWindowFocusItem
            // Defer past the shell's own focus binding, which runs for the same
            // property change. The origin can disappear with a lazily unloaded
            // panel, so ignore a stale reference instead of raising a QML error.
            Qt.callLater(function () {
                try {
                    if (origin && origin.Window.window === host.app)
                        origin.forceActiveFocus()
                } catch (e) {
                    // The triggering control was destroyed with its panel.
                }
            })
        }
    }

    component DialogLoader: Loader {
        property bool dialogOpen: false
        property string dialogSource: ""
        anchors.fill: parent
        active: dialogOpen && host.app !== null
        z: item ? item.z : 0

        function ensureSource() {
            if (active && host.app !== null && status === Loader.Null)
                setSource(dialogSource, { "app": host.app })
        }

        onActiveChanged: ensureSource()
        Component.onCompleted: ensureSource()
    }

    Connections {
        target: host
        function onAppChanged() {
            for (let i = 0; i < host.children.length; ++i) {
                const child = host.children[i]
                if (child && typeof child.ensureSource === "function")
                    child.ensureSource()
            }
        }
    }

    DialogLoader {
        id: createLoader
        dialogOpen: host.app ? host.app.createVisible : false
        dialogSource: "dialogs/CreateDialog.qml"
    }

    DialogLoader {
        id: cloneLoader
        dialogOpen: host.app ? host.app.cloneVisible : false
        dialogSource: "dialogs/CloneDialog.qml"
    }

    DialogLoader {
        dialogOpen: host.app ? host.app.groupDialogVisible : false
        dialogSource: "dialogs/GroupDialog.qml"
    }

    DialogLoader {
        dialogOpen: host.app ? host.app.groupDeleteVisible : false
        dialogSource: "dialogs/GroupDeleteDialog.qml"
    }

    DialogLoader {
        dialogOpen: host.app ? host.app.envActionsVisible : false
        dialogSource: "dialogs/EnvironmentActionsDialog.qml"
    }

    DialogLoader {
        dialogOpen: host.app ? host.app.toolsVisible : false
        dialogSource: "dialogs/ToolsDialog.qml"
    }

    DialogLoader {
        dialogOpen: host.app ? host.app.wipeVisible : false
        dialogSource: "dialogs/WipeDialog.qml"
    }

    DialogLoader {
        dialogOpen: host.app ? host.app.stopConfirmVisible : false
        dialogSource: "dialogs/StopDialog.qml"
    }

    DialogLoader {
        dialogOpen: host.app ? host.app.restoreDialogVisible : false
        dialogSource: "dialogs/RestoreDialog.qml"
    }

    DialogLoader {
        dialogOpen: host.app ? host.app.changeReviewVisible : false
        dialogSource: "dialogs/ChangeReviewDialog.qml"
    }

    DialogLoader {
        dialogOpen: host.app ? host.app.helpVisible : false
        dialogSource: "dialogs/HelpOverlay.qml"
    }

    DialogLoader {
        id: settingsLoader
        dialogOpen: host.app ? host.app.settingsVisible : false
        dialogSource: "panels/SettingsPanel.qml"
    }

    DialogLoader {
        dialogOpen: backend.firstRun
        dialogSource: "dialogs/FirstRunDialog.qml"
        z: 100
    }

    DialogLoader {
        dialogOpen: host.app ? host.app.historyVisible : false
        dialogSource: "dialogs/HistoryDialog.qml"
    }

    DialogLoader {
        dialogOpen: host.app ? host.app.egressVisible : false
        dialogSource: "dialogs/EgressDialog.qml"
    }

    DialogLoader {
        dialogOpen: host.app ? host.app.portsVisible : false
        dialogSource: "dialogs/PortsDialog.qml"
    }

    DialogLoader {
        dialogOpen: host.app ? host.app.mountsVisible : false
        dialogSource: "dialogs/MountsDialog.qml"
    }

    DialogLoader {
        dialogOpen: host.app ? host.app.editQuotasVisible : false
        dialogSource: "dialogs/EditQuotasDialog.qml"
    }

    DialogLoader {
        dialogOpen: host.app ? host.app.backupsVisible : false
        dialogSource: "dialogs/BackupsDialog.qml"
    }

    DialogLoader {
        dialogOpen: host.app ? host.app.readmeVisible : false
        dialogSource: "dialogs/WorkspaceReadmeDialog.qml"
    }

    DialogLoader {
        dialogOpen: host.app ? host.app.secretsVisible : false
        dialogSource: "dialogs/SecretsDialog.qml"
    }

    DialogLoader {
        dialogOpen: host.app ? host.app.staleReportVisible : false
        dialogSource: "dialogs/StaleReportDialog.qml"
    }

    Loader {
        anchors.fill: parent
        active: host.app !== null && host.app.themeDebugVisible
        sourceComponent: ThemeDebugOverlay {
            targetRoot: host.app ? host.app.contentItem : null
            active: true
        }
    }
}
