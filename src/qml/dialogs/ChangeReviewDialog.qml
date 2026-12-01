import QtQuick
import QtQuick.Layouts
import QtQuick.Controls
import "../components"

ModalDialog {
    id: changeReviewDialogRoot
    property QtObject app: null
    readonly property var env: backend.selectedEnvironment
    readonly property var diffSummary: backend.diffSummary
    open: app.changeReviewVisible
    size: "lg"
    cardHeight: Math.min(parent.height - Style.modalGutter, Style.modalHeightDiff)
    onDismissed: app.changeReviewVisible = false

    ModalHeader {
        title: qsTr("Workspace Change Review — %1").arg(changeReviewDialogRoot.env.name || "")
        onClosed: app.changeReviewVisible = false

        ActionButton {
            label: app.diffEditExcludes ? qsTr("Hide Excludes") : qsTr("Excludes")
            onClicked: app.diffEditExcludes = !app.diffEditExcludes
        }
        ActionButton {
            label: qsTr("Refresh")
            disabled: backend.diffLoading || app.diffSnapshotName.length === 0
            onClicked: backend.loadWorkspaceDiff(changeReviewDialogRoot.env.name || "", app.diffSnapshotName)
        }
    }

    // Snapshot selector strip
    RowLayout {
        Layout.fillWidth: true
        spacing: Style.gapMd

        Text {
            text: qsTr("Snapshot:")
            color: theme.textMuted
            font.family: Style.fontSans
            font.pixelSize: Style.fontBody
        }

        ScrollView {
            Layout.fillWidth: true
            Layout.preferredHeight: Style.rowHeight
            clip: true
            ScrollBar.horizontal.policy: ScrollBar.AlwaysOff
            ScrollBar.vertical.policy: ScrollBar.AlwaysOff

            RowLayout {
                spacing: Style.gapSm
                Repeater {
                    model: changeReviewDialogRoot.env.workspaceSnapshots || []
                    delegate: ActionButton {
                        required property string modelData
                        compact: true
                        label: modelData
                        variant: app.diffSnapshotName === modelData ? "accent" : ""
                        onClicked: {
                            app.diffSnapshotName = modelData
                            app.diffSelectedPath = ""
                            app.diffSelectedStatus = ""
                            app.diffSelectedType = ""
                            app.diffActionError = ""
                            backend.loadWorkspaceDiff(changeReviewDialogRoot.env.name || "", modelData)
                        }
                    }
                }
            }
        }
    }

    // Optional exclude-pattern editor
    RowLayout {
        Layout.fillWidth: true
        visible: app.diffEditExcludes
        spacing: Style.gap

        FlatInput {
            id: diffExcludesInput
            Layout.fillWidth: true
            text: app.diffExcludesDraft
            placeholder: qsTr("Comma-separated excludes (e.g. .git/, node_modules/, build/)")
            onTextChanged: app.diffExcludesDraft = text
        }

        ActionButton {
            label: qsTr("Save Excludes")
            variant: "accent"
            onClicked: {
                const err = backend.saveDiffExcludes(diffExcludesInput.text)
                if (err.length > 0) {
                    app.diffActionError = err
                } else {
                    app.diffActionError = ""
                    app.diffEditExcludes = false
                    if (app.diffSnapshotName.length > 0)
                        backend.loadWorkspaceDiff(changeReviewDialogRoot.env.name || "", app.diffSnapshotName)
                }
            }
        }
    }

    // Summary bar
    RowLayout {
        Layout.fillWidth: true
        spacing: Style.padCard

        Text {
            visible: app.diffSnapshotName.length === 0
            text: qsTr("No workspace Btrfs snapshots exist for this environment yet.")
            color: theme.textMuted
            font.family: Style.fontSans
            font.pixelSize: Style.fontBody
        }
        Text {
            visible: app.diffSnapshotName.length > 0 && backend.diffLoading
            text: qsTr("Scanning workspace changes against '%1'...").arg(app.diffSnapshotName)
            color: theme.accentText
            font.family: Style.fontSans
            font.pixelSize: Style.fontBody
        }
        Text {
            visible: app.diffSnapshotName.length > 0 && !backend.diffLoading && !(changeReviewDialogRoot.diffSummary.error && changeReviewDialogRoot.diffSummary.error.length > 0)
            text: qsTr("+%1 Added   ~%2 Modified   -%3 Deleted   (%4 total)")
                  .arg(changeReviewDialogRoot.diffSummary.addedCount || 0)
                  .arg(changeReviewDialogRoot.diffSummary.modifiedCount || 0)
                  .arg(changeReviewDialogRoot.diffSummary.deletedCount || 0)
                  .arg(changeReviewDialogRoot.diffSummary.totalCount || 0)
            color: theme.textPrimary
            font.family: Style.fontMono
            font.pixelSize: Style.fontBody
        }

        TagBadge {
            visible: app.diffSnapshotName.length > 0 && (changeReviewDialogRoot.diffSummary.truncated || false)
            text: qsTr("RESULTS TRUNCATED (5000 MAX)")
            tone: "warning"
            fillColor: theme.surfaceInput
            badgeHeight: Style.badgeHeight
            badgeRadius: Style.radiusSm
            textSize: Style.fontCaption
            horizontalPadding: Style.padCard
        }

        Item { Layout.fillWidth: true }
    }

    Text {
        Layout.fillWidth: true
        visible: app.diffActionError.length > 0
                 || (app.diffSnapshotName.length > 0 && changeReviewDialogRoot.diffSummary.error && changeReviewDialogRoot.diffSummary.error.length > 0)
        text: app.diffActionError.length > 0
              ? app.diffActionError
              : (app.diffSnapshotName.length > 0 ? (changeReviewDialogRoot.diffSummary.error || "") : "")
        color: theme.dangerText
        font.family: Style.fontSans
        font.pixelSize: Style.fontBody
        wrapMode: Text.WordWrap
    }

    // Split view: file list (left) + unified diff (right)
    RowLayout {
        Layout.fillWidth: true
        Layout.fillHeight: true
        spacing: Style.padCard

        // Left pane: changed files
        Rectangle {
            Layout.preferredWidth: 370
            Layout.fillHeight: true
            radius: Math.min(Style.radiusMd, theme.radius)
            color: theme.surfaceInput
            border.width: Style.hairline
            border.color: theme.borderSubtle

            Text {
                anchors.centerIn: parent
                visible: !backend.diffLoading && diffListView.count === 0 && app.diffSnapshotName.length > 0
                text: qsTr("No workspace changes since '%1'.").arg(app.diffSnapshotName)
                color: theme.textMuted
                font.family: Style.fontSans
                font.pixelSize: Style.fontBody
            }

            ListView {
                id: diffListView
                anchors.fill: parent
                anchors.margins: Style.gapMd
                clip: true
                reuseItems: true
                spacing: Style.gapSm
                model: app.diffSnapshotName.length > 0 ? backend.diffEntries : []

                delegate: Rectangle {
                    required property var modelData
                    readonly property bool isSelected: app.diffSelectedPath === (modelData.path || "")
                    width: diffListView.width
                    height: Style.controlHeightCompact
                    radius: Math.min(Style.radiusSm, theme.radius)
                    color: isSelected ? theme.surfaceSelected : "transparent"
                    border.width: isSelected ? Style.hairline : 0
                    border.color: theme.accentBorder

                    RowLayout {
                        anchors.fill: parent
                        anchors.leftMargin: Style.gapMd
                        anchors.rightMargin: Style.gapMd
                        spacing: Style.gapMd

                        Text {
                            text: modelData.status === "added" ? "+" : (modelData.status === "deleted" ? "-" : "~")
                            color: modelData.status === "added" ? theme.successText : (modelData.status === "deleted" ? theme.dangerText : theme.warningText)
                            font.family: Style.fontMono
                            font.pixelSize: Style.fontBody
                            font.weight: Font.Bold
                        }

                        Text {
                            Layout.fillWidth: true
                            elide: Text.ElideLeft
                            text: modelData.path || ""
                            color: theme.textPrimary
                            font.family: Style.fontMono
                            font.pixelSize: Style.fontSmall
                        }

                        Text {
                            text: modelData.sizeText || ""
                            color: theme.textMuted
                            font.family: Style.fontMono
                            font.pixelSize: Style.fontCaption
                        }
                    }

                    MouseArea {
                        anchors.fill: parent
                        cursorShape: Qt.PointingHandCursor
                        onClicked: {
                            app.diffSelectedPath = modelData.path || ""
                            app.diffSelectedStatus = modelData.status || ""
                            app.diffSelectedType = modelData.type || ""
                            app.diffActionError = ""
                            backend.loadFileDiff(changeReviewDialogRoot.env.name || "", app.diffSnapshotName, app.diffSelectedPath, app.diffSelectedStatus)
                        }
                    }
                }
            }
        }

        // Right pane: unified diff & single-file restore
        Rectangle {
            Layout.fillWidth: true
            Layout.fillHeight: true
            radius: Math.min(Style.radiusMd, theme.radius)
            color: theme.surfaceInput
            border.width: Style.hairline
            border.color: theme.borderSubtle

            ColumnLayout {
                anchors.fill: parent
                anchors.margins: Style.gap
                spacing: Style.gapMd

                RowLayout {
                    Layout.fillWidth: true
                    spacing: Style.gap

                    Text {
                        Layout.fillWidth: true
                        elide: Text.ElideMiddle
                        text: app.diffSnapshotName.length > 0 && backend.selectedDiffInfo.length > 0
                              ? backend.selectedDiffInfo
                              : qsTr("Select a changed file to inspect its unified diff.")
                        color: app.diffSnapshotName.length > 0 && backend.selectedDiffInfo.length > 0 ? theme.textPrimary : theme.textMuted
                        font.family: Style.fontMono
                        font.pixelSize: Style.fontSmall
                    }

                    ActionButton {
                        compact: true
                        visible: app.diffSelectedPath.length > 0 && app.diffSelectedType !== "dir" && (app.diffSelectedStatus === "modified" || app.diffSelectedStatus === "deleted")
                        label: qsTr("Restore this file")
                        variant: "accent"
                        onClicked: {
                            const err = backend.restoreSingleFile(changeReviewDialogRoot.env.name || "", app.diffSnapshotName, app.diffSelectedPath)
                            if (err.length > 0) {
                                app.diffActionError = err
                            } else {
                                app.diffActionError = ""
                                app.diffSelectedPath = ""
                                app.diffSelectedStatus = ""
                                app.diffSelectedType = ""
                            }
                        }
                    }
                }

                Rectangle {
                    Layout.fillWidth: true
                    Layout.preferredHeight: Style.hairline
                    Layout.maximumHeight: Style.hairline
                    color: theme.borderSubtle
                }

                ScrollView {
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    clip: true
                    ScrollBar.horizontal.policy: ScrollBar.AlwaysOff
                    ScrollBar.vertical.policy: ScrollBar.AlwaysOff

                    TextArea {
                        readOnly: true
                        selectByMouse: true
                        wrapMode: TextEdit.NoWrap
                        text: app.diffSnapshotName.length > 0 && backend.selectedDiffText.length > 0
                              ? backend.selectedDiffText
                              : (app.diffSnapshotName.length > 0 && backend.selectedDiffInfo.length > 0 && app.diffSelectedPath.length > 0
                                 ? backend.selectedDiffInfo
                                 : "")
                        color: app.diffSnapshotName.length > 0 && backend.selectedDiffText.length > 0 ? theme.textPrimary : theme.textMuted
                        font.family: Style.fontMono
                        font.pixelSize: Style.fontSmall
                        background: null
                    }
                }
            }
        }
    }
}
