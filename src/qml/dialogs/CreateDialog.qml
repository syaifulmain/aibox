import QtQuick
import QtQuick.Layouts
import QtQuick.Controls
import "../components"
import "create"

ModalDialog {
    id: createDialogRoot
    objectName: "createDialog"
    property QtObject app: null
    open: app.createVisible
    size: "md"
    cardHeight: Math.min(parent.height - Style.modalGutter, contentHeight + Style.padModal * 2)
    onDismissed: {
        if (!backend.busy)
            app.createVisible = false
    }

    // The window resets this field when it opens the dialog.
    function resetSharedPath() {
        workspaceSection.resetSharedPath()
    }

    ModalHeader {
        title: backend.busy
               ? qsTr("Creating Environment '%1'...").arg(backend.pendingEnvName.length > 0 ? backend.pendingEnvName : app.newEnvName)
               : qsTr("Create Isolated Linux Environment")
        subtitle: backend.busy
                  ? qsTr("Runs in background — safe to close window or press Esc to minimize.")
                  : qsTr("Configure OS distribution, hardware limits, shared folder, and optional tooling.")
        onClosed: app.createVisible = false
    }

    // Inline validation error
    Rectangle {
        visible: backend.errorMessage.length > 0 && !backend.busy
        Layout.fillWidth: true
        implicitHeight: createErrTxt.implicitHeight + Style.padCard * 2
        radius: Math.min(Style.radiusMd, theme.radius)
        color: theme.dangerSurface
        border.width: Style.hairline
        border.color: theme.dangerBorder

        Text {
            id: createErrTxt
            anchors.fill: parent
            anchors.margins: Style.padCard
            wrapMode: Text.WordWrap
            text: backend.errorMessage
            color: theme.dangerText
            font.family: Style.fontSans
            font.pixelSize: Style.fontBody
        }
    }

    // ----------------------------------------------------------
    // VIEW A: CREATION FORM (SHOWN WHEN NOT BUSY)
    // ----------------------------------------------------------
    ScrollView {
        id: createFormScroll
        objectName: "createFormScroll"
        Layout.fillWidth: true
        Layout.fillHeight: true
        Layout.preferredHeight: createFormContent.implicitHeight
        Layout.minimumHeight: 140
        visible: !backend.busy
        clip: true
        ScrollBar.horizontal.policy: ScrollBar.AlwaysOff
        // Expanding a group can overflow the modal, so show the bar when it does.
        ScrollBar.vertical.policy: ScrollBar.AsNeeded

        ColumnLayout {
            id: createFormContent
            width: createFormScroll.availableWidth
            spacing: Style.padCard

            WorkspaceSection {
                id: workspaceSection
                app: createDialogRoot.app
            }

            // Option groups start collapsed: the form stays readable and each
            // header still shows the choice that is currently in effect.
            CollapsibleSection {
                objectName: "createOsGroup"
                visible: !createDialogRoot.app.createFromTemplate
                title: qsTr("Operating System")
                summary: osSection.summary

                OsPickerSection {
                    id: osSection
                    app: createDialogRoot.app
                }
            }

            CollapsibleSection {
                objectName: "createResourcesGroup"
                visible: !createDialogRoot.app.createFromTemplate
                title: qsTr("Resources")
                summary: resourcesSection.summary

                ResourceSection {
                    id: resourcesSection
                    app: createDialogRoot.app
                }
            }

            CollapsibleSection {
                objectName: "createUserGroup"
                visible: !createDialogRoot.app.createFromTemplate
                title: qsTr("Default User")
                summary: userSection.summary

                UserSection {
                    id: userSection
                    app: createDialogRoot.app
                }
            }

            CollapsibleSection {
                objectName: "createToolingGroup"
                visible: toolingSection.isAvailable
                title: qsTr("Optional Tooling")
                summary: toolingSection.summary

                ToolingSection {
                    id: toolingSection
                    app: createDialogRoot.app
                }
            }
        }
    }

    // Dialog footer (creation form)
    DialogFooter {
        visible: !backend.busy

        ActionButton {
            objectName: "createSubmitButton"
            label: app.createFromTemplate ? qsTr("Create from Template") : qsTr("Create Environment")
            variant: "primary"
            disabled: backend.busy || app.newEnvName.trim().length === 0
                      || app.isEnvironmentNameTaken(app.newEnvName)
                      || (app.createFromTemplate && app.newEnvTemplateName.length === 0)
                      || (!app.createFromTemplate && app.newEnvCreateUser && app.newEnvUserName.trim().length === 0)
            onClicked: {
                if (app.createFromTemplate) {
                    // The template already carries its quotas, so the clone keeps
                    // them instead of re-applying the form values.
                    backend.cloneEnvironment(app.newEnvTemplateName, app.newEnvName,
                                             "", "", 0, true, "", "", "",
                                             app.newEnvSharedPath)
                } else {
                    backend.createEnvironment(app.newEnvName, app.newEnvOsId, app.newEnvPreset,
                                              app.newEnvDisk, app.newEnvRam, app.newEnvCpu,
                                              app.newEnvProcessLimit, app.newEnvIoLimit,
                                              app.newEnvSwap, app.newEnvSharedPath,
                                              app.newEnvCreateUser, app.newEnvUserName,
                                              app.newEnvUserSudo, app.newEnvToolPacks)
                }
            }
        }
    }

    // ----------------------------------------------------------
    // VIEW B: LIVE PROGRESS & CANCELLATION PANEL (WHEN BUSY)
    // ----------------------------------------------------------
    ColumnLayout {
        Layout.fillWidth: true
        visible: backend.busy
        spacing: Style.padCard

        RowLayout {
            Layout.fillWidth: true

            Text {
                Layout.fillWidth: true
                elide: Text.ElideRight
                text: backend.taskStage
                color: theme.textPrimary
                font.family: Style.fontSans
                font.pixelSize: Style.fontBody
            }

            Text {
                text: backend.taskProgress + "%"
                color: theme.accentText
                font.family: Style.fontMono
                font.pixelSize: Style.fontBody
            }
        }

        MeterBar {
            Layout.fillWidth: true
            implicitHeight: Style.gapMd
            value: backend.taskProgress
            trackColor: theme.surfaceTrack
            minFillWidth: Style.gapSm
            showAtZero: true
            animationMs: 150
        }

        // Live terminal log output
        Rectangle {
            Layout.fillWidth: true
            Layout.preferredHeight: Style.controlHeight + Style.gap
            Layout.maximumHeight: Style.controlHeight + Style.gap
            radius: Math.min(Style.radiusMd, theme.radius)
            color: theme.surfaceInput
            border.width: Style.hairline
            border.color: theme.borderSubtle

            RowLayout {
                anchors.fill: parent
                anchors.leftMargin: Style.padCard
                anchors.rightMargin: Style.padCard
                spacing: Style.gapMd

                Text {
                    text: "$"
                    color: theme.accentText
                    font.family: Style.fontMono
                    font.pixelSize: Style.fontSmall
                }

                Text {
                    Layout.fillWidth: true
                    elide: Text.ElideLeft
                    text: backend.taskLog
                    color: theme.textMuted
                    font.family: Style.fontMono
                    font.pixelSize: Style.fontSmall
                }
            }
        }

        DialogFooter {
            leftActions: Text {
                text: qsTr("Creation is locked while an operation is running.")
                color: theme.textMuted
                font.family: Style.fontSans
                font.pixelSize: Style.fontSmall
            }

            ActionButton {
                label: qsTr("Cancel Creation")
                variant: "danger"
                onClicked: backend.cancelTask()
            }
        }
    }
}
