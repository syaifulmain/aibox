import QtQuick
import QtQuick.Layouts
import QtQuick.Controls
import "../components"

ModalDialog {
    id: historyOverlay
    property QtObject app: null
    open: app.historyVisible
    zOrder: 85
    clipCard: true
    size: "lg"
    cardHeight: Math.min(parent.height - Style.modalGutter, Style.modalHeightCompact)
    contentSpacing: Style.padCard
    onDismissed: app.historyVisible = false

    Connections {
        target: backend
        function onRecordedSessionsChanged() {
            const list = backend.recordedSessions || []
            if (list.length === 0) {
                if (app.selectedSessionId.length > 0)
                    app.selectRecordedSession(null)
                return
            }
            let found = false
            for (let i = 0; i < list.length; ++i) {
                if ((list[i].id || "") === app.selectedSessionId) {
                    found = true
                    break
                }
            }
            if (!found)
                app.selectRecordedSession(list[0])
        }
    }

    ModalHeader {
        title: qsTr("History")
        subtitle: qsTr("Operation logs and recorded terminal sessions")
        onClosed: app.historyVisible = false

        // Segmented switcher: Tasks / Sessions
        SegmentedTabs {
            Layout.alignment: Qt.AlignVCenter
            tabs: [
                { label: qsTr("Tasks (%1)").arg(historyListView.count), value: 0 },
                { label: qsTr("Sessions (%1)").arg(sessionsListView.count), value: 1 }
            ]
            currentValue: app.historyTab
            textSize: Style.fontSmall
            itemPadding: Style.padCard
            onSelected: function (value) {
                app.historyTab = value
                if (value === 1) {
                    backend.refreshRecordedSessions()
                    if (app.selectedSessionId.length === 0 && backend.recordedSessions.length > 0)
                        app.selectRecordedSession(backend.recordedSessions[0])
                }
            }
        }
    }

    // Tasks tab
    RowLayout {
        visible: app.historyTab === 0
        Layout.fillWidth: true
        Layout.fillHeight: true
        spacing: Style.padCard

        // Left pane: history entries
        Rectangle {
            Layout.preferredWidth: 360
            Layout.fillHeight: true
            radius: Math.min(Style.radiusMd, theme.radius)
            color: theme.surfaceInput
            border.width: Style.hairline
            border.color: theme.borderSubtle

            Text {
                anchors.centerIn: parent
                visible: historyListView.count === 0
                text: qsTr("No recorded operations yet.")
                color: theme.textMuted
                font.family: Style.fontSans
                font.pixelSize: Style.fontBody
            }

            ListView {
                id: historyListView
                objectName: "historyTaskList"
                anchors.fill: parent
                anchors.margins: Style.gapMd
                clip: true
                reuseItems: true
                spacing: Style.gapSm
                model: backend.operationHistory

                delegate: Rectangle {
                    id: historyItem
                    required property var modelData
                    readonly property bool selected: app.selectedHistoryId === (modelData.id || "")
                    readonly property string statusText: modelData.status === "failed"
                                                         ? qsTr("FAILED")
                                                         : (modelData.status === "cancelled"
                                                            ? qsTr("CANCELLED")
                                                            : (modelData.status === "warning" ? qsTr("WARN") : qsTr("OK")))
                    readonly property string statusTone: modelData.status === "failed"
                                                         ? "danger"
                                                         : ((modelData.status === "cancelled" || modelData.status === "warning") ? "warning" : "success")
                    readonly property color statusBorder: modelData.status === "failed"
                                                          ? theme.dangerBorder
                                                          : ((modelData.status === "cancelled" || modelData.status === "warning") ? theme.warningBorder : theme.successBorder)
                    readonly property string durationText: modelData.durationMs !== undefined
                                                           ? (modelData.durationMs >= 1000
                                                              ? (Math.round(modelData.durationMs / 100) / 10) + "s"
                                                              : modelData.durationMs + "ms")
                                                           : ""
                    readonly property string timestampText: modelData.timestamp || (modelData.startedAt || "").replace("T", " ")
                    width: historyListView.width
                    height: histItemCol.implicitHeight + Style.padSection
                    radius: Math.min(Style.radiusMd, theme.radius)
                    color: selected ? theme.surfaceSelected : theme.surfaceInput
                    border.width: Style.hairline
                    border.color: selected ? theme.accentBorder : theme.borderSubtle

                    activeFocusOnTab: true
                    Accessible.role: Accessible.ListItem
                    Accessible.name: historyItem.modelData.description || historyItem.modelData.envName || ""
                    Accessible.description: historyItem.statusText
                    Accessible.selected: selected

                    function selectHistory() {
                        historyOverlay.app.selectedHistoryId = historyItem.modelData.id || ""
                        historyOverlay.app.selectedHistoryLog =
                                backend.readOperationLog(historyOverlay.app.selectedHistoryId)
                    }

                    ColumnLayout {
                        id: histItemCol
                        anchors.fill: parent
                        anchors.margins: Style.gapMd
                        spacing: Style.gapSm

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: Style.gapSm

                            TagBadge {
                                text: historyItem.statusText
                                tone: historyItem.statusTone
                                borderColor: historyItem.statusBorder
                                textWeight: Font.Medium
                            }

                            TagBadge {
                                visible: (modelData.reason || "") === "idle"
                                text: qsTr("IDLE")
                                tone: "warning"
                                textWeight: Font.Medium
                            }

                            Text {
                                Layout.fillWidth: true
                                elide: Text.ElideRight
                                text: modelData.envName || ""
                                color: theme.textMuted
                                font.family: Style.fontMono
                                font.pixelSize: Style.fontCaption
                            }

                            Text {
                                text: historyItem.durationText
                                color: theme.textMuted
                                font.family: Style.fontMono
                                font.pixelSize: Style.fontCaption
                            }
                        }

                        Text {
                            Layout.fillWidth: true
                            elide: Text.ElideRight
                            text: modelData.description || ""
                            color: theme.textPrimary
                            font.family: Style.fontSans
                            font.pixelSize: Style.fontBody
                        }

                        Text {
                            Layout.fillWidth: true
                            elide: Text.ElideRight
                            text: historyItem.timestampText
                            color: theme.textMuted
                            font.family: Style.fontMono
                            font.pixelSize: Style.fontCaption
                        }
                    }

                    MouseArea {
                        anchors.fill: parent
                        cursorShape: Qt.PointingHandCursor
                        onClicked: historyItem.selectHistory()
                    }

                    Keys.onReturnPressed: function (event) {
                        historyItem.selectHistory()
                        event.accepted = true
                    }
                }
            }
        }

        // Right pane: full task log
        Rectangle {
            Layout.fillWidth: true
            Layout.fillHeight: true
            radius: Math.min(Style.radiusMd, theme.radius)
            color: theme.surfaceInput
            border.width: Style.hairline
            border.color: theme.borderSubtle

            ScrollView {
                anchors.fill: parent
                anchors.margins: Style.gap
                clip: true
                ScrollBar.horizontal.policy: ScrollBar.AlwaysOff
                ScrollBar.vertical.policy: ScrollBar.AlwaysOff

                TextArea {
                    objectName: "historyLogText"
                    readOnly: true
                    selectByMouse: true
                    wrapMode: TextEdit.WrapAnywhere
                    text: app.selectedHistoryLog.length > 0
                          ? app.selectedHistoryLog
                          : qsTr("Select an operation to inspect its log output.")
                    color: app.selectedHistoryLog.length > 0 ? theme.textPrimary : theme.textMuted
                    font.family: Style.fontMono
                    font.pixelSize: Style.fontSmall
                    background: null
                }
            }
        }
    }

    // Sessions tab
    RowLayout {
        visible: app.historyTab === 1
        Layout.fillWidth: true
        Layout.fillHeight: true
        spacing: Style.padCard

        Rectangle {
            Layout.preferredWidth: 340
            Layout.fillHeight: true
            radius: Math.min(Style.radiusMd, theme.radius)
            color: theme.surfaceInput
            border.width: Style.hairline
            border.color: theme.borderSubtle

            Text {
                anchors.centerIn: parent
                width: parent.width - Style.padModal
                horizontalAlignment: Text.AlignHCenter
                wrapMode: Text.WordWrap
                visible: sessionsListView.count === 0
                text: qsTr("No recorded interactive sessions yet. Enable Session Recording in Settings -> Safety or per environment.")
                color: theme.textMuted
                font.family: Style.fontSans
                font.pixelSize: Style.fontBody
            }

            ListView {
                id: sessionsListView
                objectName: "historySessionList"
                anchors.fill: parent
                anchors.margins: Style.gapMd
                clip: true
                reuseItems: true
                spacing: Style.gapSm
                model: backend.recordedSessions

                delegate: Rectangle {
                    id: sessionItem
                    required property var modelData
                    readonly property bool selected: app.selectedSessionId === (modelData.id || "")
                    width: sessionsListView.width
                    height: sessItemCol.implicitHeight + Style.padSection
                    radius: Math.min(Style.radiusMd, theme.radius)
                    color: selected ? theme.surfaceSelected : theme.surfaceInput
                    border.width: Style.hairline
                    border.color: selected ? theme.accentBorder : theme.borderSubtle

                    ColumnLayout {
                        id: sessItemCol
                        anchors.fill: parent
                        anchors.margins: Style.gapMd
                        spacing: Style.gapSm

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: Style.gapSm

                            Text {
                                text: modelData.envName || ""
                                color: theme.textPrimary
                                font.family: Style.fontMono
                                font.pixelSize: Style.fontBody
                                font.weight: Font.Medium
                                elide: Text.ElideRight
                                Layout.fillWidth: true
                            }

                            Text {
                                text: modelData.sizeDisplay || ""
                                color: theme.textMuted
                                font.family: Style.fontMono
                                font.pixelSize: Style.fontCaption
                            }

                            Rectangle {
                                height: Style.badgeHeight
                                width: Style.badgeHeight
                                radius: Math.min(Style.radiusSm, theme.radius)
                                color: delSessMouse.containsMouse ? theme.dangerSurface : theme.surfaceInput
                                border.width: Style.hairline
                                border.color: delSessMouse.containsMouse ? theme.dangerBorder : theme.borderSubtle

                                Text {
                                    anchors.centerIn: parent
                                    text: "x"
                                    color: delSessMouse.containsMouse ? theme.dangerText : theme.textMuted
                                    font.family: Style.fontMono
                                    font.pixelSize: Style.fontCaption
                                }

                                MouseArea {
                                    id: delSessMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    onClicked: {
                                        const wasSelected = (app.selectedSessionId === (modelData.id || ""))
                                        backend.deleteRecordedSession(modelData.logPath || "", modelData.timingPath || "")
                                        if (wasSelected)
                                            app.selectRecordedSession(null)
                                    }
                                }
                            }
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: Style.gapSm

                            Text {
                                Layout.fillWidth: true
                                elide: Text.ElideRight
                                text: modelData.timestamp || ""
                                color: theme.textMuted
                                font.family: Style.fontMono
                                font.pixelSize: Style.fontCaption
                            }

                            Text {
                                visible: modelData.hasTiming || false
                                text: qsTr("TIMED")
                                color: theme.accentText
                                font.family: Style.fontMono
                                font.pixelSize: Style.fontCaption
                            }
                        }
                    }

                    MouseArea {
                        anchors.fill: parent
                        z: -1
                        cursorShape: Qt.PointingHandCursor
                        onClicked: app.selectRecordedSession(modelData)
                    }
                }
            }
        }

        Rectangle {
            Layout.fillWidth: true
            Layout.fillHeight: true
            radius: Math.min(Style.radiusMd, theme.radius)
            color: theme.surfaceInput
            border.width: Style.hairline
            border.color: theme.borderSubtle

            ScrollView {
                anchors.fill: parent
                anchors.margins: Style.gap
                clip: true
                ScrollBar.horizontal.policy: ScrollBar.AlwaysOff
                ScrollBar.vertical.policy: ScrollBar.AlwaysOff

                TextArea {
                    readOnly: true
                    selectByMouse: true
                    wrapMode: TextEdit.WrapAnywhere
                    text: app.selectedSessionText.length > 0
                          ? app.selectedSessionText
                          : qsTr("Select a recorded session to view ANSI-stripped terminal output (200 KB cap).")
                    color: app.selectedSessionText.length > 0 ? theme.textPrimary : theme.textMuted
                    font.family: Style.fontMono
                    font.pixelSize: Style.fontSmall
                    background: null
                }
            }
        }
    }

    DialogFooter {
        ActionButton {
            objectName: "historyClearButton"
            visible: app.historyTab === 0
            label: qsTr("Clear")
            variant: "danger"
            disabled: historyListView.count === 0
            onClicked: {
                backend.clearOperationHistory()
                app.selectedHistoryId = ""
                app.selectedHistoryLog = ""
            }
        }

        ActionButton {
            objectName: "historyReplayButton"
            visible: app.historyTab === 1
            label: qsTr("Replay")
            variant: "primary"
            disabled: !app.selectedSessionHasTiming
            onClicked: backend.replayRecordedSession(app.selectedSessionLogPath, app.selectedSessionTimingPath)
        }
    }
}
