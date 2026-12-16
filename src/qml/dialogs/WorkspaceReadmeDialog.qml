import QtQuick
import QtQuick.Layouts
import QtQuick.Controls
import "../components"

// GitHub-style viewer for the environment README bundle: read-only Markdown
// preview, raw code editor, image paste, and an explicit Save.
ModalDialog {
    id: readmeDialog
    property QtObject app: null
    property string readmePath: ""
    property string previewBaseUrl: ""
    property var readmeImages: []
    property var readmeSegments: []
    property string draftText: ""
    property string savedText: ""
    property string readmeError: ""
    property string saveNotice: ""
    readonly property bool dirty: draftText !== savedText

    open: app.readmeVisible
    size: "lg"
    clipCard: true
    cardHeight: Math.min(parent.height - Style.modalGutter, Style.modalHeightReadme)
    onDismissed: app.requestCloseReadme()
    onDirtyChanged: {
        app.readmeDraftDirty = dirty
        if (!dirty)
            app.readmeDiscardArmed = false
    }

    function reload() {
        saveNotice = ""
        const result = backend.readWorkspaceReadme(app.readmeEnvName || "")
        readmePath = result.path || ""
        previewBaseUrl = result.baseUrl || ""
        readmeImages = result.images || []
        draftText = result.content || ""
        savedText = draftText
        readmeError = result.error || ""
        refreshPreview()
    }

    function refreshPreview() {
        readmeSegments = backend.renderWorkspaceReadmeMarkdown(draftText)
    }

    // Only images inside the README bundle may load. Remote URLs, absolute
    // paths, and `..` segments would let guest-written Markdown read host files
    // or leak the user's network activity.
    function isSafeImageSource(source) {
        if (/^[a-z][a-z0-9+.-]*:/i.test(source)
                || source.charAt(0) === "/"
                || source.charAt(0) === "~")
            return false
        let decoded = source
        try {
            decoded = decodeURIComponent(source)
        } catch (error) {
            return false
        }
        if (decoded.indexOf(String.fromCharCode(0)) !== -1)
            return false
        const parts = decoded.split("/")
        for (let i = 0; i < parts.length; ++i) {
            if (parts[i] === ".." || parts[i] === ".")
                return false
        }
        // Only files the backend confirmed inside README/images/ may load, so a
        // broken link never spams the log and a guessed host path never opens.
        return readmeImages.indexOf(decoded) !== -1
    }

    // Applies the app palette to the HTML that Qt's rich-text engine supports.
    // Fenced code never reaches this path; MarkdownCodeBlock draws it.
    function styledHtml(html) {
        let result = html || ""
        // Raw HTML from a guest must not inject remote CSS resources or
        // override the app theme; app styles are added only after this pass.
        result = result.replace(/<style\b[^>]*>[\s\S]*?<\/style>/gi, "")
        result = result.replace(/\sstyle="[^"]*"/gi, "")
        result = result.replace(/\sstyle='[^']*'/gi, "")

        const codeStyle = "font-family:'" + Style.fontMono + "'; font-size:"
                          + Style.fontSmall + "px; color:" + theme.accentText
                          + "; background-color:" + theme.surfaceRaised + ";"
        result = result.replace(/<a href=/g,
                                "<a style=\"color:" + theme.accentText + ";\" href=")
        result = result.replace(/<code>/g, "<code style=\"" + codeStyle + "\">")
        result = result.replace(/<table>/g, "<table border=\"1\" cellspacing=\"0\" cellpadding=\""
                                + Style.gapMd + "\" style=\"border-collapse:collapse; border-color:"
                                + theme.borderSubtle + ";\">")
        result = result.replace(/<th>/g, "<th style=\"background-color:" + theme.surfaceInput + ";\">")
        result = result.replace(/<input\b[^>]*>/g, function (tag) {
            return tag.indexOf("checked") !== -1 ? "\u2611" : "\u2610"
        })
        result = result.replace(/<img\b[^>]*>/g, function (tag) {
            const source = /src="([^"]*)"/.exec(tag)
            if (source && isSafeImageSource(source[1]))
                return tag
            const alt = /alt="([^"]*)"/.exec(tag)
            return alt ? alt[1] : ""
        })
        return result
    }

    function pasteImage(showEmptyMessage) {
        const result = backend.pasteWorkspaceReadmeImage(app.readmeEnvName || "")
        if (result.status === "ok") {
            readmeError = ""
            app.readmeTab = 1
            const relative = result.relativePath || ""
            if (relative.length > 0 && readmeImages.indexOf(relative) === -1)
                readmeImages = readmeImages.concat([relative])
            const snippet = result.markdown || ""
            if (snippet.length > 0)
                editor.insert(editor.cursorPosition, "\n\n" + snippet + "\n\n")
            editor.forceActiveFocus()
            app.readmeDiscardArmed = false
            return true
        }
        if (result.status === "error") {
            readmeError = result.error || ""
            return true
        }
        if (showEmptyMessage)
            readmeError = qsTr("The clipboard does not contain an image.")
        return false
    }

    function save() {
        if (!dirty)
            return
        const error = backend.saveWorkspaceReadme(app.readmeEnvName || "", draftText)
        if (error.length > 0) {
            readmeError = error
            return
        }
        readmeError = ""
        savedText = draftText
        saveNotice = qsTr("Saved")
        saveNoticeTimer.restart()
    }

    Component.onCompleted: reload()

    Timer {
        id: saveNoticeTimer
        interval: Style.configNoticeDurationMs
        onTriggered: readmeDialog.saveNotice = ""
    }

    Component {
        id: htmlSegmentComponent

        TextEdit {
            id: htmlText
            objectName: "readmePreviewText"
            property var segmentData: null

            width: parent ? parent.width : 0
            height: contentHeight
            // Mouse selection is intentional; editing stays disabled.
            readOnly: true
            selectByMouse: true
            activeFocusOnPress: true
            persistentSelection: true
            cursorVisible: false
            text: readmeDialog.styledHtml(segmentData ? segmentData.html : "")
            baseUrl: readmeDialog.previewBaseUrl
            textFormat: TextEdit.RichText
            wrapMode: TextEdit.Wrap
            color: theme.textPrimary
            selectionColor: theme.selection
            selectedTextColor: theme.selectionText
            font.family: Style.fontSans
            font.pixelSize: Style.fontBody
            onLinkActivated: function (link) {
                if (/^https?:\/\//i.test(link))
                    Qt.openUrlExternally(link)
            }
        }
    }

    Component {
        id: codeSegmentComponent

        MarkdownCodeBlock {
            property var segmentData: null

            language: segmentData ? (segmentData.language || "") : ""
            code: segmentData ? (segmentData.code || "") : ""
        }
    }

    ModalHeader {
        title: qsTr("README.md")
        subtitle: readmePath + (saveNotice.length > 0 ? "  ·  " + saveNotice : "")
        subtitleMono: true
        onClosed: app.requestCloseReadme()

        SegmentedTabs {
            objectName: "readmeTabs"
            Layout.alignment: Qt.AlignVCenter
            tabs: [
                { label: qsTr("Preview"), value: 0 },
                { label: qsTr("Code"), value: 1 }
            ]
            currentValue: app.readmeTab
            textSize: Style.fontSmall
            itemPadding: Style.padCard
            onSelected: function (value) {
                app.readmeTab = value
                if (value === 0)
                    readmeDialog.refreshPreview()
            }
        }

        ActionButton {
            objectName: "readmePasteImageButton"
            label: qsTr("Paste Image")
            onClicked: readmeDialog.pasteImage(true)
        }

        ActionButton {
            objectName: "readmeSaveButton"
            label: qsTr("Save")
            variant: "accent"
            disabled: !readmeDialog.dirty
            onClicked: readmeDialog.save()
        }
    }

    Text {
        Layout.fillWidth: true
        visible: readmeError.length > 0
        text: readmeError
        color: theme.dangerText
        font.family: Style.fontSans
        font.pixelSize: Style.fontBody
        wrapMode: Text.WordWrap
    }

    Text {
        Layout.fillWidth: true
        visible: app.readmeDiscardArmed
        text: qsTr("You have unsaved changes. Close again to discard them.")
        color: theme.warningText
        font.family: Style.fontSans
        font.pixelSize: Style.fontBody
        wrapMode: Text.WordWrap
    }

    Rectangle {
        Layout.fillWidth: true
        Layout.fillHeight: true
        radius: Math.min(Style.radiusMd, theme.radius)
        color: theme.surfaceInput
        border.width: Style.hairline
        border.color: theme.borderSubtle

        // Markdown preview
        ScrollView {
            id: previewScroll
            objectName: "readmePreviewScroll"
            anchors.fill: parent
            anchors.margins: Style.padCard
            clip: true
            visible: app.readmeTab === 0
            ScrollBar.horizontal.policy: ScrollBar.AlwaysOff
            ScrollBar.vertical.policy: ScrollBar.AsNeeded

            ColumnLayout {
                objectName: "readmePreview"
                width: previewScroll.availableWidth
                spacing: Style.gap

                Repeater {
                    model: readmeDialog.readmeSegments

                    delegate: Loader {
                        required property var modelData

                        Layout.fillWidth: true
                        Layout.preferredHeight: item ? item.height : 0
                        sourceComponent: modelData && modelData.kind === "code"
                                         ? codeSegmentComponent
                                         : htmlSegmentComponent
                        onLoaded: if (item) item.segmentData = modelData
                        onModelDataChanged: if (item) item.segmentData = modelData
                    }
                }

                Text {
                    Layout.fillWidth: true
                    visible: draftText.length === 0
                    text: qsTr("This workspace has no README.md yet. Switch to Code to write one.")
                    color: theme.textMuted
                    font.family: Style.fontSans
                    font.pixelSize: Style.fontBody
                    wrapMode: Text.WordWrap
                }
            }
        }

        // Raw Markdown editor
        ScrollView {
            id: editorScroll
            objectName: "readmeEditorScroll"
            anchors.fill: parent
            anchors.margins: Style.padCard
            clip: true
            visible: app.readmeTab === 1
            ScrollBar.horizontal.policy: ScrollBar.AlwaysOff
            ScrollBar.vertical.policy: ScrollBar.AsNeeded

            TextArea {
                id: editor
                objectName: "readmeEditor"
                width: editorScroll.availableWidth
                text: readmeDialog.draftText
                placeholderText: qsTr("Write Markdown here… Paste images with Ctrl+V.")
                placeholderTextColor: theme.textMuted
                wrapMode: TextEdit.Wrap
                selectByMouse: true
                color: theme.textPrimary
                selectionColor: theme.selection
                selectedTextColor: theme.selectionText
                font.family: Style.fontMono
                font.pixelSize: Style.fontSmall
                background: null
                Accessible.role: Accessible.EditableText
                Accessible.name: qsTr("README.md editor")
                Accessible.description: qsTr("Edit the shared workspace README.md")
                onTextChanged: {
                    if (readmeDialog.draftText !== text) {
                        readmeDialog.draftText = text
                        app.readmeDiscardArmed = false
                    }
                }
                Keys.onPressed: function (event) {
                    if (event.key === Qt.Key_V && (event.modifiers & Qt.ControlModifier)) {
                        if (!readmeDialog.pasteImage(false))
                            editor.paste()
                        event.accepted = true
                    }
                }
            }
        }
    }
}
