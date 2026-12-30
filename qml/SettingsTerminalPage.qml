pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// Terminal settings page extracted from `SettingsPanel.qml`.
Flickable {
    id: terminalPage

    property string errorText: ""
    property string statusText: ""
    readonly property alias fontSizeText: sizeInput.text
    readonly property alias lineHeightText: heightInput.text
    readonly property alias fontFamilyText: familyInput.text
    readonly property alias shellText: shellInput.text

    signal saveRequested()
    signal shellMenuRequested(var anchor)
    signal installIntegrationRequested()
    signal resetMenuRequested(var rowItem, var sourceItem, real localX, real localY)

    function syncTerminalFields(): void {
        sizeInput.text = Workspace.terminalFontSize
        terminalSizeScroll.value = Workspace.terminalFontSize
        heightInput.text = Workspace.terminalLineHeight.toFixed(2)
        familyInput.text = Workspace.terminalFontFamily
        shellInput.text = ExplorerPrefs.terminalShell
    }

    function setShellProgram(program: string): void {
        shellInput.text = program
    }

    contentWidth: width
    contentHeight: terminalColumn.implicitHeight + 48
    clip: true
    flickableDirection: Flickable.VerticalFlick
    boundsBehavior: Flickable.StopAtBounds

    Column {
        id: terminalColumn
        x: 24
        y: 20
        width: Math.min(Theme.readingMaxWidth, Math.max(320, terminalPage.width - 48))
        spacing: 0

        SettingsPageHeader {
            title: qsTr("终端")
            glyph: "terminal"
        }

        SettingsSectionHeader {
            text: qsTr("排版")
        }

        SettingsCard {
            SettingsRow {
                onResetMenuRequested: function (r, s, x, y) { terminalPage.resetMenuRequested(r, s, x, y) }
                label: qsTr("字号")
                showReset: false

                Flow {
                    spacing: 8

                    M3TextField {
                        id: sizeInput
                        width: 68
                        fieldHeight: Theme.controlLg
                        inputHints: Qt.ImhDigitsOnly
                        accessibleName: qsTr("字号")
                        onAccepted: terminalPage.saveRequested()
                        onEdited: {
                            const parsed = parseInt(sizeInput.text)
                            if (!isNaN(parsed) && parsed >= 8 && parsed <= 24
                                    && terminalSizeScroll.value !== parsed)
                                terminalSizeScroll.value = parsed
                        }
                    }

                    Row {
                        spacing: Theme.space050

                        M3Button {
                            variant: "icon"
                            size: "sm"
                            glyph: "minus"
                            tip: qsTr("减小终端字号")
                            anchors.verticalCenter: parent.verticalCenter
                            onClicked: terminalSizeScroll.step(-1)
                        }

                        ScrollField {
                            id: terminalSizeScroll
                            width: 132
                            rowHeight: Theme.controlLg
                            from: 8
                            to: 24
                            stepSize: 1
                            label: qsTr("终端字号")
                            unit: "px"
                            Component.onCompleted:
                                terminalSizeScroll.value = Workspace.terminalFontSize
                            onMoved: function (value) {
                                const next = String(value)
                                if (sizeInput.text !== next)
                                    sizeInput.text = next
                            }
                        }

                        M3Button {
                            variant: "icon"
                            size: "sm"
                            glyph: "plus"
                            tip: qsTr("增大终端字号")
                            anchors.verticalCenter: parent.verticalCenter
                            onClicked: terminalSizeScroll.step(1)
                        }

                        Text {
                            anchors.verticalCenter: parent.verticalCenter
                            leftPadding: 4
                            text: qsTr("8 – 24")
                            color: Theme.inkOnSurfaceVariant
                            font.pixelSize: Theme.typeCaption
                        }
                    }
                }
            }

            SettingsRow {
                onResetMenuRequested: function (r, s, x, y) { terminalPage.resetMenuRequested(r, s, x, y) }
                label: qsTr("行高")
                showReset: false

                Row {
                    spacing: 8

                    M3TextField {
                        id: heightInput
                        width: 90
                        fieldHeight: Theme.controlLg
                        accessibleName: qsTr("行高")
                        onAccepted: terminalPage.saveRequested()
                    }

                    Text {
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("0.80 – 3.00")
                        color: Theme.inkOnSurfaceVariant
                        font.pixelSize: Theme.typeCaption
                    }
                }
            }

            SettingsRow {
                onResetMenuRequested: function (r, s, x, y) { terminalPage.resetMenuRequested(r, s, x, y) }
                label: qsTr("字体")
                showReset: false

                M3TextField {
                    id: familyInput
                    width: Math.min(340, Math.max(140, terminalColumn.width - 180))
                    fieldHeight: Theme.controlLg
                    accessibleName: qsTr("字体")
                    placeholder: qsTr("默认等宽字体")
                    onAccepted: terminalPage.saveRequested()
                }
            }
        }

        SettingsSectionHeader {
            text: qsTr("Shell 与交互")
        }

        SettingsCard {
            SettingsRow {
                onResetMenuRequested: function (r, s, x, y) { terminalPage.resetMenuRequested(r, s, x, y) }
                label: qsTr("Shell")
                showReset: false
            }

            SettingsBlock {
                segmentJoin: true

                Row {
                    width: parent.width
                    spacing: 8

                    M3TextField {
                        id: shellInput
                        width: Math.max(120, Math.min(360,
                            parent.width - shellPickerButton.width - 8))
                        fieldHeight: Theme.controlLg
                        mono: true
                        accessibleName: qsTr("Shell")
                        placeholder: qsTr("默认 Shell")
                        onAccepted: terminalPage.saveRequested()
                        /// A hand-typed command is the custom path; picking a
                        /// profile from the menu is the other one.
                        onEdited: ExplorerPrefs.setString("terminalProfile", "")
                    }

                    M3Button {
                        variant: "tonal"
                        id: shellPickerButton
                        size: "lg"
                        label: qsTr("已安装的 Shell…")
                        onClicked: terminalPage.shellMenuRequested(shellPickerButton)
                    }
                }
            }

            SettingsRow {
                onResetMenuRequested: function (r, s, x, y) { terminalPage.resetMenuRequested(r, s, x, y) }
                visible: Qt.platform.os === "windows"
                label: qsTr("Shell 集成")
                showReset: false

                M3Button {
                    variant: "tonal"
                    size: "md"
                    label: qsTr("安装到 PowerShell $PROFILE")
                    onClicked: terminalPage.installIntegrationRequested()
                }
            }

            SettingsRow {
                onResetMenuRequested: function (r, s, x, y) { terminalPage.resetMenuRequested(r, s, x, y) }
                label: qsTr("选中即复制")
                onReset: ExplorerPrefs.setBool("copyOnSelect", false)

                Row {
                    spacing: 2

                    Repeater {
                        model: [
                            { value: false, label: qsTr("关闭") },
                            { value: true, label: qsTr("开启") }
                        ]
                        delegate: SettingsChoiceChip {
                            required property var modelData
                            label: modelData.label
                            selected: ExplorerPrefs.copyOnSelect === modelData.value
                            onClicked: ExplorerPrefs.setBool("copyOnSelect",
                                                             modelData.value)
                        }
                    }
                }
            }
        }

        Item { width: 1; height: 16 }

        Text {
            id: terminalErrorText
            width: Math.min(parent.width, 620)
            visible: text !== ""
            bottomPadding: 10
            text: terminalPage.errorText
            color: Theme.danger
            font.pixelSize: Theme.typeCaption
            wrapMode: Text.WordWrap
        }

        Row {
            spacing: 12

            M3Button {
                variant: "filled"
                size: "lg"
                label: qsTr("保存终端设置")
                onClicked: terminalPage.saveRequested()
            }

            Row {
                visible: terminalPage.statusText !== ""
                anchors.verticalCenter: parent.verticalCenter
                spacing: 6

                Glyph {
                    anchors.verticalCenter: parent.verticalCenter
                    width: 14
                    height: 14
                    kind: "check"
                    tint: Theme.success
                }

                Text {
                    id: terminalStatusText
                    anchors.verticalCenter: parent.verticalCenter
                    text: terminalPage.statusText
                    color: Theme.success
                    font.pixelSize: Theme.typeCaption
                }
            }
        }
    }
}
