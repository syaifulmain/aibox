import QtQuick
import QtQuick.Layouts
import "../../components"

// Disk, RAM, CPU, process, and I/O limits plus storage pool overcommit warning.
ColumnLayout {
    id: root
    objectName: "createResourceSection"
    property QtObject app: null
    readonly property bool isVmPreset: {
        const items = backend.presets || []
        for (let i = 0; i < items.length; ++i) {
            if (items[i].id === root.app.newEnvPreset)
                return String(items[i].flags || "").indexOf("--vm") >= 0
        }
        return false
    }
    readonly property var swapChoices: {
        const base = backend.swapOptions || []
        const out = []
        for (let i = 0; i < base.length; ++i)
            out.push(base[i])
        if (out.indexOf(root.app.newEnvSwap) < 0)
            out.unshift(root.app.newEnvSwap)
        return out
    }

    readonly property string summary: qsTr("%1 · %2 RAM · %3 cores")
                                        .arg(root.app.newEnvDisk)
                                        .arg(root.app.newEnvRam)
                                        .arg(root.app.newEnvCpu)

    Layout.fillWidth: true
    spacing: Style.padCard

    // Disk, RAM and CPU quotas
    RowLayout {
        Layout.fillWidth: true
        spacing: Style.padSection

        ColumnLayout {
            Layout.fillWidth: true
            spacing: Style.gapSm

            Text {
                text: qsTr("Disk Quota")
                color: theme.textPrimary
                font.family: Style.fontSans
                font.pixelSize: Style.fontBody
                font.weight: Font.Medium
            }

            RowLayout {
                spacing: Style.gapSm

                Repeater {
                    model: backend.diskOptions
                    delegate: SelectChip {
                        required property string modelData
                        Layout.fillWidth: true
                        Layout.preferredWidth: 0
                        text: modelData
                        selected: root.app.newEnvDisk === modelData
                        stretchText: true
                        onClicked: root.app.newEnvDisk = modelData
                    }
                }
            }
        }

        ColumnLayout {
            Layout.fillWidth: true
            spacing: Style.gapSm

            Text {
                text: qsTr("RAM Limit")
                color: theme.textPrimary
                font.family: Style.fontSans
                font.pixelSize: Style.fontBody
                font.weight: Font.Medium
            }

            RowLayout {
                spacing: Style.gapSm

                Repeater {
                    model: backend.ramOptions
                    delegate: SelectChip {
                        required property string modelData
                        Layout.fillWidth: true
                        Layout.preferredWidth: 0
                        text: modelData
                        selected: root.app.newEnvRam === modelData
                        stretchText: true
                        onClicked: root.app.newEnvRam = modelData
                    }
                }
            }
        }

        ColumnLayout {
            spacing: Style.gapSm

            Text {
                text: qsTr("CPU Cores")
                color: theme.textPrimary
                font.family: Style.fontSans
                font.pixelSize: Style.fontBody
                font.weight: Font.Medium
            }

            RowLayout {
                spacing: Style.gapSm

                Repeater {
                    model: backend.cpuOptions
                    delegate: SelectChip {
                        required property int modelData
                        Layout.fillWidth: true
                        Layout.preferredWidth: 0
                        text: modelData
                        selected: root.app.newEnvCpu === modelData
                        stretchText: true
                        onClicked: root.app.newEnvCpu = modelData
                    }
                }
            }
        }
    }

    // Runaway limits (processes and disk I/O)
    RowLayout {
        Layout.fillWidth: true
        spacing: Style.padSection

        ColumnLayout {
            Layout.fillWidth: true
            spacing: Style.gapSm

            Text {
                text: qsTr("Process Limit (Container)")
                color: theme.textPrimary
                font.family: Style.fontSans
                font.pixelSize: Style.fontBody
                font.weight: Font.Medium
            }

            RowLayout {
                spacing: Style.gapSm

                Repeater {
                    model: backend.processLimitOptions
                    delegate: SelectChip {
                        required property string modelData
                        Layout.fillWidth: true
                        Layout.preferredWidth: 0
                        text: modelData
                        selected: root.app.newEnvProcessLimit === modelData
                        stretchText: true
                        compact: true
                        onClicked: root.app.newEnvProcessLimit = modelData
                    }
                }
            }
        }

        ColumnLayout {
            Layout.fillWidth: true
            spacing: Style.gapSm

            Text {
                text: qsTr("Disk I/O Limit (Read / Write)")
                color: theme.textPrimary
                font.family: Style.fontSans
                font.pixelSize: Style.fontBody
                font.weight: Font.Medium
            }

            RowLayout {
                spacing: Style.gapSm

                Repeater {
                    model: backend.ioLimitOptions
                    delegate: SelectChip {
                        required property string modelData
                        Layout.fillWidth: true
                        Layout.preferredWidth: 0
                        text: modelData
                        selected: root.app.newEnvIoLimit === modelData
                        stretchText: true
                        compact: true
                        onClicked: root.app.newEnvIoLimit = modelData
                    }
                }
            }
        }
    }

    // Container swap allowance. Incus applies swap from the host, not the pool.
    RowLayout {
        visible: !root.isVmPreset
        Layout.fillWidth: true
        spacing: Style.padSection

        ColumnLayout {
            Layout.fillWidth: true
            spacing: Style.gapSm

            Text {
                text: qsTr("Swap Memory (Container)")
                color: theme.textPrimary
                font.family: Style.fontSans
                font.pixelSize: Style.fontBody
                font.weight: Font.Medium
            }

            RowLayout {
                spacing: Style.gapSm

                Repeater {
                    model: root.swapChoices
                    delegate: SelectChip {
                        required property string modelData
                        Layout.fillWidth: true
                        Layout.preferredWidth: 0
                        text: modelData
                        selected: root.app.newEnvSwap === modelData
                        stretchText: true
                        compact: true
                        onClicked: root.app.newEnvSwap = modelData
                    }
                }
            }
        }
    }

    Text {
        visible: !root.isVmPreset && !backend.hostSwapAvailable
        Layout.fillWidth: true
        text: qsTr("Host has no active swap. Swap limits will not be used.")
        color: theme.warningText
        wrapMode: Text.WordWrap
        font.family: Style.fontSans
        font.pixelSize: Style.fontSmall
    }

    // Storage pool overcommit warning (non-blocking)
    Rectangle {
        readonly property string poolWarningMessage: root.app.createVisible ? backend.poolWarningForCreate(root.app.newEnvDisk) : ""
        visible: poolWarningMessage.length > 0
        Layout.fillWidth: true
        implicitHeight: createPoolWarningText.implicitHeight + Style.padSection
        radius: Math.min(Style.radiusMd, theme.radius)
        color: theme.warningSurface
        border.width: Style.hairline
        border.color: theme.warningBorder

        Text {
            id: createPoolWarningText
            anchors.fill: parent
            anchors.margins: Style.gapMd
            anchors.leftMargin: Style.padCard
            anchors.rightMargin: Style.padCard
            wrapMode: Text.WordWrap
            text: parent.poolWarningMessage
            color: theme.warningText
            font.family: Style.fontSans
            font.pixelSize: Style.fontSmall
        }
    }
}
