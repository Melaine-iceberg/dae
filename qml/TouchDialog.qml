pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// Single or batch timestamp editor (touch): modified, accessed, and created
// (on Windows/macOS), with optional recursion for directories.
FocusScope {
    id: root

    property bool dark: true
    property color accent: Theme.accent
    property list<string> targets: []
    property bool hasDirectory: false
    property bool editModified: true
    property bool editAccessed: false
    property bool editCreated: false
    property bool recursive: false
    property string errorText: ""

    signal closed()

    visible: false
    z: 1011
    focus: visible

    Accessible.role: Accessible.Dialog
    Accessible.name: qsTr("修改时间戳")

    function pad2(n: int): string { return n < 10 ? "0" + n : String(n) }

    function formatLocal(ms: real): string {
        const d = new Date(ms)
        return d.getFullYear() + "-" + root.pad2(d.getMonth() + 1) + "-" + root.pad2(d.getDate())
            + " " + root.pad2(d.getHours()) + ":" + root.pad2(d.getMinutes()) + ":" + root.pad2(d.getSeconds())
    }

    function parseLocal(text: string): real {
        const m = /^(\d{4})-(\d{2})-(\d{2})(?:[ T](\d{2}):(\d{2})(?::(\d{2}))?)?$/.exec(text.trim())
        if (!m)
            return -1
        const d = new Date(
            parseInt(m[1], 10),
            parseInt(m[2], 10) - 1,
            parseInt(m[3], 10),
            m[4] ? parseInt(m[4], 10) : 0,
            m[5] ? parseInt(m[5], 10) : 0,
            m[6] ? parseInt(m[6], 10) : 0
        )
        return isNaN(d.getTime()) ? -1 : d.getTime()
    }

    function open(paths: list<string>, containsDir: bool): void {
        root.targets = paths
        root.hasDirectory = containsDir
        const nowStr = root.formatLocal(Date.now())
        modField.text = nowStr
        accField.text = nowStr
        crField.text = nowStr
        root.editModified = true
        root.editAccessed = false
        root.editCreated = false
        root.recursive = false
        root.errorText = ""
        root.visible = true
        modalFrame.activateModal()
    }

    function close(): void {
        root.visible = false
        root.closed()
    }

    function setAllNow(): void {
        const nowStr = root.formatLocal(Date.now())
        modField.text = nowStr
        accField.text = nowStr
        crField.text = nowStr
    }

    function submit(): void {
        const cMs = (Qt.platform.os !== "linux" && root.editCreated) ? root.parseLocal(crField.text) : -1
        const mMs = root.editModified ? root.parseLocal(modField.text) : -1
        const aMs = root.editAccessed ? root.parseLocal(accField.text) : -1
        if ((Qt.platform.os !== "linux" && root.editCreated && cMs < 0)
                || (root.editModified && mMs < 0)
                || (root.editAccessed && aMs < 0)) {
            root.errorText = qsTr("时间格式无效，请使用 YYYY-MM-DD HH:MM:SS")
            return
        }
        if (cMs < 0 && mMs < 0 && aMs < 0) {
            root.errorText = qsTr("请至少勾选一项要修改的时间")
            return
        }
        root.errorText = ""
        FileToolsBridge.touchEntries(root.targets, cMs, mMs, aMs, root.recursive)
        root.close()
    }

    ModalOverlay {
        id: modalFrame
        anchors.fill: parent
        active: root.visible
        dark: root.dark
        accessibleTitle: root.Accessible.name
        panelWidth: Math.min(460, root.width - 48)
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
                title: qsTr("修改时间戳 (Touch)")
                subtitle: qsTr("已选择 %1 项").arg(root.targets.length)
                onCloseRequested: root.close()
            }

            Row {
                spacing: 8
                M3Button {
                    size: "sm"
                    variant: "tonal"
                    label: qsTr("设为当前时间")
                    onClicked: root.setAllNow()
                }
                M3Button {
                    size: "sm"
                    variant: "outlined"
                    label: qsTr("全部同步修改时间")
                    onClicked: {
                        accField.text = modField.text
                        crField.text = modField.text
                    }
                }
            }

            Row {
                width: parent.width
                spacing: 8
                M3Chip {
                    anchors.verticalCenter: parent.verticalCenter
                    pill: true
                    label: qsTr("修改时间")
                    active: root.editModified
                    tip: qsTr("修改最后修改时间")
                    onClicked: root.editModified = !root.editModified
                }
                M3TextField {
                    id: modField
                    width: parent.width - 108
                    enabled: root.editModified
                    mono: true
                    placeholder: "YYYY-MM-DD HH:MM:SS"
                    accessibleName: qsTr("修改时间")
                    onAccepted: root.submit()
                }
            }

            Row {
                width: parent.width
                spacing: 8
                M3Chip {
                    anchors.verticalCenter: parent.verticalCenter
                    pill: true
                    label: qsTr("访问时间")
                    active: root.editAccessed
                    tip: qsTr("修改最后访问时间")
                    onClicked: root.editAccessed = !root.editAccessed
                }
                M3TextField {
                    id: accField
                    width: parent.width - 108
                    enabled: root.editAccessed
                    mono: true
                    placeholder: "YYYY-MM-DD HH:MM:SS"
                    accessibleName: qsTr("访问时间")
                    onAccepted: root.submit()
                }
            }

            Row {
                width: parent.width
                spacing: 8
                visible: Qt.platform.os !== "linux"
                M3Chip {
                    anchors.verticalCenter: parent.verticalCenter
                    pill: true
                    label: qsTr("创建时间")
                    active: root.editCreated
                    tip: qsTr("修改文件创建时间")
                    onClicked: root.editCreated = !root.editCreated
                }
                M3TextField {
                    id: crField
                    width: parent.width - 108
                    enabled: root.editCreated
                    mono: true
                    placeholder: "YYYY-MM-DD HH:MM:SS"
                    accessibleName: qsTr("创建时间")
                    onAccepted: root.submit()
                }
            }

            Row {
                visible: root.hasDirectory
                spacing: 8
                M3Switch {
                    checked: root.recursive
                    Accessible.name: qsTr("递归应用到所有子项")
                    onClicked: root.recursive = !root.recursive
                }
                Text {
                    anchors.verticalCenter: parent.verticalCenter
                    text: qsTr("递归应用到所有子项（跳过符号链接）")
                    color: Theme.inkSecondary
                    font.pixelSize: Theme.typeCaption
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
                    label: qsTr("应用")
                    onClicked: root.submit()
                }
            }
        }
    }
}
