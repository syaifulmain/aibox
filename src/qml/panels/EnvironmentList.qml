import QtQuick
import QtQuick.Layouts
import QtQuick.Controls
import "../components"

// Left pane of the Environments tab: the environment list, pool summary and
// the stale-report entry point.
Rectangle {
    id: listRoot
    property QtObject app: null

    color: theme.surfaceInput
    radius: theme.radius
    border.width: Style.hairline
    border.color: theme.borderSubtle

    Behavior on color {
        enabled: !theme.reduceMotion
        ColorAnimation { duration: theme.reduceMotion ? 0 : Style.animationNormalMs }
    }

    ListModel {
        id: envListModel
    }

    function syncEnvModel() {
        const envs = backend.environments || []
        const sharedLen = Math.min(envListModel.count, envs.length)
        for (let i = 0; i < sharedLen; ++i) {
            const e = envs[i] || {}
            const diskQuotaBytes = e.diskQuotaBytes || 0
            const diskRatio = diskQuotaBytes > 0 ? (e.diskUsageBytes || 0) / diskQuotaBytes : 0
            const usageSummary = listRoot.app
                                 ? listRoot.app.formatSizePair(e.diskUsage, e.diskLimit)
                                   + "  ·  "
                                   + listRoot.app.formatSizePair(e.memoryUsage, e.memoryLimit)
                                 : ""
            const netMode = e.networkMode || "online"
            const ipv4 = e.ipv4 || ""
            const networkLabel = netMode === "offline"
                                 ? qsTr("NET OFF")
                                 : (netMode === "allowlist"
                                    ? qsTr("ACL") + " · " + ipv4
                                    : ipv4)
            const cur = envListModel.get(i)
            const nextName = e.name || ""
            const nextStatus = e.status || ""
            const nextRunning = e.running || false
            const nextTemplate = e.isTemplate || false
            const nextBoot = e.bootAutostart || false
            if (cur.name !== nextName) envListModel.setProperty(i, "name", nextName)
            if (cur.status !== nextStatus) envListModel.setProperty(i, "status", nextStatus)
            if (cur.running !== nextRunning) envListModel.setProperty(i, "running", nextRunning)
            if (cur.isTemplate !== nextTemplate) envListModel.setProperty(i, "isTemplate", nextTemplate)
            if (cur.bootAutostart !== nextBoot) envListModel.setProperty(i, "bootAutostart", nextBoot)
            if (cur.networkMode !== netMode) envListModel.setProperty(i, "networkMode", netMode)
            if (cur.diskRatio !== diskRatio) envListModel.setProperty(i, "diskRatio", diskRatio)
            if (cur.usageSummary !== usageSummary) envListModel.setProperty(i, "usageSummary", usageSummary)
            if (cur.networkLabel !== networkLabel) envListModel.setProperty(i, "networkLabel", networkLabel)
        }
        while (envListModel.count > envs.length)
            envListModel.remove(envListModel.count - 1)
        for (let i = sharedLen; i < envs.length; ++i) {
            const e = envs[i] || {}
            const diskQuotaBytes = e.diskQuotaBytes || 0
            const diskRatio = diskQuotaBytes > 0 ? (e.diskUsageBytes || 0) / diskQuotaBytes : 0
            const usageSummary = listRoot.app
                                 ? listRoot.app.formatSizePair(e.diskUsage, e.diskLimit)
                                   + "  ·  "
                                   + listRoot.app.formatSizePair(e.memoryUsage, e.memoryLimit)
                                 : ""
            const netMode = e.networkMode || "online"
            const ipv4 = e.ipv4 || ""
            const networkLabel = netMode === "offline"
                                 ? qsTr("NET OFF")
                                 : (netMode === "allowlist"
                                    ? qsTr("ACL") + " · " + ipv4
                                    : ipv4)
            envListModel.append({
                name: e.name || "",
                status: e.status || "",
                running: e.running || false,
                isTemplate: e.isTemplate || false,
                bootAutostart: e.bootAutostart || false,
                networkMode: netMode,
                diskRatio: diskRatio,
                usageSummary: usageSummary,
                networkLabel: networkLabel
            })
        }
    }

    Connections {
        target: backend
        function onEnvironmentsChanged() { listRoot.syncEnvModel() }
    }
    Component.onCompleted: listRoot.syncEnvModel()

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: Style.padCard
        spacing: Style.gap

        SectionHeader {
            title: qsTr("Environments")
        }

        ListView {
            id: envListView
            objectName: "environmentList"
            Layout.fillWidth: true
            Layout.fillHeight: true
            clip: true
            reuseItems: true
            spacing: Style.gap
            model: envListModel

            delegate: Item {
                id: envRow
                objectName: "environmentRow"
                required property int index
                required property string name
                required property string status
                required property bool running
                required property bool isTemplate
                required property bool bootAutostart
                required property string networkMode
                required property real diskRatio
                required property string usageSummary
                required property string networkLabel
                width: envListView.width
                height: Style.listRowHeight

                readonly property bool selected: backend.selectedIndex === envRow.index

                activeFocusOnTab: true
                Accessible.role: Accessible.ListItem
                Accessible.name: envRow.name + " — " + envRow.status
                Accessible.description: envRow.usageSummary
                Accessible.selected: envRow.selected

                Rectangle {
                    anchors.fill: parent
                    radius: Math.min(Style.radiusMd, theme.radius)
                    color: envRow.selected
                           ? theme.surfaceSelected
                           : (envRowMouse.containsMouse ? theme.surfaceRaised : theme.surfaceInput)
                    border.width: Style.hairline
                    border.color: envRow.selected
                                  ? theme.accentBorder
                                  : (envRowMouse.containsMouse ? theme.borderStrong : theme.borderSubtle)

                    ColumnLayout {
                        anchors.fill: parent
                        anchors.margins: Style.padCard
                        spacing: Style.gapMd

                        // State dot, name, badges
                        RowLayout {
                            Layout.fillWidth: true
                            spacing: Style.gapMd

                            Rectangle {
                                width: Style.gapMd
                                height: Style.gapMd
                                radius: width / 2
                                color: envRow.running ? theme.success : theme.textMuted
                            }

                            Text {
                                Layout.fillWidth: true
                                elide: Text.ElideRight
                                text: envRow.name
                                color: theme.textPrimary
                                font.family: Style.fontMono
                                font.pixelSize: Style.fontBody
                                font.weight: Font.Medium
                            }

                            TagBadge {
                                visible: envRow.isTemplate
                                text: qsTr("TEMPLATE")
                                tone: "accent"
                            }

                            TagBadge {
                                visible: envRow.bootAutostart && !envRow.isTemplate
                                text: qsTr("BOOT")
                                tone: "accent"
                            }

                            TagBadge {
                                text: envRow.status
                                tone: envRow.running ? "success" : "neutral"
                            }
                        }

                        // Disk and memory usage, network endpoint
                        RowLayout {
                            Layout.fillWidth: true
                            spacing: Style.gap

                            Text {
                                text: envRow.usageSummary
                                color: envRow.diskRatio >= 0.9 ? theme.dangerText
                                     : (envRow.diskRatio >= 0.75 ? theme.warningText : theme.textMuted)
                                font.family: Style.fontMono
                                font.pixelSize: Style.fontCaption
                                Layout.alignment: Qt.AlignVCenter
                            }

                            Text {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                horizontalAlignment: Text.AlignRight
                                elide: Text.ElideRight
                                text: envRow.networkLabel
                                color: envRow.networkMode === "offline" ? theme.dangerText : theme.accentText
                                font.family: Style.fontMono
                                font.pixelSize: Style.fontCaption
                                Layout.alignment: Qt.AlignVCenter
                            }
                        }
                    }

                    MouseArea {
                        id: envRowMouse
                        anchors.fill: parent
                        preventStealing: true
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: backend.selectedIndex = index
                        onDoubleClicked: {
                            if (backend.busy)
                                return
                            if (envRow.isTemplate) {
                                if (listRoot.app)
                                    listRoot.app.openCreateDialog("", envRow.name)
                            } else {
                                backend.enterEnvironment(envRow.name)
                            }
                        }
                    }

                    Keys.onReturnPressed: function (event) {
                        backend.selectedIndex = envRow.index
                        event.accepted = true
                    }
                }
            }
        }

        // Storage pool summary
        Item {
            id: poolSummary
            readonly property var pool: backend.poolInfo
            visible: pool.valid || false
            Layout.fillWidth: true
            implicitHeight: poolCard.implicitHeight

            Card {
                id: poolCard
                anchors.fill: parent
                showHeader: false
                fillColor: theme.surfaceInput
                borderColor: poolSummary.pool.alertLevel === 2
                             ? theme.dangerBorder
                             : (poolSummary.pool.alertLevel === 1 ? theme.warningBorder : theme.borderSubtle)
                cardPadding: Style.padCard
                contentSpacing: Style.gapSm

                RowLayout {
                    Layout.fillWidth: true
                    spacing: Style.gapMd

                    Text {
                        Layout.fillWidth: true
                        elide: Text.ElideRight
                        text: qsTr("Storage Pool")
                        color: theme.textSecondary
                        font.family: Style.fontSans
                        font.pixelSize: Style.fontSmall
                    }

                    Text {
                        text: (poolSummary.pool.usedPercent !== undefined
                               ? poolSummary.pool.usedPercent
                               : 0) + "%"
                        color: poolSummary.pool.alertLevel === 2
                               ? theme.dangerText
                               : (poolSummary.pool.alertLevel === 1 ? theme.warningText : theme.accentText)
                        font.family: Style.fontMono
                        font.pixelSize: Style.fontCaption
                        font.weight: Font.Medium
                    }

                    Text {
                        text: qsTr("Manage")
                        color: theme.accentText
                        font.family: Style.fontSans
                        font.pixelSize: Style.fontSmall
                    }
                }

                MeterBar {
                    Layout.fillWidth: true
                    value: poolSummary.pool.usedPercent !== undefined ? poolSummary.pool.usedPercent : 0
                    minFillWidth: Style.gapSm
                    fillColor: poolSummary.pool.alertLevel === 2
                               ? theme.danger
                               : (poolSummary.pool.alertLevel === 1 ? theme.warning : theme.accent)
                }

                RowLayout {
                    Layout.fillWidth: true
                    spacing: Style.gapSm

                    Text {
                        Layout.fillWidth: true
                        elide: Text.ElideRight
                        text: qsTr("%1 / %2 used")
                                  .arg(poolSummary.pool.usedText || "0 MiB")
                                  .arg(poolSummary.pool.totalText || "0 MiB")
                        color: theme.textMuted
                        font.family: Style.fontMono
                        font.pixelSize: Style.fontCaption
                    }

                    Text {
                        visible: (poolSummary.pool.allocatedBytes || 0) > 0
                        elide: Text.ElideRight
                        text: qsTr("Allocated %1").arg(poolSummary.pool.allocatedText || "0 MiB")
                        color: (poolSummary.pool.overcommitted || false) ? theme.warningText : theme.textMuted
                        font.family: Style.fontMono
                        font.pixelSize: Style.fontCaption
                    }
                }
            }

            MouseArea {
                anchors.fill: parent
                enabled: !backend.busy && !backend.firstRun
                cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                onClicked: app.openPoolSettings()
            }
        }
    }
}
