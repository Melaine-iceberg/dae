pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// Dual-mode dialog for splitting large files (FAT32 4 GiB presets) and
// combining sequential `.001` volumes back together.
FocusScope {
    id: root

    property bool dark: true
    property color accent: Theme.accent
    property string mode: "split" // "split" | "combine"
    property string sourcePath: ""
    property string outputDir: ""
    property real chunkMib: 4095
    property bool customChunk: false
    property bool writeSha256: true
    property var inspectInfo: ({})

    signal closed()

    visible: false
    z: 1011
    focus: visible

    Accessible.role: Accessible.Dialog
    Accessible.name: root.mode === "split" ? qsTr("分割大文件") : qsTr("合并分卷文件")

    function openSplit(path: string, dir: string): void {
        root.mode = "split"
        root.sourcePath = path
        root.outputDir = dir
        root.chunkMib = 4095
        root.customChunk = false
        root.writeSha256 = true
        customMibField.text = "512"
        root.visible = true
        modalFrame.activateModal()
    }

    function openCombine(partPath: string): void {
        root.mode = "combine"
        root.sourcePath = partPath
        try {
            root.inspectInfo = JSON.parse(FileToolsBridge.inspectSplitParts(partPath) || "{}")
        } catch (err) {
            root.inspectInfo = ({})
        }
        outPathField.text = root.inspectInfo.defaultOutputPath || ""
        root.visible = true
        modalFrame.activateModal()
    }

    function close(): void {
        if (FileToolsBridge.busy)
            FileToolsBridge.cancel()
        root.visible = false
        root.closed()
    }

    function submit(): void {
        if (root.mode === "split") {
            const mib = root.customChunk ? (parseFloat(customMibField.text) || 100) : root.chunkMib
            const bytes = Math.max(1024, Math.round(mib * 1024 * 1024))
            FileToolsBridge.splitFile(root.sourcePath, root.outputDir, bytes, root.writeSha256)
        } else {
            FileToolsBridge.combineFiles(root.sourcePath, outPathField.text.trim())
        }
    }

    Connections {
        target: FileToolsBridge
        function onOperationFinished(kind: string): void {
            if (root.visible && (kind === "splitFile" || kind === "combineFiles"))
                root.close()
        }
    }

    ModalOverlay {
        id: modalFrame
        anchors.fill: parent
        active: root.visible
        dark: root.dark
        accessibleTitle: root.Accessible.name
        panelWidth: Math.min(500, root.width - 48)
        panelHeight: col.implicitHeight + 36
        radius: Theme.radiusXl

        onScrimCanceled: root.close()
        onEscapePressed: root.close()

        Column {
            id: col
            x: 18
            y: 18
            width: parent.width - 36
            spacing: 12

            DialogHeader {
                width: parent.width
                title: root.mode === "split" ? qsTr("分割大文件") : qsTr("合并分卷文件")
                subtitle: root.sourcePath
                onCloseRequested: root.close()
            }

            // Split mode options
            Column {
                width: parent.width
                visible: root.mode === "split"
                spacing: 10

                Text {
                    text: qsTr("分卷大小")
                    color: Theme.inkSecondary
                    font.pixelSize: Theme.typeMicro
                }

                Flow {
                    width: parent.width
                    spacing: 6
                    M3Chip { pill: true; label: "FAT32 (4095 MiB)"; active: !root.customChunk && root.chunkMib === 4095; tip: "FAT32"; onClicked: { root.customChunk = false; root.chunkMib = 4095 } }
                    M3Chip { pill: true; label: "2 GiB"; active: !root.customChunk && root.chunkMib === 2048; tip: "2 GiB"; onClicked: { root.customChunk = false; root.chunkMib = 2048 } }
                    M3Chip { pill: true; label: "1 GiB"; active: !root.customChunk && root.chunkMib === 1024; tip: "1 GiB"; onClicked: { root.customChunk = false; root.chunkMib = 1024 } }
                    M3Chip { pill: true; label: "700 MiB"; active: !root.customChunk && root.chunkMib === 700; tip: "700 MiB"; onClicked: { root.customChunk = false; root.chunkMib = 700 } }
                    M3Chip { pill: true; label: "100 MiB"; active: !root.customChunk && root.chunkMib === 100; tip: "100 MiB"; onClicked: { root.customChunk = false; root.chunkMib = 100 } }
                    M3Chip { pill: true; label: "10 MiB"; active: !root.customChunk && root.chunkMib === 10; tip: "10 MiB"; onClicked: { root.customChunk = false; root.chunkMib = 10 } }
                    M3Chip { pill: true; label: qsTr("自定义"); active: root.customChunk; tip: qsTr("自定义 MiB 大小"); onClicked: root.customChunk = true }
                }

                M3TextField {
                    id: customMibField
                    width: 180
                    visible: root.customChunk
                    mono: true
                    label: qsTr("每卷大小 (MiB)")
                    accessibleName: qsTr("自定义分卷大小")
                }

                Row {
                    spacing: 8
                    M3Switch {
                        checked: root.writeSha256
                        Accessible.name: qsTr("生成 .sha256 校验清单")
                        onClicked: root.writeSha256 = !root.writeSha256
                    }
                    Text {
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("同时生成 .sha256 校验清单")
                        color: Theme.inkSecondary
                        font.pixelSize: Theme.typeCaption
                    }
                }
            }

            // Combine mode info
            Column {
                width: parent.width
                visible: root.mode === "combine"
                spacing: 8

                Text {
                    width: parent.width
                    text: root.inspectInfo.error
                        ? root.inspectInfo.error
                        : qsTr("检测到 %1 个分卷，总计 %2 字节")
                            .arg(root.inspectInfo.parts ? root.inspectInfo.parts.length : 0)
                            .arg(root.inspectInfo.totalBytes || 0)
                    color: root.inspectInfo.error ? Theme.danger : Theme.ink
                    font.pixelSize: Theme.typeCaption
                    wrapMode: Text.Wrap
                }

                Text {
                    width: parent.width
                    visible: root.inspectInfo.missingIndices && root.inspectInfo.missingIndices.length > 0
                    text: qsTr("警告：缺少分卷编号 %1").arg(root.inspectInfo.missingIndices ? root.inspectInfo.missingIndices.join(", ") : "")
                    color: Theme.danger
                    font.pixelSize: Theme.typeMicro
                    wrapMode: Text.Wrap
                }

                M3TextField {
                    id: outPathField
                    width: parent.width
                    label: qsTr("输出文件路径")
                    mono: true
                    accessibleName: qsTr("输出文件路径")
                }
            }

            Rectangle {
                width: parent.width
                height: 4
                radius: 2
                visible: FileToolsBridge.busy
                color: Theme.hairline
                Rectangle {
                    height: parent.height
                    radius: 2
                    width: parent.width * FileToolsBridge.progress
                    color: root.accent
                }
            }

            Row {
                anchors.right: parent.right
                spacing: 8
                M3Button {
                    size: "lg"
                    variant: "quiet"
                    label: FileToolsBridge.busy ? qsTr("取消") : qsTr("关闭")
                    onClicked: root.close()
                }
                M3Button {
                    size: "lg"
                    variant: "primary"
                    enabled: !FileToolsBridge.busy
                        && (root.mode === "split"
                            || (!root.inspectInfo.error
                                && (!root.inspectInfo.missingIndices || root.inspectInfo.missingIndices.length === 0)))
                    label: root.mode === "split" ? qsTr("开始分割") : qsTr("开始合并")
                    onClicked: root.submit()
                }
            }
        }
    }
}
