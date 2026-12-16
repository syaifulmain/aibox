import QtQuick
import QtQuick.Layouts
import "../components"

// Deleting a group rearranges every row in the environment list, so the header
// button asks first instead of acting on a single click.
ModalDialog {
    id: groupDeleteDialogRoot
    property QtObject app: null
    open: app.groupDeleteVisible
    zOrder: 56
    size: "sm"
    borderColor: theme.dangerBorder
    onDismissed: app.groupDeleteVisible = false

    ModalHeader {
        title: qsTr("Delete Group '%1'?").arg(groupDeleteDialogRoot.app.groupDeleteName || "")
        onClosed: app.groupDeleteVisible = false
    }

    Rectangle {
        Layout.fillWidth: true
        implicitHeight: groupDeleteWarnText.implicitHeight + Style.padCard * 2
        radius: Math.min(Style.radiusMd, theme.radius)
        color: theme.dangerSurface
        border.width: Style.hairline
        border.color: theme.dangerBorder

        Text {
            id: groupDeleteWarnText
            anchors.fill: parent
            anchors.margins: Style.padCard
            wrapMode: Text.WordWrap
            lineHeight: 1.35
            text: qsTr("This removes the group '%1' from the list. Its environments and their files stay untouched and return to Ungrouped.").arg(groupDeleteDialogRoot.app.groupDeleteName || "")
            color: theme.dangerText
            font.family: Style.fontSans
            font.pixelSize: Style.fontBody
        }
    }

    DialogFooter {
        ActionButton {
            objectName: "groupDeleteConfirmButton"
            label: qsTr("Delete Group")
            variant: "danger"
            onClicked: groupDeleteDialogRoot.app.confirmGroupDelete()
        }
    }
}
