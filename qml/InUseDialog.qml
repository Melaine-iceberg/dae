pragma ComponentBehavior: Bound
import QtQuick
import "Localize.js" as Localize

// Shown when a file or folder operation fails because another application holds
// a lock on the target (or an open file / working directory inside a folder),
// naming the holding app(s) so the user can close them and retry.
Dialog {
    id: root

    property string recordId: ""
    property string operationKind: ""
    property string targetName: ""
    property list<string> paths: []
    property string detail: ""
    property var holders: []
    property bool retryable: true
    /// 0 = cancel/close, 1 = retry (primary when available), 2 = inspect holders.
    property int focusIndex: 1

    signal retried(string recordId)
    signal inspectRequested(list<string> paths)
    signal closed()

    readonly property string actionVerb: {
        switch (root.operationKind) {
        case "delete": return qsTr("删除")
        case "trash": return qsTr("移到回收站")
        case "move": return qsTr("移动")
        case "copy": return qsTr("复制")
        case "rename": return qsTr("重命名")
        case "compress": return qsTr("压缩")
        case "extract": return qsTr("解压缩")
        case "duplicate": return qsTr("创建副本")
        case "undo": return qsTr("撤销")
        case "redo": return qsTr("重做")
        default: return ""
        }
    }

    readonly property string summaryMessage: {
        if (root.holders.length === 1) {
            return qsTr("操作无法完成，因为“%1”正在使用此文件或文件夹。请关闭该应用后重试。")
                .arg(String(root.holders[0].name))
        }
        if (root.holders.length > 1) {
            return qsTr("操作无法完成，因为以下应用正在使用此文件或文件夹。请关闭这些应用后重试。")
        }
        return qsTr("操作无法完成，因为另一个应用正在使用此文件或文件夹。请关闭该应用后重试。")
    }

    readonly property string localizedDetail: root.detail !== ""
        ? String(Localize.message(root.detail))
        : ""

    readonly property int listHeight: root.holders.length > 0
        ? Math.min(184, root.holders.length * 40 + Math.max(0, root.holders.length - 1) * 2)
        : 0

    heading: {
        if (root.actionVerb === "") {
            return root.targetName !== ""
                ? qsTr("无法对“%1”完成操作").arg(root.targetName)
                : qsTr("无法完成操作")
        }
        return root.targetName !== ""
            ? qsTr("无法%1“%2”").arg(root.actionVerb).arg(root.targetName)
            : qsTr("无法%1").arg(root.actionVerb)
    }
    panelWidth: 520
    closeOnScrim: true
    customTabHandler: true
    bodyHeight: headerBlock.implicitHeight
        + (root.holders.length > 0 ? 12 + holderFrame.height : 0)

    function open(
        recordId: string,
        kind: string,
        targetName: string,
        paths: list<string>,
        detail: string,
        holdersJson: string,
        retryable: bool
    ): void {
        root.recordId = recordId
        root.operationKind = kind
        root.targetName = targetName
        root.paths = paths
        root.detail = detail
        root.retryable = retryable && recordId !== ""
        let parsed = []
        try {
            const data = JSON.parse(holdersJson)
            if (Array.isArray(data))
                parsed = data
        } catch (parseError) {
            parsed = []
        }
        root.holders = parsed
        root.focusIndex = root.retryable ? 1 : 0
        root.show()
    }

    function close(): void {
        root.visible = false
        root.closed()
    }

    function cancel(): void {
        root.close()
    }

    function retryNow(): void {
        const id = root.recordId
        root.visible = false
        root.retried(id)
    }

    function inspectHolders(): void {
        const targets = root.paths
        root.visible = false
        root.inspectRequested(targets)
    }

    function activateFocused(): void {
        if (root.focusIndex === 2 && root.paths.length > 0)
            root.inspectHolders()
        else if (root.focusIndex === 1 && root.retryable)
            root.retryNow()
        else
            root.cancel()
    }

    function cycleFocus(forward: bool): void {
        const order = []
        if (root.paths.length > 0)
            order.push(2)
        order.push(0)
        if (root.retryable)
            order.push(1)
        const current = order.indexOf(root.focusIndex)
        if (current < 0) {
            root.focusIndex = order[order.length - 1]
            return
        }
        const delta = forward ? 1 : -1
        const next = (current + delta + order.length) % order.length
        root.focusIndex = order[next]
    }

    onCancelRequested: root.cancel()
    onReturnPressed: root.activateFocused()
    onTabRequested: function (forward) { root.cycleFocus(forward) }

    Column {
        id: headerBlock

        width: parent.width
        spacing: 6

        Text {
            width: parent.width
            text: root.summaryMessage
            color: Theme.ink
            font.pixelSize: Theme.typeBody
            lineHeight: Theme.leadingBody
            wrapMode: Text.Wrap
            textFormat: Text.PlainText
        }

        Text {
            width: parent.width
            visible: root.localizedDetail !== ""
            text: root.localizedDetail
            color: Theme.inkTertiary
            font.pixelSize: Theme.typeMicro
            wrapMode: Text.Wrap
            textFormat: Text.PlainText
            maximumLineCount: 3
            elide: Text.ElideRight
        }
    }

    Rectangle {
        id: holderFrame

        anchors.top: headerBlock.bottom
        anchors.topMargin: 12
        anchors.left: parent.left
        anchors.right: parent.right
        visible: root.holders.length > 0
        height: root.listHeight + 8
        radius: Theme.radiusMd
        color: Theme.surfaceContainer
        border.width: 1
        border.color: Theme.outlineVariant

        ListView {
            id: holderList

            anchors.fill: parent
            anchors.margins: 4
            clip: true
            boundsBehavior: Flickable.StopAtBounds
            model: root.holders
            spacing: 2

            delegate: Item {
                id: holderRow

                required property var modelData

                width: holderList.width
                height: 40

                readonly property int pid: Number(modelData.pid)
                readonly property string processName: String(modelData.name)

                Rectangle {
                    anchors.fill: parent
                    radius: Theme.radiusSm
                    color: rowHover.hovered ? Theme.hover : "transparent"

                    HoverHandler { id: rowHover }
                }

                Rectangle {
                    id: appDot
                    anchors.left: parent.left
                    anchors.leftMargin: 10
                    anchors.verticalCenter: parent.verticalCenter
                    width: 8
                    height: 8
                    radius: 4
                    color: Theme.warning
                }

                Text {
                    anchors.left: appDot.right
                    anchors.leftMargin: 10
                    anchors.right: pidText.left
                    anchors.rightMargin: 12
                    anchors.verticalCenter: parent.verticalCenter
                    text: holderRow.processName
                    color: Theme.ink
                    font.pixelSize: Theme.typeBody
                    font.weight: Theme.weightMedium
                    elide: Text.ElideRight
                    textFormat: Text.PlainText
                }

                Text {
                    id: pidText
                    anchors.right: parent.right
                    anchors.rightMargin: 10
                    anchors.verticalCenter: parent.verticalCenter
                    text: "PID " + holderRow.pid
                    color: Theme.inkTertiary
                    font.pixelSize: Theme.typeMicro
                    textFormat: Text.PlainText
                }
            }
        }
    }

    footer: Component {
        Item {
            implicitHeight: Theme.controlMd

            DialogButton {
                anchors.left: parent.left
                anchors.leftMargin: 16
                anchors.verticalCenter: parent.verticalCenter
                visible: root.paths.length > 0
                label: qsTr("查看占用进程")
                tone: "quiet"
                focused: root.focusIndex === 2
                onClicked: root.inspectHolders()
            }

            DialogButton {
                id: primaryButton
                anchors.right: parent.right
                anchors.rightMargin: 16
                anchors.verticalCenter: parent.verticalCenter
                visible: root.retryable
                label: qsTr("重试")
                tone: "primary"
                focused: root.focusIndex === 1
                onClicked: root.retryNow()
            }

            DialogButton {
                anchors.right: root.retryable ? primaryButton.left : parent.right
                anchors.rightMargin: root.retryable ? 8 : 16
                anchors.verticalCenter: parent.verticalCenter
                label: root.retryable ? qsTr("取消") : qsTr("关闭")
                tone: "quiet"
                focused: root.focusIndex === 0
                onClicked: root.cancel()
            }
        }
    }
}
