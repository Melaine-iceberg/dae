pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import "Localize.js" as Localize

// Unified lock-process inspection and blocked-operation recovery dialog.
//
// Two entry points, one surface:
// - `open(paths)`: opened manually from a row's context menu ("查看占用进程").
// - `openInUse(...)`: opened automatically when delete/move/rename/extract hits
//   a sharing/lock error, showing any already-identified processes (and running
//   a deeper scan when none arrived) plus inline "结束并重试" and footer "重试".
Dialog {
    id: root

    /// The paths the dialog inspects, in selection/operation order.
    property list<string> paths: []
    /// JSON spelling of `paths`, echoed by `fileHoldersFound`.
    property string request: ""
    property var holders: []
    property int scanned: 0
    property bool truncated: false
    property bool loading: false
    /// Status or error line shown above the process list.
    property string message: ""
    property bool messageIsError: false

    /// Blocked-operation context (populated by `openInUse`).
    property bool operationMode: false
    property string recordId: ""
    property string operationKind: ""
    property string targetName: ""
    property string detail: ""
    property bool retryable: false

    /// Pid whose end-task call is currently in flight.
    property int busyPid: -1
    /// Pid currently armed on second-click confirmation.
    property int confirmingPid: -1
    /// Whether the armed confirmation will immediately retry the blocked action.
    property bool confirmRetry: false
    /// Set while waiting for `onProcessEnded` triggered by "结束并重试".
    property bool pendingRetryAfterEnd: false

    signal retried(string recordId)
    signal closed()

    panelWidth: root.operationMode && root.retryable ? 640 : 560
    bodyHeight: 280
    heading: root.operationMode
        ? (root.actionVerb !== ""
            ? qsTr("%1无法完成：项目正在被使用").arg(root.actionVerb)
            : qsTr("操作无法完成：项目正在被使用"))
        : qsTr("查看占用进程")
    subtitle: root.operationMode
        ? (root.targetName !== "" ? root.targetName : root.targetLabel)
        : root.targetLabel

    onCancelRequested: root.close()

    function resetCommonState(): void {
        root.scanned = 0
        root.truncated = false
        root.message = ""
        root.messageIsError = false
        root.busyPid = -1
        root.confirmingPid = -1
        root.confirmRetry = false
        root.pendingRetryAfterEnd = false
    }

    function open(paths: list<string>): void {
        root.operationMode = false
        root.recordId = ""
        root.operationKind = ""
        root.targetName = ""
        root.detail = ""
        root.retryable = false
        root.paths = paths
        root.request = JSON.stringify(root.paths)
        root.holders = []
        root.resetCommonState()
        root.loading = root.paths.length > 0
        root.show()
        if (root.paths.length > 0)
            Workspace.fileHolders(root.paths)
    }

    function openInUse(
        recordId: string,
        kind: string,
        targetName: string,
        paths: list<string>,
        detail: string,
        holdersJson: string,
        retryable: bool
    ): void {
        root.operationMode = true
        root.recordId = recordId
        root.operationKind = kind
        root.targetName = targetName
        root.paths = paths
        root.request = JSON.stringify(root.paths)
        root.detail = detail
        root.retryable = retryable
        root.holders = []
        root.resetCommonState()

        if (holdersJson !== "") {
            try {
                const parsed = JSON.parse(holdersJson)
                if (Array.isArray(parsed))
                    root.holders = parsed
            } catch (error) {
                root.holders = []
            }
        }

        // If the failing OS error carried no process list, run the deep lock
        // query right away so the user still gets actionable rows here.
        root.loading = root.holders.length === 0 && root.paths.length > 0
        root.show()
        if (root.loading)
            Workspace.fileHolders(root.paths)
    }

    function close(): void {
        root.loading = false
        root.pendingRetryAfterEnd = false
        root.dismiss()
        root.closed()
    }

    function retryNow(): void {
        const id = root.recordId
        root.loading = false
        root.pendingRetryAfterEnd = false
        root.dismiss()
        root.retried(id)
    }

    function reload(): void {
        if (root.loading || root.paths.length === 0)
            return
        root.loading = true
        root.message = ""
        root.messageIsError = false
        root.confirmingPid = -1
        root.confirmRetry = false
        root.request = JSON.stringify(root.paths)
        Workspace.fileHolders(root.paths)
    }

    function applyReport(request: string, report: string, error: string): void {
        if (request !== root.request)
            return
        root.loading = false
        root.busyPid = -1
        if (error !== "") {
            root.holders = []
            root.messageIsError = true
            root.message = qsTr("无法检查所选项目：%1").arg(Localize.message(error))
            return
        }
        try {
            const parsed = JSON.parse(report)
            root.holders = parsed.holders || []
            root.scanned = parsed.scanned || 0
            root.truncated = parsed.truncated === true
        } catch (parseError) {
            root.holders = []
            root.messageIsError = true
            root.message = qsTr("无法读取查询结果")
        }
    }

    /// The first click arms confirmation; the second ends the process (and
    /// optionally retries the blocked file operation once it exits).
    function requestEnd(holder: var, retryAfterEnd: bool): void {
        if (root.busyPid >= 0)
            return
        const pid = Number(holder.pid)
        if (root.confirmingPid !== pid || root.confirmRetry !== retryAfterEnd) {
            root.confirmingPid = pid
            root.confirmRetry = retryAfterEnd
            root.message = ""
            root.messageIsError = false
            return
        }

        root.busyPid = pid
        root.confirmingPid = -1
        root.confirmRetry = false
        root.pendingRetryAfterEnd = retryAfterEnd && root.operationMode && root.retryable
        Workspace.endProcess(pid)
    }

    function copyDetails(): void {
        const lines = []
        if (root.targetName !== "" || root.targetLabel !== "")
            lines.push((root.targetName !== "" ? root.targetName : root.targetLabel))
        for (let index = 0; index < root.holders.length; index += 1) {
            const holder = root.holders[index]
            let line = String(holder.name) + " (PID " + String(holder.pid) + ")"
            if (holder.executable)
                line += " - " + String(holder.executable)
            lines.push(line)
        }
        if (lines.length === 0)
            return
        if (Workspace.copyText(lines.join("\n"))) {
            root.messageIsError = false
            root.message = qsTr("已复制进程列表")
        } else {
            root.messageIsError = true
            root.message = qsTr("无法写入剪贴板")
        }
    }

    Connections {
        target: Workspace

        function onFileHoldersFound(request: string, report: string, error: string): void {
            root.applyReport(request, report, error)
        }

        function onProcessEnded(pid: int, ok: bool, message: string): void {
            if (pid !== root.busyPid)
                return
            root.busyPid = -1
            if (!ok) {
                root.pendingRetryAfterEnd = false
                root.messageIsError = true
                root.message = qsTr("无法结束进程：%1").arg(Localize.message(message))
                return
            }
            if (root.pendingRetryAfterEnd && root.operationMode && root.retryable
                    && root.recordId !== "") {
                root.retryNow()
                return
            }
            root.pendingRetryAfterEnd = false
            root.reload()
        }
    }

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

    readonly property string targetLabel: {
        if (root.paths.length === 0)
            return ""
        const first = String(root.paths[0])
        const slash = Math.max(first.lastIndexOf("/"), first.lastIndexOf("\\"))
        const name = slash >= 0 ? first.slice(slash + 1) : first
        if (root.paths.length === 1)
            return name
        return qsTr("%1 等 %2 项").arg(name).arg(root.paths.length)
    }

    readonly property string localizedDetail: root.detail !== ""
        ? String(Localize.message(root.detail))
        : ""

    readonly property string statusText: {
        if (root.loading)
            return root.operationMode ? qsTr("正在查找占用进程…") : qsTr("正在检查占用进程…")
        if (root.holders.length === 0) {
            return root.operationMode
                ? qsTr("未发现明确占用进程，请关闭相关程序后点击“重试”。")
                : qsTr("未发现正在占用这些项目的进程。")
        }
        if (root.operationMode && root.holders.length === 1) {
            return qsTr("“%1”正在使用此项目，关闭或结束该进程后即可继续。")
                .arg(String(root.holders[0].name))
        }
        return root.operationMode
            ? qsTr("以下 %n 个进程正在使用目标项目：", "", root.holders.length)
            : qsTr("发现 %n 个正在占用这些项目的进程：", "", root.holders.length)
    }

    readonly property string scanHint: {
        if (root.loading || root.scanned <= 0)
            return ""
        let text = qsTr("已检查 %n 个文件", "", root.scanned)
        if (root.truncated)
            text += qsTr("；目录过大，仅检查了前 %n 个文件", "", root.scanned)
        return text
    }

    Column {
        id: headerInfo
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        spacing: 4

        Text {
            width: parent.width
            text: root.statusText
            color: root.operationMode && root.holders.length > 0
                ? Theme.ink : Theme.inkSecondary
            font.pixelSize: Theme.typeBody
            wrapMode: Text.Wrap
            maximumLineCount: 2
            elide: Text.ElideRight
            Accessible.role: Accessible.StaticText
            Accessible.name: text
        }

        Text {
            width: parent.width
            visible: root.localizedDetail !== ""
            text: root.localizedDetail
            color: Theme.inkTertiary
            font.pixelSize: Theme.typeMicro
            elide: Text.ElideRight
        }

        Text {
            width: parent.width
            visible: root.message !== ""
            text: root.message
            color: root.messageIsError ? Theme.danger : Theme.success
            font.pixelSize: Theme.typeMicro
            wrapMode: Text.Wrap
            maximumLineCount: 2
            elide: Text.ElideRight
        }
    }

    ListView {
        id: holderList
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: headerInfo.bottom
        anchors.topMargin: 10
        anchors.bottom: scanHintText.visible ? scanHintText.top : parent.bottom
        anchors.bottomMargin: scanHintText.visible ? 6 : 0
        model: root.holders
        clip: true
        reuseItems: true
        boundsBehavior: Flickable.StopAtBounds

        delegate: Item {
            id: holderRow

            required property int index
            required property var modelData

            width: holderList.width
            height: 44

            property bool reusing: false
            readonly property int pid: Number(modelData.pid)
            readonly property string processName: String(modelData.name || "")
            readonly property string executablePath: modelData.executable
                ? String(modelData.executable) : ""

            ListView.onPooled: holderRow.reusing = true
            ListView.onReused: {
                holderRow.reusing = true
                Qt.callLater(function () {
                    if (holderRow !== null)
                        holderRow.reusing = false
                })
            }

            Rectangle {
                anchors.fill: parent
                radius: Theme.radiusSm
                color: rowHover.containsMouse ? Theme.hover : "transparent"
            }

            Row {
                id: rowActions
                anchors.right: parent.right
                anchors.rightMargin: 6
                anchors.verticalCenter: parent.verticalCenter
                spacing: 8

                Text {
                    anchors.verticalCenter: parent.verticalCenter
                    text: "PID " + holderRow.pid
                    color: Theme.inkTertiary
                    font.pixelSize: Theme.typeMicro
                    font.family: Theme.monoFamily
                }

                DialogButton {
                    id: endButton
                    anchors.verticalCenter: parent.verticalCenter
                    reusing: holderRow.reusing
                    label: root.confirmingPid === holderRow.pid && !root.confirmRetry
                        ? qsTr("确认结束") : qsTr("结束进程")
                    tone: root.confirmingPid === holderRow.pid && !root.confirmRetry
                        ? "danger" : "quiet"
                    enabled: root.busyPid < 0 && holderRow.pid > 0
                    onClicked: root.requestEnd(holderRow.modelData, false)
                }

                DialogButton {
                    id: endRetryButton
                    visible: root.operationMode && root.retryable
                    anchors.verticalCenter: parent.verticalCenter
                    reusing: holderRow.reusing
                    label: root.confirmingPid === holderRow.pid && root.confirmRetry
                        ? qsTr("确认结束并重试") : qsTr("结束并重试")
                    tone: root.confirmingPid === holderRow.pid && root.confirmRetry
                        ? "danger" : "primary"
                    enabled: root.busyPid < 0 && holderRow.pid > 0
                    onClicked: root.requestEnd(holderRow.modelData, true)
                }
            }

            Column {
                anchors.left: parent.left
                anchors.leftMargin: 8
                anchors.right: rowActions.left
                anchors.rightMargin: 12
                anchors.verticalCenter: parent.verticalCenter
                spacing: 1

                Text {
                    width: parent.width
                    text: holderRow.processName
                    color: Theme.ink
                    font.pixelSize: Theme.typeBody
                    elide: Text.ElideRight
                    textFormat: Text.PlainText
                }

                Text {
                    width: parent.width
                    visible: holderRow.executablePath !== ""
                    text: holderRow.executablePath
                    color: Theme.inkTertiary
                    font.pixelSize: Theme.typeMicro
                    font.family: Theme.monoFamily
                    elide: Text.ElideMiddle
                    textFormat: Text.PlainText
                }
            }

            MouseArea {
                id: rowHover
                Accessible.ignored: true
                anchors.left: parent.left
                anchors.top: parent.top
                anchors.bottom: parent.bottom
                anchors.right: rowActions.left
                hoverEnabled: true
                acceptedButtons: Qt.NoButton
            }
        }
    }

    ScrollBar {
        target: holderList
        anchors.right: holderList.right
        anchors.top: holderList.top
        anchors.bottom: holderList.bottom
    }

    Text {
        id: scanHintText
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        visible: root.scanHint !== ""
        text: root.scanHint
        color: Theme.inkTertiary
        font.pixelSize: Theme.typeMicro
        elide: Text.ElideRight
    }

    footer: Component {
        Item {
            implicitHeight: Theme.controlLg

            Row {
                anchors.left: parent.left
                anchors.leftMargin: 16
                anchors.verticalCenter: parent.verticalCenter
                spacing: 8

                DialogButton {
                    label: qsTr("重新检查")
                    tone: "quiet"
                    enabled: !root.loading && root.busyPid < 0 && root.paths.length > 0
                    onClicked: root.reload()
                }

                DialogButton {
                    label: qsTr("复制信息")
                    tone: "quiet"
                    enabled: root.holders.length > 0
                    onClicked: root.copyDetails()
                }
            }

            Row {
                anchors.right: parent.right
                anchors.rightMargin: 16
                anchors.verticalCenter: parent.verticalCenter
                spacing: 8

                DialogButton {
                    label: root.operationMode && root.retryable
                        ? qsTr("取消") : qsTr("关闭")
                    tone: root.operationMode && root.retryable ? "quiet" : "primary"
                    onClicked: root.close()
                }

                DialogButton {
                    visible: root.operationMode && root.retryable
                    label: qsTr("重试")
                    tone: "primary"
                    enabled: root.busyPid < 0
                    onClicked: root.retryNow()
                }
            }
        }
    }
}
