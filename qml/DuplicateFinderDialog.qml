pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import "Localize.js" as Localize

// 3-stage parallel duplicate file finder with smart keep rules, undoable
// trash cleanup, and safe same-volume hard-link deduplication.
FocusScope {
    id: root

    property bool dark: true
    property color accent: Theme.accent

    property string rootPath: ""
    property bool includeSubdirs: true
    property bool skipHidden: true
    property int minBytes: 1

    property var groups: []
    property var displayRows: []
    property var checkedPaths: ({})
    property int checkedCount: 0
    property double checkedBytes: 0
    property bool canHardLink: false
    property string feedbackText: ""
    property bool feedbackError: false

    readonly property color textColor: Theme.ink
    readonly property color mutedColor: Theme.inkSecondary
    readonly property color hairline: Theme.hairline

    signal closed()

    visible: false
    z: 1009
    focus: visible

    Accessible.role: Accessible.Dialog
    Accessible.name: qsTr("查找重复文件")

    Connections {
        target: DuplicateBridge

        function onResultJsonChanged() {
            root.applyScanResult()
        }

        function onHardlinkFinished(ok, message) {
            root.feedbackText = Localize.message(message)
            root.feedbackError = !ok
            if (ok && root.visible && root.rootPath !== "")
                root.startScan()
        }
    }

    Connections {
        target: Workspace

        function onOperationFinished(kind, _focus) {
            if (root.visible && kind === "trash" && root.rootPath !== "") {
                root.feedbackText = qsTr("已将选中的重复文件移入回收站（支持撤销）")
                root.feedbackError = false
                root.startScan()
            }
        }
    }

    function open(path: string): void {
        root.rootPath = path
        root.groups = []
        root.displayRows = []
        root.checkedPaths = ({})
        root.checkedCount = 0
        root.checkedBytes = 0
        root.canHardLink = false
        root.feedbackText = ""
        root.feedbackError = false
        root.visible = true
        modalFrame.activateModal()
        root.startScan()
    }

    function close(): void {
        if (DuplicateBridge.scanning)
            DuplicateBridge.cancelScan()
        root.visible = false
        root.closed()
    }

    function startScan(): void {
        if (root.rootPath === "")
            return
        root.groups = []
        root.displayRows = []
        root.checkedPaths = ({})
        root.recalcSelection()
        DuplicateBridge.startScan(
            root.rootPath,
            root.includeSubdirs,
            !root.skipHidden,
            root.minBytes
        )
    }

    function applyScanResult(): void {
        const raw = DuplicateBridge.resultJson
        let parsed = null
        try {
            parsed = JSON.parse(raw)
        } catch (error) {
            parsed = null
        }
        const groups = parsed && Array.isArray(parsed.groups) ? parsed.groups : []
        root.groups = groups

        const flat = []
        for (let gi = 0; gi < groups.length; gi += 1) {
            const g = groups[gi]
            flat.push({
                kind: "header",
                groupIndex: gi,
                hash: g.hash,
                sizeText: g.sizeText,
                wastedText: g.wastedText,
                itemCount: g.items.length
            })
            for (let ii = 0; ii < g.items.length; ii += 1) {
                const it = g.items[ii]
                flat.push({
                    kind: "item",
                    groupIndex: gi,
                    size: g.size,
                    path: it.path,
                    name: it.name,
                    relative: it.relative,
                    modifiedText: it.modifiedText,
                    modifiedMs: it.modifiedMs,
                    depth: it.depth
                })
            }
        }
        root.displayRows = flat
        if (groups.length > 0)
            root.applyRule("newest")
        else
            root.recalcSelection()
    }

    function applyRule(rule: string): void {
        const next = ({})
        if (rule !== "none") {
            for (let gi = 0; gi < root.groups.length; gi += 1) {
                const items = root.groups[gi].items
                if (!items || items.length < 2)
                    continue
                let keepIdx = 0
                for (let i = 1; i < items.length; i += 1) {
                    if (rule === "newest") {
                        if (items[i].modifiedMs > items[keepIdx].modifiedMs)
                            keepIdx = i
                    } else if (rule === "oldest") {
                        if (items[i].modifiedMs < items[keepIdx].modifiedMs)
                            keepIdx = i
                    } else if (rule === "shallowest") {
                        if (items[i].depth < items[keepIdx].depth)
                            keepIdx = i
                    }
                }
                for (let i = 0; i < items.length; i += 1) {
                    if (i !== keepIdx)
                        next[items[i].path] = true
                }
            }
        }
        root.checkedPaths = next
        root.recalcSelection()
    }

    function toggleChecked(path: string): void {
        const next = ({})
        for (const k in root.checkedPaths) {
            if (root.checkedPaths[k] === true)
                next[k] = true
        }
        if (next[path] === true)
            delete next[path]
        else
            next[path] = true
        root.checkedPaths = next
        root.recalcSelection()
    }

    function recalcSelection(): void {
        let count = 0
        let bytes = 0
        let validHardlink = true
        let hasAnyCheckedGroup = false

        for (let gi = 0; gi < root.groups.length; gi += 1) {
            const g = root.groups[gi]
            let groupChecked = 0
            for (let ii = 0; ii < g.items.length; ii += 1) {
                if (root.checkedPaths[g.items[ii].path] === true) {
                    groupChecked += 1
                    count += 1
                    bytes += g.size
                }
            }
            if (groupChecked > 0) {
                hasAnyCheckedGroup = true
                if (groupChecked >= g.items.length)
                    validHardlink = false
            }
        }
        root.checkedCount = count
        root.checkedBytes = bytes
        root.canHardLink = hasAnyCheckedGroup && validHardlink && !DuplicateBridge.dedupBusy
    }

    function selectedPathsArray(): var {
        const list = []
        for (let gi = 0; gi < root.groups.length; gi += 1) {
            const items = root.groups[gi].items
            for (let ii = 0; ii < items.length; ii += 1) {
                const p = items[ii].path
                if (root.checkedPaths[p] === true)
                    list.push(p)
            }
        }
        return list
    }

    function hardLinkGroupsPayload(): string {
        const payload = []
        for (let gi = 0; gi < root.groups.length; gi += 1) {
            const items = root.groups[gi].items
            let keep = ""
            const targets = []
            for (let ii = 0; ii < items.length; ii += 1) {
                const p = items[ii].path
                if (root.checkedPaths[p] === true)
                    targets.push(p)
                else if (keep === "")
                    keep = p
            }
            if (targets.length > 0 && keep !== "")
                payload.push({ keep: keep, targets: targets })
        }
        return JSON.stringify(payload)
    }

    function formatBytes(bytes: double): string {
        if (bytes < 1024)
            return Math.round(bytes) + " B"
        if (bytes < 1024 * 1024)
            return (bytes / 1024).toFixed(1) + " KiB"
        if (bytes < 1024 * 1024 * 1024)
            return (bytes / (1024 * 1024)).toFixed(1) + " MiB"
        return (bytes / (1024 * 1024 * 1024)).toFixed(2) + " GiB"
    }

    function phaseLabel(): string {
        if (DuplicateBridge.phase === "walking")
            return qsTr("阶段 1/3：按大小分组扫描中（已扫描 %1 个文件）…").arg(DuplicateBridge.progressDone)
        if (DuplicateBridge.phase === "fingerprint")
            return qsTr("阶段 2/3：计算首尾 64 KiB 快速指纹（%1 / %2）…")
                .arg(DuplicateBridge.progressDone).arg(DuplicateBridge.progressTotal)
        if (DuplicateBridge.phase === "hashing")
            return qsTr("阶段 3/3：全量 SHA-256 精确校验（%1 / %2）…")
                .arg(DuplicateBridge.progressDone).arg(DuplicateBridge.progressTotal)
        return qsTr("正在扫描…")
    }

    ModalOverlay {
        id: modalFrame
        anchors.fill: parent
        active: root.visible
        dark: root.dark
        accessibleTitle: root.Accessible.name
        panelWidth: Math.min(760, root.width - 40)
        panelHeight: Math.min(680, root.height - 40)
        radius: Theme.radiusXl

        onScrimCanceled: root.close()
        onEscapePressed: root.close()

        Column {
            id: bodyCol
            anchors.fill: parent
            anchors.margins: 18
            spacing: 0

            DialogHeader {
                width: parent.width
                title: qsTr("查找重复文件")
                subtitle: root.rootPath
                onCloseRequested: root.close()
            }

            Item { width: 1; height: 10 }

            // ---- Options bar ---------------------------------------------
            Row {
                width: parent.width
                height: 30
                spacing: 10

                component OptionToggle: Item {
                    id: opt
                    property string label: ""
                    property bool checked: false
                    signal toggled()

                    width: optBox.width + 6 + optLabel.implicitWidth
                    height: 24
                    anchors.verticalCenter: parent.verticalCenter

                    Accessible.role: Accessible.CheckBox
                    Accessible.name: opt.label
                    Accessible.checked: opt.checked
                    Accessible.onPressAction: opt.toggled()

                    Rectangle {
                        id: optBox
                        width: 14
                        height: 14
                        anchors.verticalCenter: parent.verticalCenter
                        radius: Theme.radiusSm
                        color: opt.checked ? root.accent : "transparent"
                        border.width: 1
                        border.color: opt.checked ? root.accent : Theme.outline

                        Glyph {
                            anchors.centerIn: parent
                            visible: opt.checked
                            width: 10
                            height: 10
                            kind: "check"
                            tint: Theme.inkOnAccent
                            Accessible.ignored: true
                        }
                    }

                    Text {
                        id: optLabel
                        anchors.left: optBox.right
                        anchors.leftMargin: 6
                        anchors.verticalCenter: parent.verticalCenter
                        text: opt.label
                        color: root.textColor
                        font.pixelSize: Theme.typeMicro
                    }

                    MouseArea {
                        anchors.fill: parent
                        cursorShape: Qt.PointingHandCursor
                        Accessible.ignored: true
                        onClicked: opt.toggled()
                    }
                }

                OptionToggle {
                    label: qsTr("包含子目录")
                    checked: root.includeSubdirs
                    onToggled: root.includeSubdirs = !root.includeSubdirs
                }

                OptionToggle {
                    label: qsTr("跳过隐藏文件")
                    checked: root.skipHidden
                    onToggled: root.skipHidden = !root.skipHidden
                }

                Row {
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 4

                    Text {
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("最小体积：")
                        color: root.mutedColor
                        font.pixelSize: Theme.typeMicro
                    }

                    Repeater {
                        model: [
                            { bytes: 1, label: "> 0 B" },
                            { bytes: 1024, label: "1 KB" },
                            { bytes: 1048576, label: "1 MB" }
                        ]

                        delegate: Rectangle {
                            id: sizePill
                            required property var modelData
                            width: sizeText.implicitWidth + 14
                            height: 22
                            radius: Theme.radiusSm
                            color: root.minBytes === sizePill.modelData.bytes
                                ? Theme.selection
                                : (sizeMouse.containsMouse ? Theme.hover : Theme.surface)
                            border.width: 1
                            border.color: root.minBytes === sizePill.modelData.bytes
                                ? root.accent : root.hairline

                            Text {
                                id: sizeText
                                anchors.centerIn: parent
                                text: sizePill.modelData.label
                                color: root.textColor
                                font.pixelSize: Theme.typeMicro
                            }

                            MouseArea {
                                id: sizeMouse
                                Accessible.role: Accessible.Button
                                Accessible.name: qsTr("最小体积 %1").arg(sizePill.modelData.label)
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: root.minBytes = sizePill.modelData.bytes
                            }
                        }
                    }
                }

                Item { width: Math.max(4, parent.width - 520); height: 1 }

                Rectangle {
                    width: scanBtnText.implicitWidth + 20
                    height: 26
                    anchors.verticalCenter: parent.verticalCenter
                    radius: Theme.radiusSm
                    color: scanBtnMouse.containsMouse ? Theme.accentHover : Theme.accent

                    Text {
                        id: scanBtnText
                        anchors.centerIn: parent
                        text: DuplicateBridge.scanning ? qsTr("停止扫描") : qsTr("重新扫描")
                        color: Theme.inkOnAccent
                        font.pixelSize: Theme.typeMicro
                    }

                    MouseArea {
                        id: scanBtnMouse
                        Accessible.role: Accessible.Button
                        Accessible.name: scanBtnText.text
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: {
                            if (DuplicateBridge.scanning)
                                DuplicateBridge.cancelScan()
                            else
                                root.startScan()
                        }
                    }
                }
            }

            Item { width: 1; height: 8 }

            // ---- Status & Progress ----------------------------------------
            Text {
                width: parent.width
                text: DuplicateBridge.error !== ""
                    ? Localize.message(DuplicateBridge.error)
                    : (DuplicateBridge.scanning
                        ? root.phaseLabel()
                        : Localize.message(DuplicateBridge.summaryText))
                color: DuplicateBridge.error !== "" ? Theme.danger : root.mutedColor
                font.pixelSize: Theme.typeMicro
                elide: Text.ElideRight
            }

            Item { width: 1; height: 4 }

            M3Progress {
                width: parent.width
                visible: DuplicateBridge.scanning || DuplicateBridge.dedupBusy
                indeterminate: DuplicateBridge.dedupBusy || DuplicateBridge.progressTotal <= 0
                value: DuplicateBridge.progressTotal > 0
                    ? Math.min(1, DuplicateBridge.progressDone / DuplicateBridge.progressTotal)
                    : 0
            }

            Item { width: 1; height: 8 }

            // ---- Smart Selection Toolbar ----------------------------------
            Row {
                width: parent.width
                height: visible ? 28 : 0
                visible: root.groups.length > 0 && !DuplicateBridge.scanning
                spacing: 6

                Text {
                    anchors.verticalCenter: parent.verticalCenter
                    text: qsTr("智能勾选副本：")
                    color: root.mutedColor
                    font.pixelSize: Theme.typeMicro
                }

                Repeater {
                    model: [
                        { rule: "newest", label: qsTr("保留最新修改") },
                        { rule: "oldest", label: qsTr("保留最早创建") },
                        { rule: "shallowest", label: qsTr("保留最浅路径") },
                        { rule: "none", label: qsTr("全部取消勾选") }
                    ]

                    delegate: Rectangle {
                        id: rulePill
                        required property var modelData
                        width: ruleText.implicitWidth + 16
                        height: 22
                        anchors.verticalCenter: parent.verticalCenter
                        radius: Theme.radiusSm
                        color: ruleMouse.containsMouse ? Theme.hover : Theme.surface
                        border.width: 1
                        border.color: root.hairline

                        Text {
                            id: ruleText
                            anchors.centerIn: parent
                            text: rulePill.modelData.label
                            color: root.textColor
                            font.pixelSize: Theme.typeMicro
                        }

                        MouseArea {
                            id: ruleMouse
                            Accessible.role: Accessible.Button
                            Accessible.name: rulePill.modelData.label
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: root.applyRule(rulePill.modelData.rule)
                        }
                    }
                }
            }

            Item { width: 1; height: root.groups.length > 0 ? 6 : 0 }

            // ---- Grouped Results List ------------------------------------
            Rectangle {
                width: parent.width
                height: Math.max(180, bodyCol.height - y - 48)
                radius: Theme.radiusSm
                color: Theme.field
                border.width: 1
                border.color: root.hairline
                clip: true

                Text {
                    anchors.centerIn: parent
                    visible: root.displayRows.length === 0 && !DuplicateBridge.scanning
                    text: DuplicateBridge.error !== ""
                        ? qsTr("无法完成扫描")
                        : qsTr("未发现内容相同的重复文件")
                    color: Theme.inkTertiary
                    font.pixelSize: Theme.typeCaption
                }

                ListView {
                    id: dupList
                    anchors.fill: parent
                    anchors.margins: 4
                    model: root.displayRows
                    clip: true
                    reuseItems: true
                    spacing: 1
                    boundsBehavior: Flickable.StopAtBounds

                    delegate: Item {
                        id: rowItem
                        required property var modelData

                        width: dupList.width
                        height: modelData.kind === "header" ? 28 : 30

                        Rectangle {
                            anchors.fill: parent
                            radius: Theme.radiusSm
                            color: rowItem.modelData.kind === "header"
                                ? Theme.surface
                                : (itemMouse.containsMouse ? Theme.hover : "transparent")
                        }

                        // Header Row
                        Row {
                            visible: rowItem.modelData.kind === "header"
                            anchors.fill: parent
                            anchors.leftMargin: 8
                            anchors.rightMargin: 8
                            spacing: 8

                            Text {
                                anchors.verticalCenter: parent.verticalCenter
                                text: "SHA-256 " + String(rowItem.modelData.hash || "").substring(0, 14) + "…"
                                color: root.accent
                                font.family: Theme.monoFamily
                                font.pixelSize: Theme.typeMicro
                                font.weight: Font.Medium
                            }

                            Text {
                                anchors.verticalCenter: parent.verticalCenter
                                text: qsTr("%1 · %2 个相同文件 · 冗余 %3")
                                    .arg(rowItem.modelData.sizeText || "")
                                    .arg(rowItem.modelData.itemCount || 0)
                                    .arg(rowItem.modelData.wastedText || "")
                                color: root.mutedColor
                                font.pixelSize: Theme.typeMicro
                            }
                        }

                        // File Row
                        Item {
                            id: dupFileRow
                            visible: rowItem.modelData.kind === "item"
                            anchors.fill: parent

                            readonly property bool isChecked: root.checkedPaths[rowItem.modelData.path] === true

                            Rectangle {
                                id: cb
                                x: 10
                                width: 15
                                height: 15
                                anchors.verticalCenter: parent.verticalCenter
                                radius: Theme.radiusSm
                                color: dupFileRow.isChecked ? root.accent : "transparent"
                                border.width: 1
                                border.color: dupFileRow.isChecked ? root.accent : Theme.scrim

                                Text {
                                    anchors.centerIn: parent
                                    visible: dupFileRow.isChecked
                                    text: "\u2713"
                                    color: Theme.inkOnAccent
                                    font.pixelSize: Theme.typeMicro
                                    Accessible.ignored: true
                                }
                            }

                            Text {
                                id: itemName
                                x: 34
                                width: Math.min(implicitWidth, parent.width * 0.36)
                                anchors.verticalCenter: parent.verticalCenter
                                text: rowItem.modelData.name || ""
                                color: root.textColor
                                font.pixelSize: Theme.typeCaption
                                elide: Text.ElideMiddle
                                textFormat: Text.PlainText
                            }

                            Text {
                                anchors.left: itemName.right
                                anchors.leftMargin: 8
                                anchors.right: itemDate.left
                                anchors.rightMargin: 8
                                anchors.verticalCenter: parent.verticalCenter
                                text: rowItem.modelData.relative || ""
                                color: Theme.inkTertiary
                                font.family: Theme.monoFamily
                                font.pixelSize: Theme.typeMicro
                                elide: Text.ElideMiddle
                                textFormat: Text.PlainText
                            }

                            Text {
                                id: itemDate
                                anchors.right: parent.right
                                anchors.rightMargin: 10
                                anchors.verticalCenter: parent.verticalCenter
                                text: rowItem.modelData.modifiedText || ""
                                color: Theme.inkTertiary
                                font.pixelSize: Theme.typeMicro
                                font.features: { "tnum": 1 }
                            }

                            MouseArea {
                                id: itemMouse
                                Accessible.role: Accessible.CheckBox
                                Accessible.name: qsTr("勾选重复项 %1").arg(rowItem.modelData.relative || rowItem.modelData.name || "")
                                Accessible.checkable: true
                                Accessible.checked: parent.isChecked
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: root.toggleChecked(rowItem.modelData.path)
                            }
                        }
                    }
                }
            }

            Item { width: 1; height: 10 }

            // ---- Footer Actions -------------------------------------------
            Row {
                width: parent.width
                height: Theme.controlLg
                spacing: 8

                Text {
                    width: Math.max(120, parent.width - 330)
                    anchors.verticalCenter: parent.verticalCenter
                    text: root.feedbackText !== ""
                        ? root.feedbackText
                        : (root.checkedCount > 0
                            ? qsTr("已勾选 %1 个文件（可释放 %2）")
                                .arg(root.checkedCount)
                                .arg(root.formatBytes(root.checkedBytes))
                            : "")
                    color: root.feedbackError ? Theme.danger : root.mutedColor
                    font.pixelSize: Theme.typeMicro
                    elide: Text.ElideRight
                }

                Rectangle {
                    width: 72
                    height: Theme.controlMd
                    anchors.verticalCenter: parent.verticalCenter
                    radius: Theme.radiusSm
                    color: closeMouse.containsMouse ? Theme.hover : "transparent"
                    border.width: 1
                    border.color: root.hairline

                    Text {
                        anchors.centerIn: parent
                        text: qsTr("关闭")
                        color: root.mutedColor
                        font.pixelSize: Theme.typeCaption
                    }

                    MouseArea {
                        id: closeMouse
                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("关闭")
                        anchors.fill: parent
                        hoverEnabled: true
                        onClicked: root.close()
                    }
                }

                Rectangle {
                    width: 112
                    height: Theme.controlMd
                    anchors.verticalCenter: parent.verticalCenter
                    radius: Theme.radiusSm
                    color: !root.canHardLink ? Theme.inset
                        : (hlMouse.containsMouse ? Theme.hover : Theme.surface)
                    border.width: 1
                    border.color: root.canHardLink ? root.accent : root.hairline

                    Text {
                        anchors.centerIn: parent
                        text: qsTr("替换为硬链接")
                        color: root.canHardLink ? root.accent : root.mutedColor
                        font.pixelSize: Theme.typeCaption
                    }

                    MouseArea {
                        id: hlMouse
                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("替换为硬链接")
                        anchors.fill: parent
                        hoverEnabled: true
                        enabled: root.canHardLink
                        onClicked: DuplicateBridge.replaceWithHardlinks(root.hardLinkGroupsPayload())
                    }
                }

                Rectangle {
                    width: 108
                    height: Theme.controlMd
                    anchors.verticalCenter: parent.verticalCenter
                    radius: Theme.radiusSm
                    color: root.checkedCount === 0 ? Theme.inset
                        : (trashMouse.containsMouse ? Theme.danger : Theme.danger)
                    opacity: root.checkedCount === 0 ? 0.5 : (trashMouse.containsMouse ? 0.88 : 1)

                    Text {
                        anchors.centerIn: parent
                        text: qsTr("移至回收站")
                        color: root.checkedCount > 0 ? Theme.inkOnAccent : root.mutedColor
                        font.pixelSize: Theme.typeCaption
                    }

                    MouseArea {
                        id: trashMouse
                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("移至回收站")
                        anchors.fill: parent
                        hoverEnabled: true
                        enabled: root.checkedCount > 0
                        onClicked: {
                            const targets = root.selectedPathsArray()
                            if (targets.length > 0)
                                Workspace.trashEntries(targets)
                        }
                    }
                }
            }
        }
    }
}
