pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import "Localize.js" as Localize

// Side-by-side file-level diff viewer supporting text line diff, dual-image
// side-by-side / swipe-slider comparison, and binary hex diff.
FocusScope {
    id: root

    property bool dark: true
    property color accent: Theme.accent
    property bool diffOnly: false
    property string imageMode: "side" // "side" | "swipe"
    property real swipeRatio: 0.5
    property int currentHunk: 0
    property var allRows: []
    property var hunkRows: []

    readonly property var displayRows: {
        if (!root.diffOnly)
            return root.allRows
        return root.allRows.filter(function (row) { return row.kind !== "equal" })
    }

    signal closed()

    visible: false
    z: 1012
    focus: visible

    Accessible.role: Accessible.Dialog
    Accessible.name: qsTr("文件对比")

    function open(leftPath: string, rightPath: string): void {
        root.diffOnly = false
        root.imageMode = "side"
        root.swipeRatio = 0.5
        root.currentHunk = 0
        root.allRows = []
        root.hunkRows = []
        root.visible = true
        modalFrame.activateModal()
        DiffBridge.compareFiles(leftPath, rightPath)
    }

    function openGitDiff(repoPath: string, relativePath: string, staged: bool): void {
        root.diffOnly = false
        root.imageMode = "side"
        root.swipeRatio = 0.5
        root.currentHunk = 0
        root.allRows = []
        root.hunkRows = []
        root.visible = true
        modalFrame.activateModal()
        DiffBridge.compareGitFile(repoPath, relativePath, staged)
    }

    function close(): void {
        root.visible = false
        DiffBridge.clear()
        root.closed()
    }

    function parseResults(): void {
        try {
            root.allRows = JSON.parse(DiffBridge.rowsJson || "[]")
        } catch (err) {
            root.allRows = []
        }
        try {
            root.hunkRows = JSON.parse(DiffBridge.hunkRowsJson || "[]")
        } catch (err) {
            root.hunkRows = []
        }
        root.currentHunk = 0
    }

    function jumpToHunk(delta: int): void {
        if (root.hunkRows.length === 0)
            return
        root.currentHunk = (root.currentHunk + delta + root.hunkRows.length) % root.hunkRows.length
        const targetRawIdx = root.hunkRows[root.currentHunk]
        if (!root.diffOnly) {
            diffList.positionViewAtIndex(targetRawIdx, ListView.Center)
            return
        }
        let filteredIdx = 0
        for (let i = 0; i < targetRawIdx && i < root.allRows.length; i += 1) {
            if (root.allRows[i].kind !== "equal")
                filteredIdx += 1
        }
        diffList.positionViewAtIndex(filteredIdx, ListView.Center)
    }

    function rowBg(kind: string, isRight: bool): color {
        if (kind === "added")
            return isRight ? Qt.rgba(0.18, 0.72, 0.36, root.dark ? 0.22 : 0.14) : "transparent"
        if (kind === "removed")
            return !isRight ? Qt.rgba(0.88, 0.26, 0.24, root.dark ? 0.22 : 0.14) : "transparent"
        if (kind === "modified")
            return Qt.rgba(0.92, 0.65, 0.14, root.dark ? 0.20 : 0.14)
        return "transparent"
    }

    Connections {
        target: DiffBridge
        function onResultChanged(): void { root.parseResults() }
    }

    ModalOverlay {
        id: modalFrame
        anchors.fill: parent
        active: root.visible
        dark: root.dark
        accessibleTitle: root.Accessible.name
        panelWidth: Math.min(1120, Math.max(480, root.width - 48))
        panelHeight: Math.min(760, Math.max(380, root.height - 48))
        radius: Theme.radiusXl

        onScrimCanceled: root.close()
        onEscapePressed: root.close()

        Column {
            id: rootCol
            x: 18
            y: 16
            width: parent.width - 36
            height: parent.height - 32
            spacing: 10

            DialogHeader {
                width: parent.width
                title: qsTr("文件对比")
                subtitle: DiffBridge.busy
                    ? qsTr("正在分析文件内容…")
                    : (DiffBridge.error !== ""
                        ? Localize.message(DiffBridge.error)
                        : (DiffBridge.identical
                            ? qsTr("两个文件内容完全一致")
                            : (DiffBridge.kind === "text"
                                ? qsTr("新增 %1 · 删除 %2 · 修改 %3")
                                    .arg(DiffBridge.addedCount)
                                    .arg(DiffBridge.removedCount)
                                    .arg(DiffBridge.modifiedCount)
                                : (DiffBridge.kind === "binary" && DiffBridge.firstDiffOffset >= 0
                                    ? qsTr("首个差异字节偏移：0x%1").arg(Math.floor(DiffBridge.firstDiffOffset).toString(16))
                                    : qsTr("存在差异")))))
                onCloseRequested: root.close()
            }

            // Toolbar strip
            Row {
                width: parent.width
                height: 30
                spacing: 8

                M3Button {
                    size: "sm"
                    variant: "outlined"
                    label: qsTr("交换左右")
                    enabled: !DiffBridge.busy && DiffBridge.leftPath !== ""
                    onClicked: DiffBridge.swapSides()
                }

                M3Chip {
                    visible: DiffBridge.kind === "text"
                    pill: true
                    label: qsTr("仅看变更")
                    active: root.diffOnly
                    tip: qsTr("只显示存在差异的行")
                    onClicked: root.diffOnly = !root.diffOnly
                }

                M3Button {
                    visible: DiffBridge.kind === "text" && root.hunkRows.length > 0
                    size: "sm"
                    variant: "outlined"
                    label: qsTr("上一处")
                    onClicked: root.jumpToHunk(-1)
                }

                M3Button {
                    visible: DiffBridge.kind === "text" && root.hunkRows.length > 0
                    size: "sm"
                    variant: "outlined"
                    label: qsTr("下一处")
                    onClicked: root.jumpToHunk(1)
                }

                Text {
                    visible: DiffBridge.kind === "text" && root.hunkRows.length > 0
                    anchors.verticalCenter: parent.verticalCenter
                    text: (root.currentHunk + 1) + " / " + root.hunkRows.length
                    color: Theme.inkSecondary
                    font.family: Theme.monoFamily
                    font.pixelSize: Theme.typeMicro
                }

                M3Chip {
                    visible: DiffBridge.kind === "image"
                    pill: true
                    label: qsTr("并排")
                    active: root.imageMode === "side"
                    tip: qsTr("双图并排对比")
                    onClicked: root.imageMode = "side"
                }

                M3Chip {
                    visible: DiffBridge.kind === "image"
                    pill: true
                    label: qsTr("滑块对比")
                    active: root.imageMode === "swipe"
                    tip: qsTr("拖动分割线重叠对比")
                    onClicked: root.imageMode = "swipe"
                }

                Text {
                    visible: DiffBridge.truncated
                    anchors.verticalCenter: parent.verticalCenter
                    text: qsTr("（文件过大，仅对比前 2 MiB）")
                    color: Theme.warning
                    font.pixelSize: Theme.typeMicro
                }
            }

            // Side headers
            Row {
                width: parent.width
                height: 36
                spacing: 8

                Rectangle {
                    width: (parent.width - 8) / 2
                    height: parent.height
                    radius: Theme.radiusSm
                    color: Theme.surfaceContainer
                    border.width: 1
                    border.color: Theme.hairline

                    Column {
                        anchors.fill: parent
                        anchors.leftMargin: 10
                        anchors.rightMargin: 10
                        anchors.topMargin: 4
                        spacing: 1

                        Text {
                            width: parent.width
                            text: DiffBridge.leftName
                            color: Theme.ink
                            font.pixelSize: Theme.typeCaption
                            font.weight: Font.Medium
                            elide: Text.ElideMiddle
                        }
                        Text {
                            width: parent.width
                            text: DiffBridge.leftMeta
                            color: Theme.inkSecondary
                            font.pixelSize: Theme.typeMicro
                            elide: Text.ElideRight
                        }
                    }
                }

                Rectangle {
                    width: (parent.width - 8) / 2
                    height: parent.height
                    radius: Theme.radiusSm
                    color: Theme.surfaceContainer
                    border.width: 1
                    border.color: Theme.hairline

                    Column {
                        anchors.fill: parent
                        anchors.leftMargin: 10
                        anchors.rightMargin: 10
                        anchors.topMargin: 4
                        spacing: 1

                        Text {
                            width: parent.width
                            text: DiffBridge.rightName
                            color: Theme.ink
                            font.pixelSize: Theme.typeCaption
                            font.weight: Font.Medium
                            elide: Text.ElideMiddle
                        }
                        Text {
                            width: parent.width
                            text: DiffBridge.rightMeta
                            color: Theme.inkSecondary
                            font.pixelSize: Theme.typeMicro
                            elide: Text.ElideRight
                        }
                    }
                }
            }

            // Body container
            Rectangle {
                width: parent.width
                height: Math.max(120, rootCol.height - y)
                radius: Theme.radiusMd
                color: Theme.field
                border.width: 1
                border.color: Theme.hairline
                clip: true

                Text {
                    anchors.centerIn: parent
                    visible: DiffBridge.busy || DiffBridge.error !== ""
                    text: DiffBridge.busy ? qsTr("正在对比…") : Localize.message(DiffBridge.error)
                    color: DiffBridge.error !== "" ? Theme.danger : Theme.inkSecondary
                    font.pixelSize: Theme.typeBody
                }

                // --- Text diff ---
                ListView {
                    id: diffList
                    anchors.fill: parent
                    visible: !DiffBridge.busy && DiffBridge.error === "" && DiffBridge.kind === "text"
                    clip: true
                    model: root.displayRows
                    boundsBehavior: Flickable.StopAtBounds

                    delegate: Item {
                        id: diffRowItem
                        required property var modelData
                        width: diffList.width
                        height: 21

                        Row {
                            anchors.fill: parent

                            // Left cell
                            Rectangle {
                                width: Math.floor((diffRowItem.width - 1) / 2)
                                height: diffRowItem.height
                                color: root.rowBg(diffRowItem.modelData.kind, false)

                                Text {
                                    id: leftLineNum
                                    width: 44
                                    height: parent.height
                                    horizontalAlignment: Text.AlignRight
                                    verticalAlignment: Text.AlignVCenter
                                    rightPadding: 8
                                    text: diffRowItem.modelData.leftLine ? String(diffRowItem.modelData.leftLine) : ""
                                    color: Theme.inkTertiary
                                    font.family: Theme.monoFamily
                                    font.pixelSize: Theme.typeMicro
                                }

                                Text {
                                    anchors.left: leftLineNum.right
                                    anchors.right: parent.right
                                    anchors.rightMargin: 6
                                    height: parent.height
                                    verticalAlignment: Text.AlignVCenter
                                    text: diffRowItem.modelData.leftText
                                    color: Theme.ink
                                    font.family: Theme.monoFamily
                                    font.pixelSize: Theme.typeCaption
                                    elide: Text.ElideRight
                                }
                            }

                            Rectangle {
                                width: 1
                                height: diffRowItem.height
                                color: Theme.hairline
                            }

                            // Right cell
                            Rectangle {
                                width: diffRowItem.width - Math.floor((diffRowItem.width - 1) / 2) - 1
                                height: diffRowItem.height
                                color: root.rowBg(diffRowItem.modelData.kind, true)

                                Text {
                                    id: rightLineNum
                                    width: 44
                                    height: parent.height
                                    horizontalAlignment: Text.AlignRight
                                    verticalAlignment: Text.AlignVCenter
                                    rightPadding: 8
                                    text: diffRowItem.modelData.rightLine ? String(diffRowItem.modelData.rightLine) : ""
                                    color: Theme.inkTertiary
                                    font.family: Theme.monoFamily
                                    font.pixelSize: Theme.typeMicro
                                }

                                Text {
                                    anchors.left: rightLineNum.right
                                    anchors.right: parent.right
                                    anchors.rightMargin: 6
                                    height: parent.height
                                    verticalAlignment: Text.AlignVCenter
                                    text: diffRowItem.modelData.rightText
                                    color: Theme.ink
                                    font.family: Theme.monoFamily
                                    font.pixelSize: Theme.typeCaption
                                    elide: Text.ElideRight
                                }
                            }
                        }
                    }
                }

                // --- Image diff (Side-by-side) ---
                Row {
                    anchors.fill: parent
                    anchors.margins: 12
                    spacing: 12
                    visible: !DiffBridge.busy && DiffBridge.error === ""
                        && DiffBridge.kind === "image" && root.imageMode === "side"

                    Rectangle {
                        width: (parent.width - 12) / 2
                        height: parent.height
                        radius: Theme.radiusSm
                        color: Theme.surfaceContainer
                        clip: true

                        Image {
                            anchors.fill: parent
                            anchors.margins: 8
                            source: DiffBridge.leftPath !== ""
                                ? "image://thumbnail/" + encodeURIComponent(DiffBridge.leftPath) + "?size=1024&preview=1"
                                : ""
                            fillMode: Image.PreserveAspectFit
                            asynchronous: true
                            cache: false
                        }
                    }

                    Rectangle {
                        width: (parent.width - 12) / 2
                        height: parent.height
                        radius: Theme.radiusSm
                        color: Theme.surfaceContainer
                        clip: true

                        Image {
                            anchors.fill: parent
                            anchors.margins: 8
                            source: DiffBridge.rightPath !== ""
                                ? "image://thumbnail/" + encodeURIComponent(DiffBridge.rightPath) + "?size=1024&preview=1"
                                : ""
                            fillMode: Image.PreserveAspectFit
                            asynchronous: true
                            cache: false
                        }
                    }
                }

                // --- Image diff (Swipe slider overlay) ---
                Item {
                    id: swipeArea
                    anchors.fill: parent
                    anchors.margins: 12
                    visible: !DiffBridge.busy && DiffBridge.error === ""
                        && DiffBridge.kind === "image" && root.imageMode === "swipe"

                    Image {
                        anchors.fill: parent
                        source: DiffBridge.rightPath !== ""
                            ? "image://thumbnail/" + encodeURIComponent(DiffBridge.rightPath) + "?size=1024&preview=1"
                            : ""
                        fillMode: Image.PreserveAspectFit
                        asynchronous: true
                        cache: false
                    }

                    Item {
                        width: Math.max(0, Math.min(swipeArea.width, swipeArea.width * root.swipeRatio))
                        height: swipeArea.height
                        clip: true

                        Image {
                            width: swipeArea.width
                            height: swipeArea.height
                            source: DiffBridge.leftPath !== ""
                                ? "image://thumbnail/" + encodeURIComponent(DiffBridge.leftPath) + "?size=1024&preview=1"
                                : ""
                            fillMode: Image.PreserveAspectFit
                            asynchronous: true
                            cache: false
                        }
                    }

                    Rectangle {
                        x: Math.round(swipeArea.width * root.swipeRatio) - 1
                        width: 2
                        height: swipeArea.height
                        color: root.accent
                    }

                    MouseArea {
                        anchors.fill: parent
                        cursorShape: Qt.SplitHCursor
                        Accessible.role: Accessible.Slider
                        Accessible.name: qsTr("拖动以对比左右图片")
                        onPressed: function (mouse) {
                            root.swipeRatio = Math.max(0, Math.min(1, mouse.x / Math.max(1, width)))
                        }
                        onPositionChanged: function (mouse) {
                            if (pressed)
                                root.swipeRatio = Math.max(0, Math.min(1, mouse.x / Math.max(1, width)))
                        }
                    }
                }

                // --- Binary diff ---
                Flickable {
                    id: binFlick
                    anchors.fill: parent
                    anchors.margins: 12
                    visible: !DiffBridge.busy && DiffBridge.error === "" && DiffBridge.kind === "binary"
                    contentWidth: width
                    contentHeight: binCol.implicitHeight
                    clip: true
                    boundsBehavior: Flickable.StopAtBounds

                    Column {
                        id: binCol
                        width: parent.width
                        spacing: 10

                        Text {
                            width: parent.width
                            text: qsTr("左侧 SHA-256: ") + DiffBridge.leftSha256
                            color: Theme.inkSecondary
                            font.family: Theme.monoFamily
                            font.pixelSize: Theme.typeMicro
                            elide: Text.ElideMiddle
                        }
                        Text {
                            width: parent.width
                            text: qsTr("右侧 SHA-256: ") + DiffBridge.rightSha256
                            color: Theme.inkSecondary
                            font.family: Theme.monoFamily
                            font.pixelSize: Theme.typeMicro
                            elide: Text.ElideMiddle
                        }

                        Row {
                            width: parent.width
                            spacing: 12

                            Rectangle {
                                width: (parent.width - 12) / 2
                                height: leftHexText.implicitHeight + 16
                                radius: Theme.radiusSm
                                color: Theme.surfaceContainer
                                border.width: 1
                                border.color: Theme.hairline

                                Text {
                                    id: leftHexText
                                    x: 10
                                    y: 8
                                    width: parent.width - 20
                                    text: DiffBridge.leftHex || qsTr("（空文件）")
                                    color: Theme.ink
                                    font.family: Theme.monoFamily
                                    font.pixelSize: Theme.typeMicro
                                    wrapMode: Text.NoWrap
                                }
                            }

                            Rectangle {
                                width: (parent.width - 12) / 2
                                height: rightHexText.implicitHeight + 16
                                radius: Theme.radiusSm
                                color: Theme.surfaceContainer
                                border.width: 1
                                border.color: Theme.hairline

                                Text {
                                    id: rightHexText
                                    x: 10
                                    y: 8
                                    width: parent.width - 20
                                    text: DiffBridge.rightHex || qsTr("（空文件）")
                                    color: Theme.ink
                                    font.family: Theme.monoFamily
                                    font.pixelSize: Theme.typeMicro
                                    wrapMode: Text.NoWrap
                                }
                            }
                        }
                    }
                }

                ScrollBar {
                    target: diffList.visible ? diffList
                        : (binFlick.visible ? binFlick : null)
                    anchors.right: parent.right
                    anchors.rightMargin: 2
                    y: 0
                }
            }
        }
    }
}
