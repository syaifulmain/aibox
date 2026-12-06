import QtQuick
import QtQuick.Layouts
import "../../components"

// Opt-in guest tooling. Every pack starts unchecked: the packages are large and
// only some environments need them, so the create path stays fast by default.
ColumnLayout {
    id: root
    objectName: "createToolingSection"
    property QtObject app: null
    readonly property var packs: backend.optionalToolPacks || []
    // The capture pack drives a GUI app, so it needs a preset with a desktop.
    readonly property bool isDesktopPreset: {
        const presets = backend.presets || []
        for (let i = 0; i < presets.length; ++i) {
            if (presets[i].id === root.app.newEnvPreset)
                return presets[i].x11 === true
        }
        return false
    }
    readonly property bool isAvailable: root.packs.length > 0 && !root.app.createFromTemplate
    readonly property string summary: {
        if (!root.isDesktopPreset)
            return qsTr("needs a desktop preset")
        const selected = []
        for (let i = 0; i < root.packs.length; ++i) {
            if ((root.app.newEnvToolPacks || []).indexOf(root.packs[i].id) >= 0)
                selected.push(root.packs[i].title)
        }
        return selected.length > 0 ? selected.join(", ") : qsTr("none")
    }

    Layout.fillWidth: true
    spacing: Style.gapSm

    Repeater {
        model: root.packs
        delegate: CheckRow {
            required property var modelData
            objectName: "toolPackRow_" + modelData.id
            text: modelData.title
            description: modelData.description
            disabled: !root.isDesktopPreset
            checked: (root.app.newEnvToolPacks || []).indexOf(modelData.id) >= 0
            onToggled: root.app.toggleToolPack(modelData.id)
        }
    }
}
