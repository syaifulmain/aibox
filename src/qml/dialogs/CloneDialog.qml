import QtQuick
import QtQuick.Layouts
import "../components"

ModalDialog {
    id: cloneDialogRoot
    property QtObject app: null
    open: app.cloneVisible
    size: "sm"
    onDismissed: {
        if (!backend.busy)
            app.cloneVisible = false
    }

    ModalHeader {
        title: qsTr("Clone Environment '%1'").arg(app.cloneSourceName)
        subtitle: qsTr("Duplicates the OS container with Btrfs copy-on-write and creates a separate shared workspace folder.")
        onClosed: app.cloneVisible = false
    }

    // Inline validation error
    Rectangle {
        visible: backend.errorMessage.length > 0 && !backend.busy
        Layout.fillWidth: true
        implicitHeight: cloneErrTxt.implicitHeight + Style.padCard * 2
        radius: Math.min(Style.radiusMd, theme.radius)
        color: theme.dangerSurface
        border.width: Style.hairline
        border.color: theme.dangerBorder

        Text {
            id: cloneErrTxt
            anchors.fill: parent
            anchors.margins: Style.padCard
            wrapMode: Text.WordWrap
            text: backend.errorMessage
            color: theme.dangerText
            font.family: Style.fontSans
            font.pixelSize: Style.fontBody
        }
    }

    FormRow {
        label: qsTr("New Environment Name")
        hint: qsTr("Shared at: %1/%2").arg(backend.workspaceBase).arg(app.cloneNewName.length > 0 ? app.cloneNewName : "<name>")

        FlatInput {
            id: cloneNameField
            objectName: "cloneNameField"
            Layout.fillWidth: true
            placeholder: qsTr("e.g. agent-sandbox-2")
            text: app.cloneNewName
            onTextChanged: app.cloneNewName = app.normalizeEnvironmentName(text)
            onAccepted: {
                if (!backend.busy && app.cloneNewName.trim().length > 0) {
                    backend.cloneEnvironment(app.cloneSourceName, app.cloneNewName)
                    if (backend.errorMessage.length === 0)
                        app.cloneVisible = false
                }
            }
        }
    }

    DialogFooter {
        ActionButton {
            objectName: "cloneSubmitButton"
            label: qsTr("Clone Environment")
            variant: "primary"
            disabled: backend.busy || app.cloneNewName.trim().length === 0
                      || app.cloneNewName.trim() === app.cloneSourceName
            onClicked: {
                backend.cloneEnvironment(app.cloneSourceName, app.cloneNewName)
                if (backend.errorMessage.length === 0)
                    app.cloneVisible = false
            }
        }
    }
}
