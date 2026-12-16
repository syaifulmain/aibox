import QtQuick

// Monochrome copy glyph: two overlapping sheets.
Item {
    id: copyIcon
    property color color: theme.textPrimary
    implicitWidth: 14
    implicitHeight: 14

    Rectangle {
        x: 1
        y: 4
        width: 9
        height: 9
        radius: 1
        color: "transparent"
        border.width: 1
        border.color: copyIcon.color
    }

    Rectangle {
        x: 4
        y: 1
        width: 9
        height: 9
        radius: 1
        color: theme.surfaceInput
        border.width: 1
        border.color: copyIcon.color
    }
}
