import QtQuick
import QtQuick.Layouts

// Collapsible form section: one compact header row that always shows the
// current choice, and a body that only takes space while it is open. Keeping the
// create form to a handful of rows means no separate dialog per option group.
ColumnLayout {
    id: root
    property string title: ""
    // One-line recap of what the body currently holds, shown while collapsed.
    property string summary: ""
    property bool expanded: false
    default property alias content: body.data

    function toggle() {
        root.expanded = !root.expanded
    }

    activeFocusOnTab: true
    Accessible.role: Accessible.Button
    Accessible.name: root.title
    Accessible.description: root.summary
    Accessible.checked: root.expanded

    Layout.fillWidth: true
    spacing: Style.gapSm

    Rectangle {
        id: header
        Layout.fillWidth: true
        implicitHeight: Style.controlHeight
        radius: Math.min(Style.radiusMd, theme.radius)
        color: root.expanded ? theme.surfaceSelected
             : (headerMouse.containsMouse ? theme.surfaceRaised : theme.surfaceInput)
        border.width: Style.hairline
        border.color: root.activeFocus ? theme.borderFocus
                    : root.expanded ? theme.accentBorder
                    : (headerMouse.containsMouse ? theme.borderStrong : theme.borderSubtle)

        RowLayout {
            anchors.fill: parent
            anchors.leftMargin: Style.padCard
            anchors.rightMargin: Style.padCard
            spacing: Style.gapMd

            Text {
                text: root.expanded ? "▾" : "▸"
                color: theme.accentText
                font.family: Style.fontMono
                font.pixelSize: Style.fontSmall
            }

            Text {
                text: root.title
                color: theme.textPrimary
                font.family: Style.fontSans
                font.pixelSize: Style.fontBody
                font.weight: Font.Medium
            }

            Text {
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                horizontalAlignment: Text.AlignRight
                elide: Text.ElideRight
                text: root.summary
                color: theme.textMuted
                font.family: Style.fontMono
                font.pixelSize: Style.fontSmall
            }
        }

        MouseArea {
            id: headerMouse
            objectName: "collapsibleHeader"
            anchors.fill: parent
            hoverEnabled: true
            cursorShape: Qt.PointingHandCursor
            onClicked: root.toggle()
        }
    }

    ColumnLayout {
        id: body
        Layout.fillWidth: true
        spacing: Style.gapMd
        visible: root.expanded
    }

    Keys.onReturnPressed: function (event) {
        root.toggle()
        event.accepted = true
    }
    Keys.onSpacePressed: function (event) {
        root.toggle()
        event.accepted = true
    }
}
