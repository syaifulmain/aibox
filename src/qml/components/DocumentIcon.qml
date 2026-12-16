import QtQuick

// Monochrome document glyph used by the workspace README button.
Item {
    id: documentIcon
    property color color: theme.textPrimary
    implicitWidth: 14
    implicitHeight: 14

    Rectangle {
        x: 2
        y: 1
        width: 10
        height: 12
        radius: 1
        color: "transparent"
        border.width: 1
        border.color: documentIcon.color
    }

    Rectangle { x: 4; y: 4; width: 6; height: 1; color: documentIcon.color }
    Rectangle { x: 4; y: 7; width: 6; height: 1; color: documentIcon.color }
    Rectangle { x: 4; y: 10; width: 4; height: 1; color: documentIcon.color }
}
