import QtQuick
import QtQuick.Layouts
import "panels"

AppState {
    id: win
    dialogHostRef: dialogHost

    ShortcutMap {
        id: shortcutMap
        app: win
        mainContent: mainContentPanel
    }

    Connections {
        target: backend
        function onEnvironmentCreated(name) {
            win.createVisible = false
            win.cloneVisible = false
            win.activeTab = 0
        }
        function onSelectedIndexChanged() {
            const selectedEnvName = backend.selectedEnvironment.name || ""
            if (selectedEnvName !== win.networkDraftEnvName || !win.networkAllowlistDirty)
                win.syncSelectedNetworkDraft()
        }
        function onAppearanceSettingsChanged() {
            theme.setPreferences(
                backend.themeModeOverride,
                backend.highContrast,
                backend.reduceMotion
            )
        }
    }

    Component.onCompleted: {
        win.syncSelectedNetworkDraft()
        if (backend.busy && backend.pendingEnvName.length > 0) {
            win.newEnvName = backend.pendingEnvName
            win.createVisible = true
        }
        theme.setPreferences(
            backend.themeModeOverride,
            backend.highContrast,
            backend.reduceMotion
        )
    }

    Item {
        objectName: "windowShell"
        anchors.fill: parent
        // The root only owns focus while no modal is open; an open dialog's
        // focus scope then owns Tab navigation.
        focus: !win.anyModalOpen
        Keys.onEscapePressed: shortcutMap.handleEscape()
        LayoutMirroring.enabled: Qt.application.layoutDirection === Qt.RightToLeft
        LayoutMirroring.childrenInherit: true

        ColumnLayout {
            anchors.fill: parent
            spacing: 0
            // While a modal is open the background is inert, which also keeps
            // Tab focus inside the modal instead of reaching hidden controls.
            enabled: !win.anyModalOpen

            AppHeader {
                app: win
            }

            StatusBanner {
                app: win
            }

            MainContent {
                id: mainContentPanel
                app: win
            }
        }

        DialogHost {
            id: dialogHost
            app: win
        }
    }
}
