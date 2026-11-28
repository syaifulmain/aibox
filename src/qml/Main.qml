import QtQuick
import QtQuick.Layouts
import "panels"

AppState {
    id: win
    dialogHostRef: dialogHost

    ShortcutMap {
        id: shortcutMap
        app: win
        mainContent: mainContent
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
            if (selectedEnvName !== win.networkDraftEnvName || !win.isEditingNetworkAllowlist)
                win.syncSelectedNetworkDraft()
        }
        function onEnvironmentsChanged() {
            const selectedEnvName = backend.selectedEnvironment.name || ""
            if (selectedEnvName !== win.networkDraftEnvName || !win.isEditingNetworkAllowlist)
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
        anchors.fill: parent
        focus: true
        Keys.onEscapePressed: shortcutMap.handleEscape()
        LayoutMirroring.enabled: Qt.application.layoutDirection === Qt.RightToLeft
        LayoutMirroring.childrenInherit: true

        ColumnLayout {
            anchors.fill: parent
            spacing: 0

            AppHeader {
                app: win
            }

            StatusBanner {
                app: win
            }

            MainContent {
                id: mainContent
                app: win
            }
        }

        DialogHost {
            id: dialogHost
            app: win
        }
    }
}
