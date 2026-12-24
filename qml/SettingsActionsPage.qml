pragma ComponentBehavior: Bound
import QtQuick
import Qt.labs.synchronizer
import dae 1.0

// Custom external actions page extracted from `SettingsPanel.qml`.
Flickable {
    id: actionsPage

    property var actionDefinitions: []
    property string newActionName: ""
    property string newActionCommand: "code"
    property string newActionArgs: "%d"
    property string newActionSelection: "directory"
    property string newActionExtensions: ""
    property string newActionCategories: ""
    property string newActionPlacement: "submenu"
    property bool newActionTerminal: false

    signal refreshRequested()

    contentWidth: width
    contentHeight: actionsColumn.implicitHeight + 48
    clip: true
    flickableDirection: Flickable.VerticalFlick
    boundsBehavior: Flickable.StopAtBounds

    Column {
        id: actionsColumn
        x: 24
        y: 20
        width: Math.min(Theme.readingMaxWidth, Math.max(320, actionsPage.width - 48))
        spacing: 0

        SettingsPageHeader {
            title: qsTr("外部动作")
            glyph: "external"
        }

        SettingsSectionHeader {
            visible: actionsPage.actionDefinitions.length > 0
            text: qsTr("已配置动作")
        }

        SettingsCard {
            visible: actionsPage.actionDefinitions.length > 0

            Repeater {
                model: actionsPage.actionDefinitions

                delegate: SettingsBlock {
                    id: actionRow
                    required property var modelData
                    required property int index

                    spacing: 10

                    property string editName: modelData.name
                    property string editCommand: modelData.command
                    property string editArgs: modelData.args
                    property string editSelection: modelData.selection
                    property string editExtensions:
                        modelData.extensions !== undefined ? modelData.extensions : ""
                    property string editCategories:
                        modelData.categories !== undefined ? modelData.categories : ""
                    property string editPlacement:
                        modelData.placement !== undefined && modelData.placement !== ""
                            ? modelData.placement : "submenu"
                    property bool editTerminal: modelData.terminal === true

                    M3FieldGroup {
                        M3TextField {
                            width: Math.max(120, Math.min(200, (actionRow.width - 2) * 0.4))
                            fieldHeight: Theme.controlLg
                            accessibleName: qsTr("动作名称")
                            placeholder: qsTr("名称")
                            Synchronizer on text {
                                sourceObject: actionRow
                                sourceProperty: "editName"
                            }
                        }

                        M3TextField {
                            width: Math.max(120, Math.min(260, (actionRow.width - 2) * 0.6))
                            fieldHeight: Theme.controlLg
                            mono: true
                            accessibleName: qsTr("动作命令")
                            placeholder: qsTr("命令")
                            Synchronizer on text {
                                sourceObject: actionRow
                                sourceProperty: "editCommand"
                            }
                        }
                    }

                    Row {
                        spacing: 2

                        Repeater {
                            model: [
                                { value: "any", label: qsTr("任意") },
                                { value: "file", label: qsTr("文件") },
                                { value: "directory", label: qsTr("文件夹") },
                                { value: "multiple", label: qsTr("多选") }
                            ]
                            delegate: SettingsChoiceChip {
                                required property var modelData
                                label: modelData.label
                                selected: actionRow.editSelection === modelData.value
                                onClicked: actionRow.editSelection = modelData.value
                            }
                        }
                    }

                    M3TextField {
                        width: parent.width
                        fieldHeight: 46
                        multiline: true
                        mono: true
                        accessibleName: qsTr("动作参数")
                        Synchronizer on text {
                            sourceObject: actionRow
                            sourceProperty: "editArgs"
                        }
                    }

                    Row {
                        width: parent.width
                        spacing: 8

                        M3TextField {
                            width: Math.max(120, (parent.width - 8) / 2)
                            fieldHeight: Theme.controlLg
                            mono: true
                            accessibleName: qsTr("动作扩展名")
                            placeholder: qsTr("扩展名（如 jpg,png）")
                            Synchronizer on text {
                                sourceObject: actionRow
                                sourceProperty: "editExtensions"
                            }
                        }

                        M3TextField {
                            width: Math.max(120, (parent.width - 8) / 2)
                            fieldHeight: Theme.controlLg
                            mono: true
                            accessibleName: qsTr("动作类别")
                            placeholder: qsTr("类别（如 image,archive）")
                            Synchronizer on text {
                                sourceObject: actionRow
                                sourceProperty: "editCategories"
                            }
                        }
                    }

                    Flow {
                        width: parent.width
                        spacing: 8

                        Row {
                            spacing: 2

                            Repeater {
                                model: [
                                    { value: "submenu", label: qsTr("二级菜单") },
                                    { value: "inline", label: qsTr("首页上下文") },
                                    { value: "top", label: qsTr("首页顶部") }
                                ]
                                delegate: SettingsChoiceChip {
                                    required property var modelData
                                    label: modelData.label
                                    selected: actionRow.editPlacement === modelData.value
                                    onClicked: actionRow.editPlacement = modelData.value
                                }
                            }
                        }

                        SettingsChoiceChip {
                            Accessible.role: Accessible.CheckBox
                            connected: false
                            label: qsTr("终端运行")
                            selected: actionRow.editTerminal
                            onClicked: actionRow.editTerminal = !actionRow.editTerminal
                        }
                    }

                    Row {
                        spacing: 8

                        M3Button {
                            variant: "tonal"
                            size: "md"
                            enabled: actionRow.editName.trim() !== ""
                                && actionRow.editCommand.trim() !== ""
                            label: qsTr("保存")
                            Accessible.name: qsTr("保存动作")
                            onClicked: {
                                Workspace.saveCustomAction(actionRow.modelData.id,
                                    actionRow.editName, actionRow.editCommand,
                                    actionRow.editArgs, actionRow.editSelection,
                                    actionRow.editExtensions, actionRow.editCategories,
                                    actionRow.editPlacement, actionRow.editTerminal)
                                actionsPage.refreshRequested()
                            }
                        }

                        M3Button {
                            variant: "danger"
                            size: "md"
                            label: qsTr("删除")
                            Accessible.name: qsTr("删除动作")
                            onClicked: {
                                Workspace.removeCustomAction(actionRow.modelData.id)
                                actionsPage.refreshRequested()
                            }
                        }
                    }
                }
            }
        }

        SettingsSectionHeader {
            text: qsTr("新增动作")
        }

        SettingsCard {
            SettingsBlock {
                spacing: 12

                Flow {
                    width: parent.width
                    spacing: 8

                    Repeater {
                        model: [
                            {
                                label: qsTr("预设：VS Code 打开目录"),
                                name: qsTr("VS Code 打开"),
                                command: "code",
                                args: "%d",
                                selection: "directory",
                                placement: "top",
                                terminal: false
                            },
                            {
                                label: qsTr("预设：用文本编辑器打开文件"),
                                name: qsTr("用 Code 编辑"),
                                command: "code",
                                args: "%f",
                                selection: "file",
                                placement: "submenu",
                                terminal: false
                            },
                            {
                                label: qsTr("预设：Git 状态检查"),
                                name: qsTr("查看 Git 状态"),
                                command: "git",
                                args: "-C\n%d\nstatus",
                                selection: "any",
                                placement: "submenu",
                                terminal: true
                            }
                        ]

                        delegate: M3Button {
                            required property var modelData
                            variant: "tonal"
                            size: "md"
                            label: modelData.label
                            onClicked: {
                                actionsPage.newActionName = modelData.name
                                actionsPage.newActionCommand = modelData.command
                                actionsPage.newActionArgs = modelData.args
                                actionsPage.newActionSelection = modelData.selection
                                actionsPage.newActionPlacement = modelData.placement
                                actionsPage.newActionTerminal = modelData.terminal
                            }
                        }
                    }
                }

                M3FieldGroup {
                    M3TextField {
                        width: Math.max(120, Math.min(200, (actionsColumn.width - 34) * 0.4))
                        fieldHeight: Theme.controlLg
                        accessibleName: qsTr("新动作名称")
                        placeholder: qsTr("名称")
                        Synchronizer on text {
                            sourceObject: actionsPage
                            sourceProperty: "newActionName"
                        }
                    }

                    M3TextField {
                        width: Math.max(120, Math.min(260, (actionsColumn.width - 34) * 0.6))
                        fieldHeight: Theme.controlLg
                        mono: true
                        accessibleName: qsTr("新动作命令")
                        placeholder: qsTr("命令")
                        Synchronizer on text {
                            sourceObject: actionsPage
                            sourceProperty: "newActionCommand"
                        }
                    }
                }

                Row {
                    spacing: 2

                    Repeater {
                        model: [
                            { value: "any", label: qsTr("任意") },
                            { value: "file", label: qsTr("文件") },
                            { value: "directory", label: qsTr("文件夹") },
                            { value: "multiple", label: qsTr("多选") }
                        ]
                        delegate: SettingsChoiceChip {
                            required property var modelData
                            label: modelData.label
                            selected: actionsPage.newActionSelection === modelData.value
                            onClicked: actionsPage.newActionSelection = modelData.value
                        }
                    }
                }

                M3TextField {
                    width: parent.width
                    fieldHeight: 46
                    multiline: true
                    mono: true
                    accessibleName: qsTr("新动作参数")
                    Synchronizer on text {
                        sourceObject: actionsPage
                        sourceProperty: "newActionArgs"
                    }
                }

                Row {
                    width: parent.width
                    spacing: 8

                    M3TextField {
                        width: Math.max(120, (parent.width - 8) / 2)
                        fieldHeight: Theme.controlLg
                        mono: true
                        accessibleName: qsTr("新动作扩展名")
                        placeholder: qsTr("扩展名（如 jpg,png）")
                        Synchronizer on text {
                            sourceObject: actionsPage
                            sourceProperty: "newActionExtensions"
                        }
                    }

                    M3TextField {
                        width: Math.max(120, (parent.width - 8) / 2)
                        fieldHeight: Theme.controlLg
                        mono: true
                        accessibleName: qsTr("新动作类别")
                        placeholder: qsTr("类别（如 image,archive）")
                        Synchronizer on text {
                            sourceObject: actionsPage
                            sourceProperty: "newActionCategories"
                        }
                    }
                }

                Flow {
                    width: parent.width
                    spacing: 8

                    Row {
                        spacing: 2

                        Repeater {
                            model: [
                                { value: "submenu", label: qsTr("二级菜单") },
                                { value: "inline", label: qsTr("首页上下文") },
                                { value: "top", label: qsTr("首页顶部") }
                            ]
                            delegate: SettingsChoiceChip {
                                required property var modelData
                                label: modelData.label
                                selected: actionsPage.newActionPlacement === modelData.value
                                onClicked: actionsPage.newActionPlacement = modelData.value
                            }
                        }
                    }

                    SettingsChoiceChip {
                        Accessible.role: Accessible.CheckBox
                        connected: false
                        label: qsTr("终端运行")
                        selected: actionsPage.newActionTerminal
                        onClicked: actionsPage.newActionTerminal = !actionsPage.newActionTerminal
                    }
                }

                Row {
                    spacing: 8

                    M3Button {
                        variant: "filled"
                        size: "lg"
                        enabled: actionsPage.newActionName.trim() !== ""
                            && actionsPage.newActionCommand.trim() !== ""
                        label: qsTr("添加")
                        Accessible.name: qsTr("添加动作")
                        onClicked: {
                            if (actionsPage.newActionName.trim() === ""
                                    || actionsPage.newActionCommand.trim() === "")
                                return
                            Workspace.saveCustomAction("", actionsPage.newActionName,
                                actionsPage.newActionCommand, actionsPage.newActionArgs,
                                actionsPage.newActionSelection, actionsPage.newActionExtensions,
                                actionsPage.newActionCategories, actionsPage.newActionPlacement,
                                actionsPage.newActionTerminal)
                            actionsPage.newActionName = ""
                            actionsPage.newActionArgs = "%d"
                            actionsPage.newActionExtensions = ""
                            actionsPage.newActionCategories = ""
                            actionsPage.newActionPlacement = "submenu"
                            actionsPage.newActionTerminal = false
                            actionsPage.refreshRequested()
                        }
                    }

                    M3Button {
                        variant: "tonal"
                        size: "lg"
                        label: qsTr("恢复内置动作")
                        onClicked: {
                            Workspace.resetCustomActions()
                            actionsPage.refreshRequested()
                        }
                    }
                }
            }
        }
    }
}
