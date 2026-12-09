import QtQuick
import QtQuick.Layouts
import QtQuick.Controls
import "../components"

// Left pane of the Environments tab: the environment list, pool summary and
// the stale-report entry point.
Rectangle {
    id: listRoot
    objectName: "environmentListRoot"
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

    // Collapse state is keyed by group name so it survives refreshes. The
    // empty key is the Ungrouped bucket shown once at least one group exists.
    property var groupExpanded: ({})
    property string rowSignature: ""
    property int lastRevealedIndex: -1
    property var envRowPositions: []
    property var envGroupKeys: []
    // Set by the first path that handles a drop so a drop event and the mouse
    // release cannot assign the same environment twice.
    property bool dropAssigned: false

    // Prefix map keys so a group or environment literally named
    // "constructor" cannot hit an Object prototype member.
    function expansionKey(key) {
        return "g:" + key
    }

    function envRowValues(e) {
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
        return {
            name: e.name || "",
            status: e.status || "",
            running: e.running || false,
            isTemplate: e.isTemplate || false,
            bootAutostart: e.bootAutostart || false,
            networkMode: netMode,
            diskRatio: diskRatio,
            usageSummary: usageSummary,
            networkLabel: networkLabel
        }
    }

    function environmentExists(name) {
        if (name.length === 0)
            return false
        const envs = backend.environments || []
        for (let i = 0; i < envs.length; ++i) {
            if (envs[i] && envs[i].name === name)
                return true
        }
        return false
    }

    // The drag source and the dragged MIME text are both checked so a dropped
    // environment still resolves if Qt hands the drop event no source item.
    function draggedEnvironmentName(event) {
        const source = event ? event.source : null
        if (source && source.kind === "environment") {
            if (source.environmentName)
                return source.environmentName
            if (source.name)
                return source.name
        }
        return event && event.text ? event.text : ""
    }

    // Pure layout step: returns the visible rows (group headers plus the
    // environment rows of open groups) and the row position of every
    // environment. Kept separate from ListModel writes so it can be exercised
    // directly in the QML interaction tests.
    function computeRows(envs, groups, expansion, ungroupedLabel) {
        const membership = ({})
        const groupNames = []
        const seenGroups = ({})
        for (let g = 0; g < groups.length; ++g) {
            const group = groups[g] || {}
            const name = group.name || ""
            const seenKey = "g:" + name
            if (name.length === 0 || Object.prototype.hasOwnProperty.call(seenGroups, seenKey))
                continue
            seenGroups[seenKey] = true
            groupNames.push(name)
            const members = group.environments || []
            for (let m = 0; m < members.length; ++m) {
                const member = members[m] || ""
                const memberKey = "e:" + member
                if (member.length > 0
                        && !Object.prototype.hasOwnProperty.call(membership, memberKey))
                    membership[memberKey] = name
            }
        }

        const groupMembers = ({})
        const envKeys = []
        const ungrouped = []
        for (let i = 0; i < groupNames.length; ++i)
            groupMembers["g:" + groupNames[i]] = []
        for (let i = 0; i < envs.length; ++i) {
            const name = (envs[i] && envs[i].name) || ""
            const memberKey = "e:" + name
            const key = Object.prototype.hasOwnProperty.call(membership, memberKey)
                        ? membership[memberKey] : ""
            envKeys.push(key)
            if (key.length > 0
                    && Object.prototype.hasOwnProperty.call(groupMembers, "g:" + key)) {
                groupMembers["g:" + key].push(i)
            } else {
                envKeys[i] = ""
                ungrouped.push(i)
            }
        }

        const rows = []
        const rowByEnv = []
        function appendGroup(key, title, memberIndices) {
            const stateKey = "g:" + key
            const open = expansion && Object.prototype.hasOwnProperty.call(expansion, stateKey)
                         ? expansion[stateKey] === true : false
            rows.push({
                kind: "group",
                groupKey: key,
                groupTitle: title,
                memberCount: memberIndices.length,
                expanded: open,
                envIndex: -1
            })
            if (!open) {
                for (let i = 0; i < memberIndices.length; ++i)
                    rowByEnv[memberIndices[i]] = -1
                return
            }
            for (let i = 0; i < memberIndices.length; ++i) {
                const envIndex = memberIndices[i]
                rowByEnv[envIndex] = rows.length
                rows.push({
                    kind: "environment",
                    groupKey: key,
                    groupTitle: "",
                    memberCount: memberIndices.length,
                    expanded: true,
                    envIndex: envIndex
                })
            }
        }

        if (groupNames.length > 0) {
            for (let i = 0; i < groupNames.length; ++i)
                appendGroup(groupNames[i], groupNames[i], groupMembers["g:" + groupNames[i]])
            appendGroup("", ungroupedLabel, ungrouped)
        } else {
            // No groups yet: keep the plain list exactly as before.
            for (let i = 0; i < envs.length; ++i) {
                rowByEnv[i] = rows.length
                rows.push({
                    kind: "environment",
                    groupKey: "",
                    groupTitle: "",
                    memberCount: 0,
                    expanded: true,
                    envIndex: i
                })
            }
        }
        return { rows: rows, rowByEnv: rowByEnv, envKeys: envKeys }
    }

    function rowValues(row, envs) {
        const values = {
            kind: row.kind,
            groupKey: row.groupKey || "",
            groupTitle: row.groupTitle || "",
            memberCount: row.memberCount || 0,
            expanded: row.expanded === true,
            containsSelection: false,
            envIndex: row.envIndex,
            name: "",
            status: "",
            running: false,
            isTemplate: false,
            bootAutostart: false,
            networkMode: "online",
            diskRatio: 0,
            usageSummary: "",
            networkLabel: ""
        }
        if (row.kind === "environment") {
            const data = listRoot.envRowValues(envs[row.envIndex] || {})
            for (const key in data)
                values[key] = data[key]
        }
        return values
    }

    function updateRow(rowIndex, values) {
        const current = envListModel.get(rowIndex)
        for (const key in values) {
            if (current[key] !== values[key])
                envListModel.setProperty(rowIndex, key, values[key])
        }
    }

    function syncEnvModel() {
        const envs = backend.environments || []
        const groups = backend.environmentGroups || []
        const layout = listRoot.computeRows(envs, groups, listRoot.groupExpanded,
                                            qsTr("Ungrouped"))
        let signature = ""
        for (let i = 0; i < layout.rows.length; ++i) {
            const row = layout.rows[i]
            signature += row.kind + ":" + row.groupKey + ":" + row.groupTitle + ":"
                         + row.memberCount + ":" + row.expanded + ":" + row.envIndex + "|"
        }

        if (signature !== listRoot.rowSignature) {
            envListModel.clear()
            for (let i = 0; i < layout.rows.length; ++i)
                envListModel.append(listRoot.rowValues(layout.rows[i], envs))
            listRoot.rowSignature = signature
        } else {
            // Status and usage change without changing the row layout; patch in
            // place so the list keeps its scroll position and selection.
            for (let i = 0; i < layout.rows.length; ++i)
                listRoot.updateRow(i, listRoot.rowValues(layout.rows[i], envs))
        }
        listRoot.envRowPositions = layout.rowByEnv
        listRoot.envGroupKeys = layout.envKeys
        listRoot.refreshSelection()
    }

    function refreshSelection() {
        const selectedIndex = backend.selectedIndex
        const hasSelection = selectedIndex >= 0 && selectedIndex < listRoot.envGroupKeys.length
        const selectedKey = hasSelection ? listRoot.envGroupKeys[selectedIndex] : ""
        for (let i = 0; i < envListModel.count; ++i) {
            const row = envListModel.get(i)
            if (row.kind !== "group")
                continue
            const contains = hasSelection && row.groupKey === selectedKey
            if (row.containsSelection !== contains)
                envListModel.setProperty(i, "containsSelection", contains)
        }
    }

    function isGroupExpanded(key) {
        const stateKey = listRoot.expansionKey(key)
        return Object.prototype.hasOwnProperty.call(listRoot.groupExpanded, stateKey)
               ? listRoot.groupExpanded[stateKey] === true : false
    }

    function scrollToSelected() {
        const selectedIndex = backend.selectedIndex
        const position = selectedIndex >= 0 && selectedIndex < listRoot.envRowPositions.length
                         ? listRoot.envRowPositions[selectedIndex] : -1
        if (position >= 0)
            Qt.callLater(function () { envListView.positionViewAtIndex(position, ListView.Contain) })
    }

    function toggleGroup(key) {
        // Row events must not clear the model while the delegate handles them.
        listRoot.groupExpanded[listRoot.expansionKey(key)] = !listRoot.isGroupExpanded(key)
        Qt.callLater(function () { listRoot.syncEnvModel() })
    }

    function assignEnvironment(environmentName, groupName) {
        if (!listRoot.environmentExists(environmentName))
            return
        Qt.callLater(function () {
            const error = backend.assignEnvironmentToGroup(environmentName, groupName)
            if (error.length > 0 && listRoot.app)
                listRoot.app.showConfigNotice(error, true)
        })
    }

    // Resolves the row or group header under a content point and moves the
    // environment there. Used by the pointer-release fallback and testable
    // without a platform drag sequence.
    function groupKeyAt(contentX, contentY) {
        const target = envListView.itemAt(contentX, contentY)
        if (!target || target.groupKey === undefined)
            return ""
        return target.kind + ":" + target.groupKey
    }

    function dropEnvironmentAt(environmentName, contentX, contentY) {
        if (!listRoot.environmentExists(environmentName))
            return "missing"
        const target = envListView.itemAt(contentX, contentY)
        if (!target || target.groupKey === undefined)
            return "none"
        listRoot.dropAssigned = true
        listRoot.assignEnvironment(environmentName, target.groupKey)
        return target.kind + ":" + target.groupKey
    }

    // Deleting a group rearranges the whole list, so the header button only
    // opens the confirmation dialog; the actual backend call runs on confirm.
    function requestGroupDelete(key) {
        if (key.length === 0 || !listRoot.app)
            return
        listRoot.app.requestGroupDelete(key)
    }

    // Keyboard selection can land on a row that belongs to a collapsed group.
    // Open that group once per selection change and scroll the row into view.
    function revealSelected() {
        const selectedIndex = backend.selectedIndex
        if (selectedIndex === listRoot.lastRevealedIndex) {
            listRoot.refreshSelection()
            return
        }
        listRoot.lastRevealedIndex = selectedIndex
        const key = selectedIndex >= 0 && selectedIndex < listRoot.envGroupKeys.length
                    ? listRoot.envGroupKeys[selectedIndex] : ""
        const groupsExist = (backend.environmentGroups || []).length > 0
        if ((key.length > 0 || groupsExist) && !listRoot.isGroupExpanded(key)) {
            listRoot.groupExpanded[listRoot.expansionKey(key)] = true
            Qt.callLater(function () {
                listRoot.syncEnvModel()
                listRoot.scrollToSelected()
            })
        } else {
            listRoot.refreshSelection()
            listRoot.scrollToSelected()
        }
    }

    Connections {
        target: backend
        function onEnvironmentsChanged() { listRoot.syncEnvModel() }
        function onEnvironmentGroupsChanged() { listRoot.syncEnvModel() }
        function onSelectedIndexChanged() { listRoot.revealSelected() }
    }

    Connections {
        target: listRoot.app
        function onGroupDeleted(groupName) {
            delete listRoot.groupExpanded[listRoot.expansionKey(groupName)]
        }
    }

    Component.onCompleted: {
        listRoot.syncEnvModel()
        listRoot.lastRevealedIndex = backend.selectedIndex
        const position = backend.selectedIndex >= 0 && backend.selectedIndex < listRoot.envRowPositions.length
                         ? listRoot.envRowPositions[backend.selectedIndex] : -1
        if (position >= 0)
            Qt.callLater(function () { envListView.positionViewAtIndex(position, ListView.Contain) })
    }

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: Style.padCard
        spacing: Style.gap

        SectionHeader {
            title: qsTr("Environments")

            ActionButton {
                objectName: "environmentAddGroupButton"
                label: qsTr("+ Group")
                compact: true
                minWidth: 0
                accessibleDescription: qsTr("Create a display-only group for the environment list")
                onClicked: if (listRoot.app) listRoot.app.openGroupDialog()
            }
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
                required property string kind
                required property string groupKey
                required property string groupTitle
                required property int memberCount
                required property bool expanded
                required property bool containsSelection
                required property int envIndex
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
                height: envRow.isGroup ? Style.controlHeight : Style.listRowHeight

                readonly property bool isGroup: envRow.kind === "group"
                readonly property bool selected: !envRow.isGroup && backend.selectedIndex === envRow.envIndex

                // Only the overlay ghost moves; ListView keeps owning the row
                // position, so an unfinished drag can never scramble the list.
                z: envRowMouse.drag.active ? 2 : 0
                property point dragHotSpot: Qt.point(0, 0)

                activeFocusOnTab: true
                Accessible.role: Accessible.ListItem
                Accessible.name: envRow.isGroup
                                 ? envRow.groupTitle
                                 : envRow.name + " — " + envRow.status
                Accessible.description: envRow.isGroup
                                        ? qsTr("%n Environments", "", envRow.memberCount)
                                        : envRow.usageSummary
                Accessible.checked: envRow.isGroup && envRow.expanded
                Accessible.selected: envRow.selected

                Keys.onReturnPressed: function (event) {
                    if (envRow.isGroup)
                        listRoot.toggleGroup(envRow.groupKey)
                    else
                        backend.selectedIndex = envRow.envIndex
                    event.accepted = true
                }
                Keys.onSpacePressed: function (event) {
                    if (envRow.isGroup) {
                        listRoot.toggleGroup(envRow.groupKey)
                        event.accepted = true
                    }
                }

                // ----------------------------------------------------------
                // Group header
                // ----------------------------------------------------------
                Rectangle {
                    id: groupCard
                    anchors.fill: parent
                    visible: envRow.isGroup
                    radius: Math.min(Style.radiusMd, theme.radius)
                    color: groupDrop.containsDrag ? theme.accentSurface
                         : (envRow.containsSelection && !envRow.expanded
                            ? theme.surfaceSelected
                            : (groupMouse.containsMouse ? theme.surfaceRaised : theme.surfaceInput))
                    border.width: Style.hairline
                    border.color: groupDrop.containsDrag ? theme.accentBorder
                                  : (envRow.containsSelection && !envRow.expanded
                                     ? theme.accentBorder
                                     : (groupMouse.containsMouse ? theme.borderStrong : theme.borderSubtle))

                    MouseArea {
                        id: groupMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: listRoot.toggleGroup(envRow.groupKey)
                    }

                    RowLayout {
                        anchors.fill: parent
                        anchors.leftMargin: Style.padCard
                        anchors.rightMargin: Style.padCard
                        anchors.topMargin: Style.gapMd
                        anchors.bottomMargin: Style.gapMd
                        spacing: Style.gapMd

                        Text {
                            text: envRow.expanded ? "▾" : "▸"
                            color: theme.accentText
                            font.family: Style.fontMono
                            font.pixelSize: Style.fontSmall
                        }

                        Text {
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            elide: Text.ElideRight
                            text: envRow.groupTitle
                            color: theme.textPrimary
                            font.family: Style.fontMono
                            font.pixelSize: Style.fontBody
                            font.weight: Font.Medium
                        }

                        Text {
                            Layout.alignment: Qt.AlignVCenter
                            text: qsTr("%n Environments", "", envRow.memberCount)
                            color: theme.textMuted
                            font.family: Style.fontMono
                            font.pixelSize: Style.fontCaption
                        }

                        Text {
                            id: groupDeleteButton
                            visible: envRow.groupKey.length > 0
                            activeFocusOnTab: visible
                            text: "×"
                            color: groupDeleteMouse.containsMouse ? theme.dangerText : theme.textMuted
                            font.family: Style.fontSans
                            font.pixelSize: Style.fontTitle
                            Accessible.role: Accessible.Button
                            Accessible.name: qsTr("Delete group '%1'").arg(envRow.groupTitle)

                            MouseArea {
                                id: groupDeleteMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: listRoot.requestGroupDelete(envRow.groupKey)
                            }

                            Keys.onReturnPressed: function (event) {
                                listRoot.requestGroupDelete(envRow.groupKey)
                                event.accepted = true
                            }
                            Keys.onSpacePressed: function (event) {
                                listRoot.requestGroupDelete(envRow.groupKey)
                                event.accepted = true
                            }
                        }
                    }

                    DropArea {
                        id: groupDrop
                        anchors.fill: parent
                        onEntered: function (drag) {
                            drag.accepted = listRoot.environmentExists(
                                                listRoot.draggedEnvironmentName(drag))
                        }
                        onDropped: function (drop) {
                            if (listRoot.dropAssigned)
                                return
                            const name = listRoot.draggedEnvironmentName(drop)
                            if (name.length > 0) {
                                listRoot.dropAssigned = true
                                listRoot.assignEnvironment(name, envRow.groupKey)
                            }
                        }
                    }
                }

                // ----------------------------------------------------------
                // Environment row
                // ----------------------------------------------------------
                Rectangle {
                    id: envCard
                    anchors.fill: parent
                    visible: !envRow.isGroup
                    radius: Math.min(Style.radiusMd, theme.radius)
                    color: envRow.selected
                           ? theme.surfaceSelected
                           : (envRowMouse.containsMouse ? theme.surfaceRaised : theme.surfaceInput)
                    border.width: Style.hairline
                    border.color: envRowDrop.containsDrag ? theme.accentBorder
                                  : (envRow.selected
                                     ? theme.accentBorder
                                     : (envRowMouse.containsMouse ? theme.borderStrong : theme.borderSubtle))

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
                        property bool dragMoved: false
                        preventStealing: true
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        drag.target: dragGhost
                        drag.axis: Drag.YAxis
                        onClicked: if (!dragMoved) backend.selectedIndex = envRow.envIndex
                        onPressed: {
                            dragMoved = false
                            listRoot.dropAssigned = false
                            dragGhost.x = Style.padCard
                            dragGhost.y = (envRow.height - Style.controlHeight) / 2
                            envRow.dragHotSpot = Qt.point(envRowMouse.mouseX - dragGhost.x,
                                                          envRowMouse.mouseY - dragGhost.y)
                        }
                        onPositionChanged: if (drag.active) dragMoved = true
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
                        onReleased: {
                            if (!dragMoved)
                                return
                            dragMoved = false
                            dragGhost.x = Style.padCard
                            dragGhost.y = (envRow.height - Style.controlHeight) / 2
                            if (listRoot.dropAssigned)
                                return
                            // Fallback when Qt delivers no drop event: find the
                            // row or header under the pointer and use its group.
                            const point = envRowMouse.mapToItem(envListView.contentItem,
                                                                envRowMouse.mouseX,
                                                                envRowMouse.mouseY)
                            listRoot.dropEnvironmentAt(envRow.name, point.x, point.y)
                        }
                    }

                    DropArea {
                        id: envRowDrop
                        anchors.fill: parent
                        onEntered: function (drag) {
                            drag.accepted = listRoot.environmentExists(
                                                listRoot.draggedEnvironmentName(drag))
                        }
                        onDropped: function (drop) {
                            if (listRoot.dropAssigned)
                                return
                            const name = listRoot.draggedEnvironmentName(drop)
                            if (name.length > 0) {
                                listRoot.dropAssigned = true
                                listRoot.assignEnvironment(name, envRow.groupKey)
                            }
                        }
                    }
                }

                // Floating drag chip. The row itself stays put; only this
                // overlay follows the cursor.
                Rectangle {
                    id: dragGhost
                    property string kind: "environment"
                    property string environmentName: envRow.name
                    x: Style.padCard
                    y: (envRow.height - Style.controlHeight) / 2
                    width: envRow.width - Style.padCard * 2
                    height: Style.controlHeight
                    visible: !envRow.isGroup && envRowMouse.drag.active
                    z: 3
                    radius: Math.min(Style.radiusMd, theme.radius)
                    color: theme.surfaceSelected
                    border.width: Style.hairline
                    border.color: theme.accentBorder

                    Drag.active: envRowMouse.drag.active
                    Drag.source: dragGhost
                    Drag.hotSpot: envRow.dragHotSpot
                    Drag.mimeData: ({ "text/plain": envRow.name })

                    Text {
                        anchors.fill: parent
                        anchors.leftMargin: Style.padCard
                        anchors.rightMargin: Style.padCard
                        verticalAlignment: Text.AlignVCenter
                        elide: Text.ElideRight
                        text: envRow.name
                        color: theme.textPrimary
                        font.family: Style.fontMono
                        font.pixelSize: Style.fontBody
                        font.weight: Font.Medium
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
