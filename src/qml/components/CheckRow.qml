import QtQuick
import QtQuick.Layouts

// Full-width checkbox row used by the safety settings.
Rectangle {
    id: root
    property bool checked: false
    property bool disabled: false
    property int rowHeight: Style.rowHeight
    property string text: ""
    property string description: ""
    property bool danger: false
    property string accessibleDescription: ""
    signal toggled()

    readonly property bool isHovered: rowMouse.containsMouse && !root.disabled

    activeFocusOnTab: !root.disabled || root.activeFocus
    Accessible.role: Accessible.CheckBox
    Accessible.name: root.text
    Accessible.description: root.accessibleDescription
    Accessible.checked: root.checked

    Layout.fillWidth: true
    implicitHeight: Math.max(root.rowHeight, checkCol.implicitHeight + Style.padCard)
    Layout.preferredHeight: implicitHeight
    radius: Math.min(Style.radiusMd, theme.radius)
    opacity: root.disabled ? Style.opacityDisabled : 1.0
    color: isHovered ? theme.surfaceRaised : theme.surfaceCard
    border.width: Style.hairline
    border.color: root.activeFocus ? theme.borderFocus
                : checked ? (root.danger ? theme.dangerBorder : theme.accentBorder)
                : (isHovered ? theme.borderStrong : theme.borderSubtle)

    RowLayout {
        anchors.fill: parent
        anchors.leftMargin: Style.padCard
        anchors.rightMargin: Style.padCard
        spacing: Style.gapMd

        Rectangle {
            implicitWidth: Style.padSection
            implicitHeight: Style.padSection
            Layout.preferredWidth: implicitWidth
            Layout.preferredHeight: implicitHeight
            Layout.maximumWidth: implicitWidth
            Layout.maximumHeight: implicitHeight
            radius: Math.min(Style.radiusSm, theme.radius)
            color: root.checked ? (root.danger ? theme.danger : theme.accent) : "transparent"
            border.width: Style.hairline
            border.color: root.checked ? (root.danger ? theme.danger : theme.accent) : theme.borderStrong

            Text {
                anchors.centerIn: parent
                visible: root.checked
                text: "✓"
                color: root.danger ? theme.onDanger : theme.textOnAccent
                font.family: Style.fontMono
                font.pixelSize: Style.fontSmall
            }
        }

        ColumnLayout {
            id: checkCol
            Layout.fillWidth: true
            spacing: Style.gapXs

            Text {
                Layout.fillWidth: true
                wrapMode: Text.WordWrap
                text: root.text
                color: root.disabled ? theme.textDisabled : theme.textPrimary
                font.family: Style.fontSans
                font.pixelSize: Style.fontBody
            }

            Text {
                visible: root.description.length > 0
                Layout.fillWidth: true
                wrapMode: Text.WordWrap
                text: root.description
                color: theme.textMuted
                font.family: Style.fontSans
                font.pixelSize: Style.fontCaption
            }
        }
    }

    MouseArea {
        id: rowMouse
        anchors.fill: parent
        hoverEnabled: !root.disabled
        enabled: !root.disabled
        cursorShape: root.disabled ? Qt.ForbiddenCursor : Qt.PointingHandCursor
        onClicked: root.toggled()
    }

    Keys.onReturnPressed: function (event) {
        if (root.disabled)
            return
        root.toggled()
        event.accepted = true
    }
    Keys.onSpacePressed: function (event) {
        if (root.disabled)
            return
        root.toggled()
        event.accepted = true
    }
}
