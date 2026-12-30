pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// Advanced archive creation dialog: modern formats (ZIP, 7Z, TAR.ZST, TAR.XZ,
// TAR.GZ, TAR.BZ2, TAR, ZST), compression level, password, and split volumes.
FocusScope {
    id: root

    property bool dark: true
    property color accent: Theme.accent
    property list<string> targets: []
    property string destinationDir: ""
    property bool singleFile: false
    property string format: "zip"
    property string level: "normal" // "store" | "fast" | "normal" | "maximum"
    property real splitMib: 0
    property bool customSplit: false
    property string errorText: ""

    readonly property bool supportsPassword: root.format === "zip" || root.format === "7z"

    signal closed()

    visible: false
    z: 1011
    focus: visible

    Accessible.role: Accessible.Dialog
    Accessible.name: qsTr("高级压缩")

    function open(paths: list<string>, destDir: string, isSingleFile: bool): void {
        root.targets = paths
        root.destinationDir = destDir
        root.singleFile = isSingleFile
        root.format = "zip"
        root.level = "normal"
        root.splitMib = 0
        root.customSplit = false
        root.errorText = ""
        nameField.text = ""
        pwField.text = ""
        pwConfirmField.text = ""
        customSplitField.text = "512"
        root.visible = true
        modalFrame.activateModal()
    }

    function close(): void {
        root.visible = false
        root.closed()
    }

    function submit(): void {
        if (root.supportsPassword && pwField.text !== pwConfirmField.text) {
            root.errorText = qsTr("两次输入的密码不一致")
            return
        }
        const mib = root.customSplit ? (parseFloat(customSplitField.text) || 0) : root.splitMib
        const splitBytes = mib > 0 ? Math.round(mib * 1024 * 1024) : 0
        root.errorText = ""
        Workspace.compressEntriesWithOptions(
            root.targets,
            root.destinationDir,
            root.format,
            root.supportsPassword ? pwField.text : "",
            root.level,
            splitBytes,
            nameField.text.trim()
        )
        root.close()
    }

    ModalOverlay {
        id: modalFrame
        anchors.fill: parent
        active: root.visible
        dark: root.dark
        accessibleTitle: root.Accessible.name
        panelWidth: Math.min(520, root.width - 48)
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
                title: qsTr("高级压缩选项")
                subtitle: qsTr("已选择 %1 项").arg(root.targets.length)
                onCloseRequested: root.close()
            }

            M3TextField {
                id: nameField
                width: parent.width
                label: qsTr("压缩包名称（可选）")
                placeholder: qsTr("留空则自动命名")
                accessibleName: qsTr("压缩包名称")
            }

            Column {
                width: parent.width
                spacing: 6
                Text {
                    text: qsTr("格式")
                    color: Theme.inkSecondary
                    font.pixelSize: Theme.typeMicro
                }
                Flow {
                    width: parent.width
                    spacing: 6
                    M3Chip { pill: true; label: "ZIP"; active: root.format === "zip"; tip: "ZIP"; onClicked: root.format = "zip" }
                    M3Chip { pill: true; label: "7Z"; active: root.format === "7z"; tip: "7Z"; onClicked: root.format = "7z" }
                    M3Chip { pill: true; label: "TAR.ZST"; active: root.format === "tar.zst"; tip: "TAR.ZST"; onClicked: root.format = "tar.zst" }
                    M3Chip { pill: true; label: "TAR.XZ"; active: root.format === "tar.xz"; tip: "TAR.XZ"; onClicked: root.format = "tar.xz" }
                    M3Chip { pill: true; label: "TAR.GZ"; active: root.format === "tar.gz"; tip: "TAR.GZ"; onClicked: root.format = "tar.gz" }
                    M3Chip { pill: true; label: "TAR.BZ2"; active: root.format === "tar.bz2"; tip: "TAR.BZ2"; onClicked: root.format = "tar.bz2" }
                    M3Chip { pill: true; label: "TAR"; active: root.format === "tar"; tip: "TAR"; onClicked: root.format = "tar" }
                    M3Chip { visible: root.singleFile; pill: true; label: "ZST"; active: root.format === "zst"; tip: qsTr("单文件 Zstandard 压缩"); onClicked: root.format = "zst" }
                }
            }

            Column {
                width: parent.width
                spacing: 6
                Text {
                    text: qsTr("压缩等级")
                    color: Theme.inkSecondary
                    font.pixelSize: Theme.typeMicro
                }
                Row {
                    spacing: 6
                    M3Chip { pill: true; label: qsTr("仅存储"); active: root.level === "store"; tip: qsTr("不压缩，速度最快"); onClicked: root.level = "store" }
                    M3Chip { pill: true; label: qsTr("快速"); active: root.level === "fast"; tip: qsTr("较低压缩率，更快"); onClicked: root.level = "fast" }
                    M3Chip { pill: true; label: qsTr("标准"); active: root.level === "normal"; tip: qsTr("平衡速度与体积"); onClicked: root.level = "normal" }
                    M3Chip { pill: true; label: qsTr("极限"); active: root.level === "maximum"; tip: qsTr("最高压缩率，较慢"); onClicked: root.level = "maximum" }
                }
            }

            Column {
                width: parent.width
                spacing: 6
                Text {
                    text: qsTr("分卷大小")
                    color: Theme.inkSecondary
                    font.pixelSize: Theme.typeMicro
                }
                Flow {
                    width: parent.width
                    spacing: 6
                    M3Chip { pill: true; label: qsTr("不分卷"); active: !root.customSplit && root.splitMib === 0; tip: qsTr("不分卷"); onClicked: { root.customSplit = false; root.splitMib = 0 } }
                    M3Chip { pill: true; label: "10 MiB"; active: !root.customSplit && root.splitMib === 10; tip: "10 MiB"; onClicked: { root.customSplit = false; root.splitMib = 10 } }
                    M3Chip { pill: true; label: "100 MiB"; active: !root.customSplit && root.splitMib === 100; tip: "100 MiB"; onClicked: { root.customSplit = false; root.splitMib = 100 } }
                    M3Chip { pill: true; label: "700 MiB"; active: !root.customSplit && root.splitMib === 700; tip: "700 MiB"; onClicked: { root.customSplit = false; root.splitMib = 700 } }
                    M3Chip { pill: true; label: "2 GiB"; active: !root.customSplit && root.splitMib === 2048; tip: "2 GiB"; onClicked: { root.customSplit = false; root.splitMib = 2048 } }
                    M3Chip { pill: true; label: "4 GiB (FAT32)"; active: !root.customSplit && root.splitMib === 4095; tip: "FAT32"; onClicked: { root.customSplit = false; root.splitMib = 4095 } }
                    M3Chip { pill: true; label: qsTr("自定义"); active: root.customSplit; tip: qsTr("自定义分卷"); onClicked: root.customSplit = true }
                }
                M3TextField {
                    id: customSplitField
                    width: 180
                    visible: root.customSplit
                    mono: true
                    label: qsTr("每卷大小 (MiB)")
                    accessibleName: qsTr("自定义分卷大小")
                }
            }

            Row {
                width: parent.width
                spacing: 8
                visible: root.supportsPassword
                M3TextField {
                    id: pwField
                    width: (parent.width - 8) / 2
                    label: qsTr("密码（可选）")
                    password: true
                    accessibleName: qsTr("压缩包密码")
                }
                M3TextField {
                    id: pwConfirmField
                    width: (parent.width - 8) / 2
                    label: qsTr("确认密码")
                    password: true
                    accessibleName: qsTr("确认压缩包密码")
                }
            }

            Text {
                width: parent.width
                visible: root.errorText !== ""
                text: root.errorText
                color: Theme.danger
                font.pixelSize: Theme.typeMicro
                wrapMode: Text.Wrap
            }

            Row {
                anchors.right: parent.right
                spacing: 8
                M3Button {
                    size: "lg"
                    variant: "quiet"
                    label: qsTr("取消")
                    onClicked: root.close()
                }
                M3Button {
                    size: "lg"
                    variant: "primary"
                    label: qsTr("开始压缩")
                    onClicked: root.submit()
                }
            }
        }
    }
}
