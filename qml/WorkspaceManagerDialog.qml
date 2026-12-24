pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import "Localize.js" as Localize

// Save, switch, rename, and delete Named Workspaces (tabs + split layout + locked roots).
FocusScope {
    id: root

    property bool dark: true
    property color accent: Theme.accent

    property var workspaces: []
    property string editingId: ""
    property string feedbackText: ""
    property bool feedbackError: false

    /// Provided by `ShellWindow` when opening the dialog so "保存" captures the
    /// live window state immediately.
    property var captureSnapshot: null

    readonly property color textColor: Theme.ink
    readonly property color mutedColor: Theme.inkSecondary
    readonly property color subtleColor: Theme.inkTertiary
    readonly property color hairline: Theme.hairline

    signal applyLayoutRequested(string id, string name, string layoutJson)
    signal closed()

    visible: false
    z: 1009
    focus: visible

    Accessible.role: Accessible.Dialog
    Accessible.name: qsTr("命名工作区")

    Connections {
        target: WorkspaceStore

        function onWorkspacesJsonChanged() {
            root.reloadList()
        }

        function onWorkspaceSaved(id, name) {
            nameInput.text = ""
            root.feedbackText = qsTr("已保存工作区“%1”").arg(name)
            root.feedbackError = false
        }

        function onWorkspaceLoaded(id, name, layoutJson) {
            root.applyLayoutRequested(id, name, layoutJson)
            root.close()
        }

        function onErrorChanged() {
            if (WorkspaceStore.error !== "") {
                root.feedbackText = Localize.message(WorkspaceStore.error)
                root.feedbackError = true
            }
        }
    }

    function open(): void {
        WorkspaceStore.reload()
        root.reloadList()
        root.editingId = ""
        root.feedbackText = ""
        root.feedbackError = false
        nameInput.text = ""
        root.visible = true
        modalFrame.activateModal()
        Qt.callLater(function () {
            if (root.visible)
                nameInput.focusInput()
        })
    }

    function close(): void {
        root.visible = false
        root.closed()
    }

    function reloadList(): void {
        try {
            const parsed = JSON.parse(WorkspaceStore.workspacesJson)
            root.workspaces = Array.isArray(parsed) ? parsed : []
        } catch (err) {
            root.workspaces = []
        }
    }

    function saveNew(): void {
        const clean = nameInput.text.trim()
        if (clean === "") {
            root.feedbackText = qsTr("请输入工作区名称")
            root.feedbackError = true
            return
        }
        const payload = root.captureSnapshot ? root.captureSnapshot() : "{}"
        WorkspaceStore.saveWorkspace("", clean, payload)
    }

    ModalOverlay {
        id: modalFrame
        anchors.fill: parent
        active: root.visible
        dark: root.dark
        accessibleTitle: root.Accessible.name
        panelWidth: Math.min(580, root.width - 40)
        panelHeight: Math.min(500, root.height - 40)
        radius: Theme.radiusXl

        onScrimCanceled: root.close()
        onEscapePressed: root.close()

        Column {
            id: bodyCol
            anchors.fill: parent
            anchors.margins: 18
            spacing: 10

            DialogHeader {
                width: parent.width
                title: qsTr("命名工作区")
                subtitle: WorkspaceStore.activeWorkspaceName !== ""
                    ? qsTr("当前激活：%1").arg(WorkspaceStore.activeWorkspaceName)
                    : ""
                onCloseRequested: root.close()
            }

            // ---- Create / Snapshot Row ------------------------------------
            Row {
                width: parent.width
                height: 36
                spacing: 8

                Item {
                    width: parent.width - 104
                    height: parent.height

                    M3TextField {
                        id: nameInput
                        width: parent.width
                        anchors.verticalCenter: parent.verticalCenter
                        fieldHeight: Theme.controlLg
                        accessibleName: qsTr("新工作区名称")
                        placeholder: qsTr("工作区名称")
                        onAccepted: root.saveNew()
                    }
                }

                Rectangle {
                    width: 96
                    height: 36
                    radius: Theme.radiusMd
                    color: saveMouse.containsMouse ? Theme.accentHover : root.accent

                    Text {
                        anchors.centerIn: parent
                        text: qsTr("保存当前")
                        color: Theme.inkOnAccent
                        font.pixelSize: Theme.typeCaption
                        font.weight: Font.Medium
                    }

                    MouseArea {
                        id: saveMouse
                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("保存为命名工作区")
                        anchors.fill: parent
                        hoverEnabled: true
                        onClicked: root.saveNew()
                    }
                }
            }

            Text {
                visible: root.feedbackText !== ""
                width: parent.width
                text: root.feedbackText
                color: root.feedbackError ? Theme.danger : root.accent
                font.pixelSize: Theme.typeMicro
            }

            // ---- Saved workspaces list -------------------------------------
            Rectangle {
                width: parent.width
                height: Math.max(180, bodyCol.height - (root.feedbackText !== "" ? 176 : 152))
                radius: Theme.radiusMd
                color: Theme.field
                border.width: 1
                border.color: root.hairline
                clip: true

                Text {
                    anchors.centerIn: parent
                    visible: root.workspaces.length === 0
                    text: qsTr("暂无已保存的工作区")
                    color: root.subtleColor
                    font.pixelSize: Theme.typeCaption
                }

                ListView {
                    id: wsList
                    anchors.fill: parent
                    anchors.margins: 6
                    clip: true
                    spacing: 4
                    model: root.workspaces

                    delegate: Rectangle {
                        id: wsRow
                        required property var modelData
                        readonly property bool isActive: modelData.id === WorkspaceStore.activeWorkspaceId
                        readonly property bool isEditing: root.editingId === modelData.id

                        width: wsList.width
                        height: 54
                        radius: Theme.radiusSm
                        color: isActive ? Theme.accentSoft : (wsHover.containsMouse ? Theme.hover : "transparent")
                        border.width: isActive ? 1 : 0
                        border.color: root.accent

                        MouseArea {
                            id: wsHover
                            Accessible.ignored: true
                            anchors.fill: parent
                            hoverEnabled: true
                            acceptedButtons: Qt.NoButton
                        }

                        Row {
                            anchors.fill: parent
                            anchors.leftMargin: 12
                            anchors.rightMargin: 10
                            spacing: 10

                            Column {
                                width: Math.max(120, parent.width - 236)
                                anchors.verticalCenter: parent.verticalCenter
                                spacing: 3

                                Text {
                                    visible: !wsRow.isEditing
                                    width: parent.width
                                    text: wsRow.modelData.name
                                    color: root.textColor
                                    font.pixelSize: Theme.typeRow
                                    font.weight: wsRow.isActive ? Font.DemiBold : Font.Normal
                                    elide: Text.ElideRight
                                }

                                TextInput {
                                    id: renameField
                                    visible: wsRow.isEditing
                                    width: parent.width
                                    height: 22
                                    text: wsRow.modelData.name
                                    color: root.textColor
                                    selectionColor: root.accent
                                    selectedTextColor: Theme.inkOnAccent
                                    font.pixelSize: Theme.typeRow
                                    verticalAlignment: TextInput.AlignVCenter
                                    Accessible.role: Accessible.EditableText
                                    Accessible.name: qsTr("重命名工作区")
                                    Keys.onReturnPressed: {
                                        WorkspaceStore.renameWorkspace(wsRow.modelData.id, text)
                                        root.editingId = ""
                                    }
                                    Keys.onEscapePressed: root.editingId = ""
                                }

                                Text {
                                    width: parent.width
                                    readonly property int tabsCount: (wsRow.modelData.tabCount || 0)
                                        + (wsRow.modelData.splitTabCount || 0)
                                    text: qsTr("%1 个标签页").arg(tabsCount)
                                        + (wsRow.modelData.splitEnabled ? qsTr(" · 双栏") : "")
                                        + (wsRow.modelData.lockedCount > 0
                                            ? qsTr(" · %1 个锁定根").arg(wsRow.modelData.lockedCount) : "")
                                    color: root.mutedColor
                                    font.pixelSize: Theme.typeMicro
                                }
                            }

                            Row {
                                anchors.verticalCenter: parent.verticalCenter
                                spacing: 4

                                Rectangle {
                                    width: 50
                                    height: 26
                                    radius: Theme.radiusSm
                                    color: switchMouse.containsMouse ? Theme.accentHover : root.accent

                                    Text {
                                        anchors.centerIn: parent
                                        text: qsTr("切换")
                                        color: Theme.inkOnAccent
                                        font.pixelSize: Theme.typeMicro
                                    }

                                    MouseArea {
                                        id: switchMouse
                                        Accessible.role: Accessible.Button
                                        Accessible.name: qsTr("切换到工作区 %1").arg(wsRow.modelData.name)
                                        anchors.fill: parent
                                        hoverEnabled: true
                                        onClicked: WorkspaceStore.openWorkspace(wsRow.modelData.id)
                                    }
                                }

                                Rectangle {
                                    width: Math.max(50, updateBtnLabel.implicitWidth + 16)
                                    height: 26
                                    radius: Theme.radiusSm
                                    color: updateMouse.containsMouse ? Theme.surface : "transparent"
                                    border.width: 1
                                    border.color: root.hairline

                                    Text {
                                        id: updateBtnLabel
                                        anchors.centerIn: parent
                                        text: qsTr("更新")
                                        color: root.textColor
                                        font.pixelSize: Theme.typeMicro
                                    }

                                    MouseArea {
                                        id: updateMouse
                                        Accessible.role: Accessible.Button
                                        Accessible.name: qsTr("用当前布局更新 %1").arg(wsRow.modelData.name)
                                        anchors.fill: parent
                                        hoverEnabled: true
                                        onClicked: {
                                            const payload = root.captureSnapshot ? root.captureSnapshot() : "{}"
                                            WorkspaceStore.saveWorkspace(wsRow.modelData.id, wsRow.modelData.name, payload)
                                        }
                                    }
                                }

                                Rectangle {
                                    width: Math.max(50, renBtnLabel.implicitWidth + 16)
                                    height: 26
                                    radius: Theme.radiusSm
                                    color: renMouse.containsMouse ? Theme.surface : "transparent"
                                    border.width: 1
                                    border.color: root.hairline

                                    Text {
                                        id: renBtnLabel
                                        anchors.centerIn: parent
                                        text: qsTr("改名")
                                        color: root.mutedColor
                                        font.pixelSize: Theme.typeMicro
                                    }

                                    MouseArea {
                                        id: renMouse
                                        Accessible.role: Accessible.Button
                                        Accessible.name: qsTr("重命名工作区 %1").arg(wsRow.modelData.name)
                                        anchors.fill: parent
                                        hoverEnabled: true
                                        onClicked: root.editingId = wsRow.isEditing ? "" : wsRow.modelData.id
                                    }
                                }

                                Rectangle {
                                    width: Math.max(44, delBtnLabel.implicitWidth + 16)
                                    height: 26
                                    radius: Theme.radiusSm
                                    color: delMouse.containsMouse ? Theme.hover : "transparent"
                                    border.width: 1
                                    border.color: Theme.danger

                                    Text {
                                        id: delBtnLabel
                                        anchors.centerIn: parent
                                        text: qsTr("删除")
                                        color: Theme.danger
                                        font.pixelSize: Theme.typeMicro
                                    }

                                    MouseArea {
                                        id: delMouse
                                        Accessible.role: Accessible.Button
                                        Accessible.name: qsTr("删除工作区 %1").arg(wsRow.modelData.name)
                                        anchors.fill: parent
                                        hoverEnabled: true
                                        onClicked: WorkspaceStore.deleteWorkspace(wsRow.modelData.id)
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // ---- Footer ----------------------------------------------------
            Item {
                width: parent.width
                height: Theme.controlMd

                Rectangle {
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    width: 78
                    height: Theme.controlMd
                    radius: Theme.radiusSm
                    color: closeBtnMouse.containsMouse ? Theme.hover : "transparent"
                    border.width: 1
                    border.color: root.hairline

                    Text {
                        anchors.centerIn: parent
                        text: qsTr("关闭")
                        color: root.mutedColor
                        font.pixelSize: Theme.typeCaption
                    }

                    MouseArea {
                        id: closeBtnMouse
                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("关闭")
                        anchors.fill: parent
                        hoverEnabled: true
                        onClicked: root.close()
                    }
                }
            }
        }
    }
}
