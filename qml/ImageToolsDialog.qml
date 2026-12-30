pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// Batch image resize, format conversion (PNG/JPEG/WebP), and EXIF stripping.
FocusScope {
    id: root

    property bool dark: true
    property color accent: Theme.accent
    property list<string> targets: []
    property string targetFormat: "keep" // "keep" | "png" | "jpeg" | "webp"
    property string resizeMode: "none"   // "none" | "maxEdge" | "width" | "height" | "percent"
    property int quality: 90
    property bool stripExif: true
    property bool overwrite: false

    signal closed()

    visible: false
    z: 1011
    focus: visible

    Accessible.role: Accessible.Dialog
    Accessible.name: qsTr("批量图片处理")

    function open(paths: list<string>): void {
        root.targets = paths
        root.targetFormat = "keep"
        root.resizeMode = "none"
        root.quality = 90
        root.stripExif = true
        root.overwrite = false
        sizeInput.text = "1920"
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
        const val = Math.max(1, parseInt(sizeInput.text, 10) || 100)
        const w = (root.resizeMode === "maxEdge" || root.resizeMode === "width") ? val : 0
        const h = (root.resizeMode === "maxEdge" || root.resizeMode === "height") ? val : 0
        const pct = root.resizeMode === "percent" ? Math.min(400, val) : 100
        FileToolsBridge.convertImages(
            root.targets,
            root.targetFormat,
            root.quality,
            root.resizeMode,
            w,
            h,
            pct,
            root.stripExif,
            root.overwrite,
            ""
        )
    }

    Connections {
        target: FileToolsBridge
        function onOperationFinished(kind: string): void {
            if (root.visible && kind === "imageConvert")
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
                title: qsTr("批量缩图与格式转换")
                subtitle: qsTr("已选择 %1 张图片").arg(root.targets.length)
                onCloseRequested: root.close()
            }

            Column {
                width: parent.width
                spacing: 6
                Text {
                    text: qsTr("输出格式")
                    color: Theme.inkSecondary
                    font.pixelSize: Theme.typeMicro
                }
                Row {
                    spacing: 6
                    M3Chip { pill: true; label: qsTr("保持原格式"); active: root.targetFormat === "keep"; tip: qsTr("保持原格式"); onClicked: root.targetFormat = "keep" }
                    M3Chip { pill: true; label: "PNG"; active: root.targetFormat === "png"; tip: "PNG"; onClicked: root.targetFormat = "png" }
                    M3Chip { pill: true; label: "JPEG"; active: root.targetFormat === "jpeg"; tip: "JPEG"; onClicked: root.targetFormat = "jpeg" }
                    M3Chip { pill: true; label: "WebP"; active: root.targetFormat === "webp"; tip: "WebP"; onClicked: root.targetFormat = "webp" }
                }
            }

            Column {
                width: parent.width
                spacing: 6
                visible: root.targetFormat === "jpeg"
                Text {
                    text: qsTr("JPEG 质量：%1%").arg(root.quality)
                    color: Theme.inkSecondary
                    font.pixelSize: Theme.typeMicro
                }
                Row {
                    spacing: 6
                    M3Chip { pill: true; label: "75%"; active: root.quality === 75; tip: "75%"; onClicked: root.quality = 75 }
                    M3Chip { pill: true; label: "85%"; active: root.quality === 85; tip: "85%"; onClicked: root.quality = 85 }
                    M3Chip { pill: true; label: "90%"; active: root.quality === 90; tip: "90%"; onClicked: root.quality = 90 }
                    M3Chip { pill: true; label: "95%"; active: root.quality === 95; tip: "95%"; onClicked: root.quality = 95 }
                }
            }

            Column {
                width: parent.width
                spacing: 6
                Text {
                    text: qsTr("尺寸调整")
                    color: Theme.inkSecondary
                    font.pixelSize: Theme.typeMicro
                }
                Flow {
                    width: parent.width
                    spacing: 6
                    M3Chip { pill: true; label: qsTr("不缩放"); active: root.resizeMode === "none"; tip: qsTr("不缩放"); onClicked: root.resizeMode = "none" }
                    M3Chip { pill: true; label: qsTr("限制最长边"); active: root.resizeMode === "maxEdge"; tip: qsTr("限制最长边"); onClicked: { root.resizeMode = "maxEdge"; sizeInput.text = "1920" } }
                    M3Chip { pill: true; label: qsTr("按宽度"); active: root.resizeMode === "width"; tip: qsTr("按宽度"); onClicked: { root.resizeMode = "width"; sizeInput.text = "1280" } }
                    M3Chip { pill: true; label: qsTr("按高度"); active: root.resizeMode === "height"; tip: qsTr("按高度"); onClicked: { root.resizeMode = "height"; sizeInput.text = "1080" } }
                    M3Chip { pill: true; label: qsTr("按百分比"); active: root.resizeMode === "percent"; tip: qsTr("按百分比"); onClicked: { root.resizeMode = "percent"; sizeInput.text = "50" } }
                }
                M3TextField {
                    id: sizeInput
                    width: 180
                    visible: root.resizeMode !== "none"
                    mono: true
                    label: root.resizeMode === "percent" ? qsTr("比例 (%)") : qsTr("像素值 (px)")
                    accessibleName: qsTr("目标尺寸")
                    onAccepted: root.submit()
                }
            }

            Row {
                spacing: 8
                M3Switch {
                    checked: root.stripExif
                    Accessible.name: qsTr("清除 EXIF 隐私信息")
                    onClicked: root.stripExif = !root.stripExif
                }
                Text {
                    anchors.verticalCenter: parent.verticalCenter
                    text: qsTr("清除 EXIF / GPS / 注释隐私信息")
                    color: Theme.inkSecondary
                    font.pixelSize: Theme.typeCaption
                }
            }

            Row {
                spacing: 8
                M3Switch {
                    checked: root.overwrite
                    Accessible.name: qsTr("覆盖原文件")
                    onClicked: root.overwrite = !root.overwrite
                }
                Text {
                    anchors.verticalCenter: parent.verticalCenter
                    text: qsTr("直接覆盖原文件（否则另存副本）")
                    color: Theme.inkSecondary
                    font.pixelSize: Theme.typeCaption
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
                    enabled: !FileToolsBridge.busy && root.targets.length > 0
                    label: FileToolsBridge.busy ? qsTr("处理中…") : qsTr("开始处理")
                    onClicked: root.submit()
                }
            }
        }
    }
}
