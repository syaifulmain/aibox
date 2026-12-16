import QtQuick
import QtQuick.Layouts
import "../components"

// Creates a display-only list group. Groups only arrange environment rows;
// they do not alter the environment or its Incus configuration.
ModalDialog {
    id: groupDialogRoot
    property QtObject app: null
    open: app.groupDialogVisible
    size: "sm"
    onDismissed: app.groupDialogVisible = false

    ModalHeader {
        title: qsTr("New Group")
        subtitle: qsTr("Groups only organize the environment list; they do not change the environment.")
        onClosed: app.groupDialogVisible = false
    }

    Rectangle {
        visible: app.groupFormError.length > 0
        Layout.fillWidth: true
        implicitHeight: groupErrorText.implicitHeight + Style.padCard * 2
        radius: Math.min(Style.radiusMd, theme.radius)
        color: theme.dangerSurface
        border.width: Style.hairline
        border.color: theme.dangerBorder

        Text {
            id: groupErrorText
            anchors.fill: parent
            anchors.margins: Style.padCard
            wrapMode: Text.WordWrap
            text: app.groupFormError
            color: theme.dangerText
            font.family: Style.fontSans
            font.pixelSize: Style.fontBody
        }
    }

    FormRow {
        label: qsTr("Group Name")

        FlatInput {
            id: groupNameField
            objectName: "groupNameField"
            Layout.fillWidth: true
            placeholder: qsTr("e.g. Final projects")
            text: app.groupNameDraft
            onTextChanged: {
                app.groupNameDraft = text
                app.groupFormError = ""
            }
            onAccepted: app.submitGroup()
        }
    }

    DialogFooter {
        ActionButton {
            objectName: "groupSubmitButton"
            label: qsTr("Create Group")
            variant: "primary"
            disabled: app.groupNameDraft.trim().length === 0
            onClicked: app.submitGroup()
        }
    }

    Component.onCompleted: groupNameField.forceActiveFocus()
}
