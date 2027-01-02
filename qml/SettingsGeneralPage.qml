pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// General preferences page extracted from `SettingsPanel.qml`.
Flickable {
    id: generalPage

    property bool defaultManagerCanSet: false
    property bool defaultManagerCanUnset: false
    property string defaultManagerState: ""
    property color defaultManagerStateColor: Theme.inkSecondary
    property string configBundleStatus: ""
    property bool configBundleFailed: false
    property var backendErrorFn: null
    property var localizeDetailFn: null
    property var hasToolbarExtraFn: null
    property var toggleToolbarExtraFn: null

    signal resetMenuRequested(var rowItem, var sourceItem, real localX, real localY)
    signal exportConfigBundleRequested()
    signal importConfigBundleRequested()


    contentWidth: width
    contentHeight: generalColumn.implicitHeight + 48
    clip: true
    flickableDirection: Flickable.VerticalFlick
    boundsBehavior: Flickable.StopAtBounds

    Column {
        id: generalColumn

        x: 24
        y: 20
        width: Math.min(Theme.readingMaxWidth, Math.max(320, generalPage.width - 48))
        spacing: 0

        SettingsPageHeader {
            title: qsTr("常规与工具栏")
            glyph: "gear"
        }

        SettingsSectionHeader {
            text: qsTr("浏览与交互")
        }

        SettingsCard {
        SettingsRow {
            onResetMenuRequested: function (r, s, x, y) { generalPage.resetMenuRequested(r, s, x, y) }
            label: qsTr("项目打开方式")
            onReset: ExplorerPrefs.setBool("singleClickOpen", false)

            Row {
                spacing: 2
                SettingsChoiceChip {
                    label: qsTr("双击打开")
                    selected: !ExplorerPrefs.singleClickOpen
                    onClicked: ExplorerPrefs.setBool("singleClickOpen", false)
                }
                SettingsChoiceChip {
                    label: qsTr("单击打开")
                    selected: ExplorerPrefs.singleClickOpen
                    onClicked: ExplorerPrefs.setBool("singleClickOpen", true)
                }
            }
        }

        SettingsRow {
            onResetMenuRequested: function (r, s, x, y) { generalPage.resetMenuRequested(r, s, x, y) }
            label: qsTr("直接键入行为")
            onReset: ExplorerPrefs.setString("typingAction", "jump")

            Row {
                spacing: 2
                SettingsChoiceChip {
                    label: qsTr("跳行定位")
                    selected: ExplorerPrefs.typingAction !== "filter"
                    onClicked: ExplorerPrefs.setString("typingAction", "jump")
                }
                SettingsChoiceChip {
                    label: qsTr("即时过滤")
                    selected: ExplorerPrefs.typingAction === "filter"
                    onClicked: ExplorerPrefs.setString("typingAction", "filter")
                }
            }
        }

        SettingsRow {
            onResetMenuRequested: function (r, s, x, y) { generalPage.resetMenuRequested(r, s, x, y) }
            label: qsTr("时间显示")
            onReset: ExplorerPrefs.setString("timestampFormat", "relative")

            Row {
                spacing: 2
                SettingsChoiceChip {
                    label: qsTr("相对时间")
                    selected: ExplorerPrefs.timestampFormat !== "absolute"
                    onClicked: ExplorerPrefs.setString("timestampFormat", "relative")
                }
                SettingsChoiceChip {
                    label: qsTr("完整时间")
                    selected: ExplorerPrefs.timestampFormat === "absolute"
                    onClicked: ExplorerPrefs.setString("timestampFormat", "absolute")
                }
            }
        }

        SettingsRow {
            onResetMenuRequested: function (r, s, x, y) { generalPage.resetMenuRequested(r, s, x, y) }
            label: qsTr("大小单位")
            onReset: ExplorerPrefs.setString("sizeUnits", "binary")

            Row {
                spacing: 2
                SettingsChoiceChip {
                    label: qsTr("二进制 (KiB)")
                    selected: ExplorerPrefs.sizeUnits !== "decimal"
                    onClicked: ExplorerPrefs.setString("sizeUnits", "binary")
                }
                SettingsChoiceChip {
                    label: qsTr("十进制 (KB)")
                    selected: ExplorerPrefs.sizeUnits === "decimal"
                    onClicked: ExplorerPrefs.setString("sizeUnits", "decimal")
                }
            }
        }

        SettingsRow {
            onResetMenuRequested: function (r, s, x, y) { generalPage.resetMenuRequested(r, s, x, y) }
            label: qsTr("新建标签页")
            onReset: ExplorerPrefs.setString("newTabTarget", "current")

            Row {
                spacing: 2
                SettingsChoiceChip {
                    label: qsTr("当前目录")
                    selected: ExplorerPrefs.newTabTarget === "current"
                    onClicked: ExplorerPrefs.setString("newTabTarget", "current")
                }
                SettingsChoiceChip {
                    label: qsTr("主目录")
                    selected: ExplorerPrefs.newTabTarget === "home"
                    onClicked: ExplorerPrefs.setString("newTabTarget", "home")
                }
                SettingsChoiceChip {
                    label: qsTr("概览页")
                    selected: ExplorerPrefs.newTabTarget === "overview"
                    onClicked: ExplorerPrefs.setString("newTabTarget", "overview")
                }
            }
        }

        SettingsRow {
            onResetMenuRequested: function (r, s, x, y) { generalPage.resetMenuRequested(r, s, x, y) }
            visible: Qt.platform.os === "windows"
            label: qsTr("属性对话框")
            onReset: ExplorerPrefs.setBool("nativeProperties", false)

            Row {
                spacing: 2
                SettingsChoiceChip {
                    label: qsTr("内置属性页")
                    selected: !ExplorerPrefs.nativeProperties
                    onClicked: ExplorerPrefs.setBool("nativeProperties", false)
                }
                SettingsChoiceChip {
                    label: qsTr("系统原生")
                    selected: ExplorerPrefs.nativeProperties
                    onClicked: ExplorerPrefs.setBool("nativeProperties", true)
                }
            }
        }

        SettingsRow {
            onResetMenuRequested: function (r, s, x, y) { generalPage.resetMenuRequested(r, s, x, y) }
            label: qsTr("启动时恢复标签页")
            onReset: ExplorerPrefs.setBool("restoreSession", false)

            Row {
                spacing: 2
                SettingsChoiceChip {
                    label: qsTr("关闭")
                    selected: !ExplorerPrefs.restoreSession
                    onClicked: ExplorerPrefs.setBool("restoreSession", false)
                }
                SettingsChoiceChip {
                    label: qsTr("开启")
                    selected: ExplorerPrefs.restoreSession
                    onClicked: ExplorerPrefs.setBool("restoreSession", true)
                }
            }
        }
        }


        SettingsSectionHeader {
            text: qsTr("复制与移动")
        }

        SettingsCard {
            SettingsRow {
                onResetMenuRequested: function (r, s, x, y) { generalPage.resetMenuRequested(r, s, x, y) }
                label: qsTr("传输队列模式")
                onReset: Workspace.applyTransferQueueMode("parallel")

                Row {
                    spacing: 2
                    SettingsChoiceChip {
                        label: qsTr("并发")
                        selected: Workspace.transferQueueMode === "parallel"
                        onClicked: Workspace.applyTransferQueueMode("parallel")
                    }
                    SettingsChoiceChip {
                        label: qsTr("同盘串行")
                        selected: Workspace.transferQueueMode === "same_drive_serial"
                        onClicked: Workspace.applyTransferQueueMode("same_drive_serial")
                    }
                    SettingsChoiceChip {
                        label: qsTr("顺序排队")
                        selected: Workspace.transferQueueMode === "serial"
                        onClicked: Workspace.applyTransferQueueMode("serial")
                    }
                }
            }

            SettingsRow {
                onResetMenuRequested: function (r, s, x, y) { generalPage.resetMenuRequested(r, s, x, y) }
                label: qsTr("拷贝后校验 (SHA-256)")
                onReset: Workspace.applyVerifyAfterCopy(false)

                Row {
                    spacing: 2
                    SettingsChoiceChip {
                        label: qsTr("关闭")
                        selected: !Workspace.verifyAfterCopy
                        onClicked: Workspace.applyVerifyAfterCopy(false)
                    }
                    SettingsChoiceChip {
                        label: qsTr("开启")
                        selected: Workspace.verifyAfterCopy
                        onClicked: Workspace.applyVerifyAfterCopy(true)
                    }
                }
            }

            SettingsRow {
                onResetMenuRequested: function (r, s, x, y) { generalPage.resetMenuRequested(r, s, x, y) }
                visible: Qt.platform.os === "linux"
                label: qsTr("保留完整元数据")
                onReset: Workspace.applyPreserveCopyMetadata(true)

                Row {
                    spacing: 2
                    SettingsChoiceChip {
                        label: qsTr("完整保留")
                        selected: Workspace.preserveCopyMetadata
                        onClicked: Workspace.applyPreserveCopyMetadata(true)
                    }
                    SettingsChoiceChip {
                        label: qsTr("仅基本权限")
                        selected: !Workspace.preserveCopyMetadata
                        onClicked: Workspace.applyPreserveCopyMetadata(false)
                    }
                }
            }
        }

        SettingsSectionHeader {
            text: qsTr("图形渲染")
            visible: Qt.platform.os === "linux"
        }

        SettingsCard {
            visible: Qt.platform.os === "linux"

            SettingsRow {
                onResetMenuRequested: function (r, s, x, y) { generalPage.resetMenuRequested(r, s, x, y) }
            visible: Qt.platform.os === "linux"
            label: qsTr("Vulkan 渲染后端")
            onReset: ExplorerPrefs.setBool("vulkanRhi", false)

            Row {
                spacing: 2
                SettingsChoiceChip {
                    label: qsTr("开启")
                    selected: ExplorerPrefs.vulkanRhi
                    onClicked: ExplorerPrefs.setBool("vulkanRhi", true)
                }
                SettingsChoiceChip {
                    label: qsTr("关闭")
                    selected: !ExplorerPrefs.vulkanRhi
                    onClicked: ExplorerPrefs.setBool("vulkanRhi", false)
                }
            }
        }
        }


        SettingsSectionHeader {
            text: qsTr("文件列表")
            visible: Qt.platform.os === "linux"
        }

        SettingsCard {
            visible: Qt.platform.os === "linux"

            SettingsRow {
                onResetMenuRequested: function (r, s, x, y) { generalPage.resetMenuRequested(r, s, x, y) }
                visible: Qt.platform.os === "linux"
                label: qsTr("懒加载元数据")
                onReset: ExplorerPrefs.setBool("lazyMetadata", false)

                Row {
                    spacing: 2
                    SettingsChoiceChip {
                        label: qsTr("关闭")
                        selected: !ExplorerPrefs.lazyMetadata
                        onClicked: ExplorerPrefs.setBool("lazyMetadata", false)
                    }
                    SettingsChoiceChip {
                        label: qsTr("开启")
                        selected: ExplorerPrefs.lazyMetadata
                        onClicked: ExplorerPrefs.setBool("lazyMetadata", true)
                    }
                }
            }
        }


        SettingsSectionHeader {
            text: qsTr("删除与安全确认")
        }

        SettingsCard {
        SettingsRow {
            onResetMenuRequested: function (r, s, x, y) { generalPage.resetMenuRequested(r, s, x, y) }
            label: qsTr("移到回收站前确认")
            onReset: ExplorerPrefs.setBool("confirmTrash", false)

            Row {
                spacing: 2
                SettingsChoiceChip {
                    label: qsTr("直接移入")
                    selected: !ExplorerPrefs.confirmTrash
                    onClicked: ExplorerPrefs.setBool("confirmTrash", false)
                }
                SettingsChoiceChip {
                    label: qsTr("弹窗确认")
                    selected: ExplorerPrefs.confirmTrash
                    onClicked: ExplorerPrefs.setBool("confirmTrash", true)
                }
            }
        }

        SettingsRow {
            onResetMenuRequested: function (r, s, x, y) { generalPage.resetMenuRequested(r, s, x, y) }
            label: qsTr("永久删除前确认")
            onReset: ExplorerPrefs.setBool("confirmDelete", true)

            Row {
                spacing: 2
                SettingsChoiceChip {
                    label: qsTr("直接删除")
                    selected: !ExplorerPrefs.confirmDelete
                    onClicked: ExplorerPrefs.setBool("confirmDelete", false)
                }
                SettingsChoiceChip {
                    label: qsTr("弹窗确认")
                    selected: ExplorerPrefs.confirmDelete
                    onClicked: ExplorerPrefs.setBool("confirmDelete", true)
                }
            }
        }
        }


        SettingsSectionHeader {
            text: qsTr("工具栏按钮")
        }

        SettingsCard {
            SettingsBlock {
                Flow {
                    width: parent.width
                    spacing: 8

                    Repeater {
                        model: [
                            { id: "newFolder", label: qsTr("新建文件夹") },
                            { id: "split", label: qsTr("分栏开关") },
                            { id: "terminal", label: qsTr("终端开关") },
                            { id: "copyPath", label: qsTr("复制当前路径") },
                            { id: "hidden", label: qsTr("隐藏文件开关") }
                        ]

                        delegate: SettingsChoiceChip {
                            required property var modelData
                            Accessible.role: Accessible.CheckBox
                            connected: false
                            label: modelData.label
                            selected: generalPage.hasToolbarExtraFn(modelData.id)
                            onClicked: generalPage.toggleToolbarExtraFn(modelData.id)
                        }
                    }
                }
            }

            SettingsRow {
                onResetMenuRequested: function (r, s, x, y) { generalPage.resetMenuRequested(r, s, x, y) }
                label: qsTr("工具栏默认布局")
                showReset: false

                M3Button {
                    variant: "tonal"
                    size: "md"
                    label: qsTr("恢复默认")
                    Accessible.name: qsTr("恢复默认工具栏")
                    onClicked: {
                        ExplorerPrefs.setString("toolbarLeading",
                                                "back,forward,up,refresh")
                        ExplorerPrefs.setString("toolbarTrailing",
                                                "search,trash,view,more")
                        ExplorerPrefs.setString("toolbarExtras", "")
                    }
                }
            }
        }


        SettingsSectionHeader {
            text: qsTr("配置备份与迁移")
        }

        SettingsCard {
            SettingsBlock {
                Text {
                    width: Math.min(parent.width, 620)
                    text: qsTr("打包导出或导入快捷键、自定义动作、标签定义、工作区、批量重命名预设与模板（不包含明文密码与连接凭据）。")
                    color: Theme.inkOnSurfaceVariant
                    font.pixelSize: Theme.typeCaption
                    wrapMode: Text.WordWrap
                }

                Row {
                    spacing: 8

                    M3Button {
                        variant: "tonal"
                        size: "lg"
                        label: qsTr("导出配置包…")
                        onClicked: generalPage.exportConfigBundleRequested()
                    }
                    M3Button {
                        variant: "tonal"
                        size: "lg"
                        label: qsTr("导入配置包…")
                        onClicked: generalPage.importConfigBundleRequested()
                    }
                }

                Text {
                    width: Math.min(parent.width, 620)
                    visible: text !== ""
                    text: generalPage.configBundleStatus
                    color: generalPage.configBundleFailed ? Theme.danger : Theme.inkOnSurfaceVariant
                    font.pixelSize: Theme.typeCaption
                    wrapMode: Text.WordWrap
                }
            }
        }


        SettingsSectionHeader {
            text: qsTr("默认文件管理器")
        }

        SettingsCard {
            SettingsBlock {
                Rectangle {
                    width: Math.min(parent.width, defaultStateRow.implicitWidth + 24)
                    height: 32
                    radius: 16
                    color: Workspace.defaultManagerIsDefault
                        ? Qt.rgba(Theme.success.r, Theme.success.g, Theme.success.b, 0.14)
                        : (Workspace.defaultManagerIsRegistered
                           ? Qt.rgba(Theme.warning.r, Theme.warning.g, Theme.warning.b, 0.14)
                           : Theme.surfaceContainer)

                    Row {
                        id: defaultStateRow
                        anchors.centerIn: parent
                        spacing: 8

                        Glyph {
                            visible: Workspace.defaultManagerBusy
                            anchors.verticalCenter: parent.verticalCenter
                            width: 14
                            height: 14
                            kind: "refresh"
                            tint: Theme.inkOnSurfaceVariant

                            RotationAnimator on rotation {
                                running: Workspace.defaultManagerBusy && Theme.motion
                                loops: Animation.Infinite
                                from: 0
                                to: 360
                                duration: Theme.motionSpin
                            }
                        }

                        Glyph {
                            visible: !Workspace.defaultManagerBusy && Workspace.defaultManagerIsDefault
                            anchors.verticalCenter: parent.verticalCenter
                            width: 14
                            height: 14
                            kind: "check"
                            tint: Theme.success
                        }

                        Rectangle {
                            visible: !Workspace.defaultManagerBusy && !Workspace.defaultManagerIsDefault
                            anchors.verticalCenter: parent.verticalCenter
                            width: 8
                            height: 8
                            radius: 4
                            color: generalPage.defaultManagerStateColor
                        }

                        Text {
                            anchors.verticalCenter: parent.verticalCenter
                            text: generalPage.defaultManagerState
                            color: generalPage.defaultManagerStateColor
                            font.pixelSize: Theme.typeCaption
                            font.weight: Theme.weightStrong
                            textFormat: Text.PlainText
                        }
                    }
                }

                Text {
                    width: Math.min(parent.width, 620)
                    visible: text !== ""
                    text: generalPage.localizeDetailFn(Workspace.defaultManagerDetail)
                    color: Theme.inkOnSurfaceVariant
                    font.pixelSize: Theme.typeCaption
                    wrapMode: Text.WordWrap
                }

                Row {
                    spacing: 8

                    M3Button {
                        variant: "filled"
                        size: "lg"
                        label: qsTr("设为默认")
                        enabled: generalPage.defaultManagerCanSet
                        onClicked: Workspace.setDefaultFileManager()
                    }
                    M3Button {
                        variant: "tonal"
                        size: "lg"
                        label: qsTr("取消默认")
                        enabled: generalPage.defaultManagerCanUnset
                        onClicked: Workspace.unsetDefaultFileManager()
                    }
                }

                Text {
                    width: Math.min(parent.width, 620)
                    visible: text !== ""
                    text: generalPage.backendErrorFn(Workspace.defaultManagerError)
                    color: Theme.danger
                    font.pixelSize: Theme.typeCaption
                    wrapMode: Text.WordWrap
                }
            }
        }
    }
}
