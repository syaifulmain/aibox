import QtQuick
import QtQuick.Layouts

// Fenced/indented code block with a language label and a copy action.
Rectangle {
    id: root
    property string language: ""
    property string code: ""
    property bool copied: false

    Layout.fillWidth: true
    width: parent ? parent.width : 0
    implicitHeight: codeLayout.implicitHeight + Style.padCard + Style.padCard
    radius: Math.min(Style.radiusMd, theme.radius)
    color: theme.surfaceInput
    border.width: Style.hairline
    border.color: theme.borderSubtle

    ColumnLayout {
        id: codeLayout
        anchors.fill: parent
        anchors.margins: Style.padCard
        spacing: Style.gapSm

        RowLayout {
            Layout.fillWidth: true
            spacing: Style.gap

            Text {
                visible: root.language.length > 0
                text: root.language
                color: theme.textMuted
                font.family: Style.fontMono
                font.pixelSize: Style.fontCaption
            }

            Item { Layout.fillWidth: true }

            Text {
                visible: root.copied
                text: qsTr("Copied")
                color: theme.successText
                font.family: Style.fontSans
                font.pixelSize: Style.fontCaption
            }

            ActionButton {
                objectName: "readmeCodeCopyButton"
                copyIcon: true
                compact: true
                minWidth: Style.controlHeightCompact
                accessibleName: qsTr("Copy code")
                onClicked: {
                    if (backend.copyText(root.code, "")) {
                        root.copied = true
                        copiedTimer.restart()
                    }
                }
            }
        }

        TextEdit {
            Layout.fillWidth: true
            Layout.preferredHeight: contentHeight
            text: root.code
            readOnly: true
            selectByMouse: true
            activeFocusOnPress: true
            persistentSelection: true
            cursorVisible: false
            color: theme.textPrimary
            selectionColor: theme.selection
            selectedTextColor: theme.selectionText
            font.family: Style.fontMono
            font.pixelSize: Style.fontSmall
            textFormat: TextEdit.PlainText
            wrapMode: TextEdit.WrapAnywhere
        }
    }

    Timer {
        id: copiedTimer
        interval: Style.configNoticeDurationMs
        onTriggered: root.copied = false
    }
}
