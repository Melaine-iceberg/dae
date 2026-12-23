pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import "Localize.js" as Localize

// Interactive disk space analyzer with squarified treemap + ranked cleanup lists.
FocusScope {
    id: root

    property bool dark: true
    property color accent: Theme.accent

    property string rootPath: ""
    property string activeTabMode: "treemap" // "treemap" | "heavyDirs" | "heavyFiles"
    property var snapshot: ({})
    property string selectedPath: ""
    property bool selectedIsDir: false
    property string confirmingDeletePath: ""
    property string feedbackText: ""
    property bool feedbackError: false

    readonly property color textColor: Theme.ink
    readonly property color mutedColor: Theme.inkSecondary
    readonly property color subtleColor: Theme.inkTertiary
    readonly property color hairline: Theme.hairline

    signal navigateExplorerRequested(string path, bool isDir)
    signal closed()

    visible: false
    z: 1009
    focus: visible

    Accessible.role: Accessible.Dialog
    Accessible.name: qsTr("空间占用分析")

    Connections {
        target: SpaceAnalyzerBridge

        function onSnapshotJsonChanged() {
            root.applySnapshot()
        }

        function onErrorChanged() {
            if (SpaceAnalyzerBridge.error !== "") {
                root.feedbackText = Localize.message(SpaceAnalyzerBridge.error)
                root.feedbackError = true
            }
        }

        function onEntryRemoved(path) {
            root.confirmingDeletePath = ""
            root.feedbackText = qsTr("已清理：%1").arg(root.baseNameOf(path))
            root.feedbackError = false
            if (root.selectedPath === path)
                root.selectedPath = ""
        }
    }

    function baseNameOf(path: string): string {
        const clean = String(path || "").replace(/[\\/]+$/, "")
        const idx = Math.max(clean.lastIndexOf("/"), clean.lastIndexOf("\\"))
        return idx >= 0 ? clean.substring(idx + 1) : clean
    }

    function formatBytes(bytes: double): string {
        if (!isFinite(bytes) || bytes <= 0)
            return "0 B"
        if (bytes < 1024)
            return Math.round(bytes) + " B"
        if (bytes < 1024 * 1024)
            return (bytes / 1024).toFixed(1) + " KiB"
        if (bytes < 1024 * 1024 * 1024)
            return (bytes / (1024 * 1024)).toFixed(1) + " MiB"
        return (bytes / (1024 * 1024 * 1024)).toFixed(2) + " GiB"
    }

    function currentAspectRatio(): real {
        const w = treemapArea.width > 40 ? treemapArea.width : 680
        const h = treemapArea.height > 40 ? treemapArea.height : 250
        return Math.max(0.4, Math.min(3.5, w / h))
    }

    function open(path: string): void {
        root.rootPath = path
        root.activeTabMode = "treemap"
        root.snapshot = ({})
        root.selectedPath = ""
        root.selectedIsDir = false
        root.confirmingDeletePath = ""
        root.feedbackText = ""
        root.feedbackError = false
        root.visible = true
        modalFrame.activateModal()
        SpaceAnalyzerBridge.scan(path, root.currentAspectRatio())
    }

    function close(): void {
        if (SpaceAnalyzerBridge.scanning)
            SpaceAnalyzerBridge.cancel()
        root.visible = false
        root.closed()
    }

    function applySnapshot(): void {
        let parsed = null
        try {
            parsed = JSON.parse(SpaceAnalyzerBridge.snapshotJson)
        } catch (err) {
            parsed = null
        }
        root.snapshot = parsed || ({})
    }

    readonly property list<color> darkTilePalette: [
        "#2B4C7E", "#3B6978", "#5B4B8A", "#7A4E6D",
        "#2D6A4F", "#8C5E3C", "#495867", "#6B4F4B"
    ]
    readonly property list<color> lightTilePalette: [
        "#C5D9F1", "#CBE5E4", "#DCD3F2", "#F1D4E5",
        "#CBE8D6", "#F4DFC8", "#D6E0EC", "#EED6D3"
    ]

    function tileColor(index: int, isDir: bool, isAggregate: bool): color {
        if (isAggregate)
            return Theme.dark ? "#353942" : "#E1E4EB"
        const list = Theme.dark ? root.darkTilePalette : root.lightTilePalette
        let c = list[index % list.length]
        if (!isDir)
            c = Theme.dark ? Qt.darker(c, 1.12) : Qt.lighter(c, 1.04)
        return c
    }

    function tileTextColor(isAggregate: bool): color {
        if (isAggregate)
            return root.mutedColor
        return Theme.dark ? "#F4F6FA" : "#181C24"
    }

    function currentListItems(): var {
        if (!root.snapshot)
            return []
        if (root.activeTabMode === "heavyDirs")
            return root.snapshot.topHeavyDirs || []
        if (root.activeTabMode === "heavyFiles")
            return root.snapshot.topHeavyFiles || []
        return root.snapshot.children || []
    }

    ModalOverlay {
        id: modalFrame
        anchors.fill: parent
        active: root.visible
        dark: root.dark
        accessibleTitle: root.Accessible.name
        panelWidth: Math.min(840, root.width - 40)
        panelHeight: Math.min(700, root.height - 40)
        radius: Theme.radiusXl

        onScrimCanceled: root.close()
        onEscapePressed: root.close()

        Column {
            id: bodyCol
            anchors.fill: parent
            anchors.margins: 18
            spacing: 8

            DialogHeader {
                width: parent.width
                title: qsTr("磁盘空间占用分析")
                subtitle: SpaceAnalyzerBridge.focusPath !== ""
                    ? SpaceAnalyzerBridge.focusPath : root.rootPath
                onCloseRequested: root.close()
            }

            // ---- Navigation + mode switcher row ----------------------------
            Row {
                width: parent.width
                height: 30
                spacing: 8

                Rectangle {
                    visible: SpaceAnalyzerBridge.canGoUp
                    width: 68
                    height: 28
                    anchors.verticalCenter: parent.verticalCenter
                    radius: Theme.radiusSm
                    color: upMouse.containsMouse ? Theme.hover : Theme.field
                    border.width: 1
                    border.color: root.hairline

                    Row {
                        anchors.centerIn: parent
                        spacing: 4
                        Glyph {
                            width: 12
                            height: 12
                            anchors.verticalCenter: parent.verticalCenter
                            kind: "arrowUp"
                            tint: root.textColor
                        }
                        Text {
                            anchors.verticalCenter: parent.verticalCenter
                            text: qsTr("上级")
                            color: root.textColor
                            font.pixelSize: Theme.typeCaption
                        }
                    }

                    MouseArea {
                        id: upMouse
                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("返回上一级目录")
                        anchors.fill: parent
                        hoverEnabled: true
                        onClicked: SpaceAnalyzerBridge.goUp(root.currentAspectRatio())
                    }
                }

                // Breadcrumbs
                Flickable {
                    width: Math.max(80, parent.width - (SpaceAnalyzerBridge.canGoUp ? 76 : 0) - modeTabs.width - rescanBtn.width - 16)
                    height: 28
                    anchors.verticalCenter: parent.verticalCenter
                    contentWidth: crumbRow.implicitWidth
                    clip: true

                    Row {
                        id: crumbRow
                        height: parent.height
                        spacing: 4

                        Repeater {
                            model: root.snapshot && root.snapshot.breadcrumbs
                                ? root.snapshot.breadcrumbs : []

                            delegate: Row {
                                id: crumbDelegate
                                required property int index
                                required property var modelData
                                height: 28
                                spacing: 4

                                Text {
                                    visible: crumbDelegate.index > 0
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: "/"
                                    color: root.subtleColor
                                    font.pixelSize: Theme.typeCaption
                                }

                                Rectangle {
                                    height: 24
                                    width: crumbTxt.implicitWidth + 12
                                    anchors.verticalCenter: parent.verticalCenter
                                    radius: Theme.radiusSm
                                    color: crumbMouse.containsMouse ? Theme.hover : "transparent"

                                    Text {
                                        id: crumbTxt
                                        anchors.centerIn: parent
                                        text: crumbDelegate.modelData.name
                                        color: crumbDelegate.modelData.nodeId === SpaceAnalyzerBridge.focusId
                                            ? root.textColor : root.mutedColor
                                        font.pixelSize: Theme.typeCaption
                                        font.weight: crumbDelegate.modelData.nodeId === SpaceAnalyzerBridge.focusId
                                            ? Font.DemiBold : Font.Normal
                                    }

                                    MouseArea {
                                        id: crumbMouse
                                        Accessible.role: Accessible.Button
                                        Accessible.name: crumbDelegate.modelData.name
                                        anchors.fill: parent
                                        hoverEnabled: true
                                        onClicked: SpaceAnalyzerBridge.focusNode(
                                            crumbDelegate.modelData.nodeId,
                                            root.currentAspectRatio()
                                        )
                                    }
                                }
                            }
                        }
                    }
                }

                // View tabs: Treemap / Heavy Dirs / Heavy Files
                Row {
                    id: modeTabs
                    height: 28
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 4

                    Repeater {
                        model: [
                            { id: "treemap", label: qsTr("树状图 + 排行") },
                            { id: "heavyDirs", label: qsTr("文件夹大户") },
                            { id: "heavyFiles", label: qsTr("大文件排行") }
                        ]

                        delegate: Rectangle {
                            id: tabChip
                            required property var modelData
                            readonly property bool active: root.activeTabMode === modelData.id
                            height: 26
                            width: chipLbl.implicitWidth + 16
                            anchors.verticalCenter: parent.verticalCenter
                            radius: Theme.radiusFull
                            color: active ? Theme.accentSoftStrong
                                : (tabChipMouse.containsMouse ? Theme.hover : Theme.field)
                            border.width: active ? 1 : 0
                            border.color: root.accent

                            Text {
                                id: chipLbl
                                anchors.centerIn: parent
                                text: tabChip.modelData.label
                                color: tabChip.active ? root.accent : root.mutedColor
                                font.pixelSize: Theme.typeMicro
                                font.weight: tabChip.active ? Font.DemiBold : Font.Normal
                            }

                            MouseArea {
                                id: tabChipMouse
                                Accessible.role: Accessible.Button
                                Accessible.name: tabChip.modelData.label
                                anchors.fill: parent
                                hoverEnabled: true
                                onClicked: root.activeTabMode = tabChip.modelData.id
                            }
                        }
                    }
                }

                Rectangle {
                    id: rescanBtn
                    width: 68
                    height: 28
                    anchors.verticalCenter: parent.verticalCenter
                    radius: Theme.radiusSm
                    color: rescanMouse.containsMouse ? Theme.hover : Theme.field
                    border.width: 1
                    border.color: root.hairline

                    Text {
                        anchors.centerIn: parent
                        text: SpaceAnalyzerBridge.scanning ? qsTr("停止") : qsTr("重扫")
                        color: SpaceAnalyzerBridge.scanning ? Theme.danger : root.textColor
                        font.pixelSize: Theme.typeCaption
                    }

                    MouseArea {
                        id: rescanMouse
                        Accessible.role: Accessible.Button
                        Accessible.name: SpaceAnalyzerBridge.scanning ? qsTr("停止扫描") : qsTr("重新扫描")
                        anchors.fill: parent
                        hoverEnabled: true
                        onClicked: {
                            if (SpaceAnalyzerBridge.scanning)
                                SpaceAnalyzerBridge.cancel()
                            else
                                SpaceAnalyzerBridge.scan(root.rootPath, root.currentAspectRatio())
                        }
                    }
                }
            }

            // ---- Live scan progress / total summary ------------------------
            Row {
                width: parent.width
                height: 20
                spacing: 12

                Text {
                    anchors.verticalCenter: parent.verticalCenter
                    text: SpaceAnalyzerBridge.scanning
                        ? qsTr("正在扫描… %1 个文件 · %2 个文件夹 · %3")
                            .arg(SpaceAnalyzerBridge.filesScanned)
                            .arg(SpaceAnalyzerBridge.dirsScanned)
                            .arg(root.formatBytes(SpaceAnalyzerBridge.bytesScanned))
                        : (root.snapshot && root.snapshot.totalSize !== undefined
                            ? qsTr("当前目录共 %1（%2 个文件，%3 个子目录）")
                                .arg(root.formatBytes(root.snapshot.totalSize))
                                .arg(root.snapshot.fileCount || 0)
                                .arg(root.snapshot.dirCount || 0)
                            : "")
                    color: root.mutedColor
                    font.pixelSize: Theme.typeMicro
                }

                Text {
                    anchors.verticalCenter: parent.verticalCenter
                    visible: root.feedbackText !== ""
                    text: root.feedbackText
                    color: root.feedbackError ? Theme.danger : root.accent
                    font.pixelSize: Theme.typeMicro
                }
            }

            // ---- Interactive Squarified Treemap ----------------------------
            Rectangle {
                id: treemapArea
                visible: root.activeTabMode === "treemap"
                width: parent.width
                height: Math.max(190, Math.round((bodyCol.height - 170) * 0.46))
                radius: Theme.radiusMd
                color: Theme.inset
                border.width: 1
                border.color: root.hairline
                clip: true

                onWidthChanged: if (root.visible && root.snapshot && root.snapshot.focusId !== undefined)
                    SpaceAnalyzerBridge.relayout(root.currentAspectRatio())
                onHeightChanged: if (root.visible && root.snapshot && root.snapshot.focusId !== undefined)
                    SpaceAnalyzerBridge.relayout(root.currentAspectRatio())

                Text {
                    anchors.centerIn: parent
                    visible: SpaceAnalyzerBridge.scanning && (!root.snapshot.treemapRects || root.snapshot.treemapRects.length === 0)
                    text: qsTr("正在统计目录树容量并计算树状图…")
                    color: root.mutedColor
                    font.pixelSize: Theme.typeCaption
                }

                Repeater {
                    model: root.snapshot && root.snapshot.treemapRects
                        ? root.snapshot.treemapRects : []

                    delegate: Rectangle {
                        id: tile
                        required property int index
                        required property var modelData
                        readonly property bool isSel: !modelData.isAggregate && root.selectedPath === modelData.path

                        x: Math.round(modelData.x * treemapArea.width) + 1
                        y: Math.round(modelData.y * treemapArea.height) + 1
                        width: Math.max(1, Math.round(modelData.w * treemapArea.width) - 2)
                        height: Math.max(1, Math.round(modelData.h * treemapArea.height) - 2)
                        radius: 4
                        color: root.tileColor(index, modelData.isDir, modelData.isAggregate)
                        border.width: isSel || tileMouse.containsMouse ? 2 : 1
                        border.color: isSel ? Theme.ink
                            : (tileMouse.containsMouse ? root.accent : (Theme.dark ? "#1E222A" : "#FFFFFF"))
                        clip: true

                        Column {
                            anchors.fill: parent
                            anchors.margins: 6
                            spacing: 2
                            visible: tile.width >= 48 && tile.height >= 26

                            Text {
                                width: parent.width
                                text: tile.modelData.isAggregate
                                    ? qsTr("其他 %1 项").arg(tile.modelData.aggregateCount)
                                    : tile.modelData.name
                                color: root.tileTextColor(tile.modelData.isAggregate)
                                font.pixelSize: tile.width > 120 ? Theme.typeCaption : Theme.typeMicro
                                font.weight: tile.modelData.isDir ? Font.DemiBold : Font.Normal
                                elide: Text.ElideRight
                            }

                            Text {
                                width: parent.width
                                visible: tile.height >= 42
                                text: root.formatBytes(tile.modelData.size)
                                    + " (" + (tile.modelData.share * 100).toFixed(1) + "%)"
                                color: root.tileTextColor(tile.modelData.isAggregate)
                                opacity: 0.85
                                font.pixelSize: Theme.typeMicro
                                elide: Text.ElideRight
                            }
                        }

                        MouseArea {
                            id: tileMouse
                            Accessible.role: Accessible.Button
                            Accessible.name: tile.modelData.isAggregate
                                ? qsTr("其他较小项目") : tile.modelData.name
                            anchors.fill: parent
                            hoverEnabled: true
                            onClicked: {
                                if (tile.modelData.isAggregate)
                                    return
                                root.selectedPath = tile.modelData.path
                                root.selectedIsDir = tile.modelData.isDir
                                root.confirmingDeletePath = ""
                            }
                            onDoubleClicked: {
                                if (!tile.modelData.isAggregate && tile.modelData.isDir) {
                                    SpaceAnalyzerBridge.focusNode(
                                        tile.modelData.nodeId,
                                        root.currentAspectRatio()
                                    )
                                }
                            }
                        }
                    }
                }
            }

            // ---- Ranked list (Children / Heavy Dirs / Heavy Files) ---------
            Rectangle {
                width: parent.width
                height: root.activeTabMode === "treemap"
                    ? Math.max(150, bodyCol.height - treemapArea.height - 156)
                    : Math.max(260, bodyCol.height - 148)
                radius: Theme.radiusMd
                color: Theme.field
                border.width: 1
                border.color: root.hairline
                clip: true

                ListView {
                    id: rankList
                    anchors.fill: parent
                    anchors.margins: 4
                    clip: true
                    spacing: 2
                    model: root.currentListItems()

                    delegate: Rectangle {
                        id: itemRow
                        required property int index
                        required property var modelData
                        readonly property bool isSel: root.selectedPath === modelData.path
                        readonly property bool confirmingPerm: root.confirmingDeletePath === modelData.path

                        width: rankList.width
                        height: 36
                        radius: Theme.radiusSm
                        color: isSel ? Theme.selection
                            : (rowMouse.containsMouse ? Theme.hover : "transparent")

                        // Proportional space bar behind the row
                        Rectangle {
                            anchors.left: parent.left
                            anchors.top: parent.top
                            anchors.bottom: parent.bottom
                            anchors.margins: 2
                            width: Math.max(4, Math.round((parent.width - 4) * Math.min(1.0, itemRow.modelData.share)))
                            radius: Theme.radiusSm
                            color: itemRow.modelData.isDir ? Theme.accentSoft : Theme.tertiaryContainer
                            opacity: 0.45
                        }

                        Row {
                            anchors.fill: parent
                            anchors.leftMargin: 10
                            anchors.rightMargin: 8
                            spacing: 8

                            Glyph {
                                width: 15
                                height: 15
                                anchors.verticalCenter: parent.verticalCenter
                                kind: itemRow.modelData.isDir ? "folder" : "file"
                                tint: itemRow.modelData.isDir ? root.accent : root.mutedColor
                            }

                            Text {
                                width: Math.max(120, parent.width - 330)
                                anchors.verticalCenter: parent.verticalCenter
                                text: root.activeTabMode === "treemap"
                                    ? itemRow.modelData.name
                                    : (itemRow.modelData.name + "  —  " + itemRow.modelData.path)
                                color: root.textColor
                                font.pixelSize: Theme.typeCaption
                                elide: Text.ElideMiddle
                            }

                            Text {
                                width: 76
                                anchors.verticalCenter: parent.verticalCenter
                                horizontalAlignment: Text.AlignRight
                                text: root.formatBytes(itemRow.modelData.size)
                                color: root.textColor
                                font.pixelSize: Theme.typeCaption
                                font.features: { "tnum": 1 }
                            }

                            Text {
                                width: 48
                                anchors.verticalCenter: parent.verticalCenter
                                horizontalAlignment: Text.AlignRight
                                text: (itemRow.modelData.share * 100).toFixed(1) + "%"
                                color: root.mutedColor
                                font.pixelSize: Theme.typeMicro
                                font.features: { "tnum": 1 }
                            }

                            // Inline actions: Locate / Trash / Permanent Delete
                            Row {
                                anchors.verticalCenter: parent.verticalCenter
                                spacing: 4

                                Rectangle {
                                    width: 44
                                    height: 22
                                    radius: Theme.radiusSm
                                    color: locMouse.containsMouse ? Theme.surface : "transparent"
                                    border.width: 1
                                    border.color: root.hairline

                                    Text {
                                        anchors.centerIn: parent
                                        text: qsTr("打开")
                                        color: root.textColor
                                        font.pixelSize: Theme.typeMicro
                                    }

                                    MouseArea {
                                        id: locMouse
                                        Accessible.role: Accessible.Button
                                        Accessible.name: qsTr("打开 %1").arg(itemRow.modelData.name)
                                        anchors.fill: parent
                                        hoverEnabled: true
                                        onClicked: root.navigateExplorerRequested(
                                            itemRow.modelData.path,
                                            itemRow.modelData.isDir
                                        )
                                    }
                                }

                                Rectangle {
                                    width: 52
                                    height: 22
                                    radius: Theme.radiusSm
                                    color: trashRowMouse.containsMouse ? Theme.hover : "transparent"
                                    border.width: 1
                                    border.color: root.hairline

                                    Text {
                                        anchors.centerIn: parent
                                        text: qsTr("回收站")
                                        color: Theme.warning
                                        font.pixelSize: Theme.typeMicro
                                    }

                                    MouseArea {
                                        id: trashRowMouse
                                        Accessible.role: Accessible.Button
                                        Accessible.name: qsTr("移至回收站 %1").arg(itemRow.modelData.name)
                                        anchors.fill: parent
                                        hoverEnabled: true
                                        onClicked: SpaceAnalyzerBridge.removeEntry(itemRow.modelData.path, false)
                                    }
                                }

                                Rectangle {
                                    width: itemRow.confirmingPerm ? 58 : 42
                                    height: 22
                                    radius: Theme.radiusSm
                                    color: itemRow.confirmingPerm ? Theme.danger
                                        : (permMouse.containsMouse ? Theme.hover : "transparent")
                                    border.width: 1
                                    border.color: Theme.danger

                                    Text {
                                        anchors.centerIn: parent
                                        text: itemRow.confirmingPerm ? qsTr("确认删除") : qsTr("删除")
                                        color: itemRow.confirmingPerm ? Theme.inkOnAccent : Theme.danger
                                        font.pixelSize: Theme.typeMicro
                                    }

                                    MouseArea {
                                        id: permMouse
                                        Accessible.role: Accessible.Button
                                        Accessible.name: itemRow.confirmingPerm
                                            ? qsTr("确认彻底删除 %1").arg(itemRow.modelData.name)
                                            : qsTr("彻底删除 %1").arg(itemRow.modelData.name)
                                        anchors.fill: parent
                                        hoverEnabled: true
                                        onClicked: {
                                            if (itemRow.confirmingPerm) {
                                                root.confirmingDeletePath = ""
                                                SpaceAnalyzerBridge.removeEntry(itemRow.modelData.path, true)
                                            } else {
                                                root.confirmingDeletePath = itemRow.modelData.path
                                            }
                                        }
                                    }
                                }
                            }
                        }

                        MouseArea {
                            id: rowMouse
                            Accessible.role: Accessible.Button
                            Accessible.name: itemRow.modelData.name
                            anchors.fill: parent
                            anchors.rightMargin: 164
                            hoverEnabled: true
                            onClicked: {
                                root.selectedPath = itemRow.modelData.path
                                root.selectedIsDir = itemRow.modelData.isDir
                                root.confirmingDeletePath = ""
                            }
                            onDoubleClicked: {
                                if (itemRow.modelData.isDir) {
                                    SpaceAnalyzerBridge.focusNode(
                                        itemRow.modelData.nodeId,
                                        root.currentAspectRatio()
                                    )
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

                Text {
                    anchors.left: parent.left
                    anchors.verticalCenter: parent.verticalCenter
                    text: qsTr("提示：双击树状图或列表中的文件夹可下钻查看；删除操作直接更新空间视图")
                    color: root.subtleColor
                    font.pixelSize: Theme.typeMicro
                }

                Rectangle {
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    width: 78
                    height: Theme.controlMd
                    radius: Theme.radiusSm
                    color: closeFooterMouse.containsMouse ? Theme.hover : "transparent"
                    border.width: 1
                    border.color: root.hairline

                    Text {
                        anchors.centerIn: parent
                        text: qsTr("关闭")
                        color: root.mutedColor
                        font.pixelSize: Theme.typeCaption
                    }

                    MouseArea {
                        id: closeFooterMouse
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
