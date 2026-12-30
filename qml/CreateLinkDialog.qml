pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// Explicit link creation dialog: Symlink, Hardlink, or Windows Junction.
FocusScope {
    id: root

    property bool dark: true
    property color accent: Theme.accent
    property string linkKind: "symlink" // "symlink" | "hardlink" | "junction"
    property string errorText: ""

    signal closed()

    visible: false
    z: 1011
    focus: visible

    Accessible.role: Accessible.Dialog
    Accessible.name: qsTr("创建链接")

    function baseName(path: string): string {
        const clean = String(path).replace(/[\\/]+$/, "")
        const idx = Math.max(clean.lastIndexOf("/"), clean.lastIndexOf("\\"))
        return idx >= 0 ? clean.substring(idx + 1) : clean
    }

    function open(targetPath: string, directory: string): void {
        root.linkKind = "symlink"
        root.errorText = ""
        targetField.text = targetPath || ""
        const sep = directory.indexOf("\\") >= 0 && directory.indexOf("/") < 0 ? "\\" : "/"
        const base = directory.endsWith("/") || directory.endsWith("\\") ? directory : (directory + sep)
        const name = targetPath ? root.baseName(targetPath) : ""
        linkField.text = name !== "" ? (base + "link_" + name) : base
        root.visible = true
        modalFrame.activateModal()
        Qt.callLater(function () {
            if (root.visible)
                linkField.focusInput()
        })
    }

    function close(): void {
        root.visible = false
        root.closed()
    }

    function submit(): void {
        const target = targetField.text.trim()
        const linkPath = linkField.text.trim()
        if (target === "" || linkPath === "") {
            root.errorText = qsTr("请填写目标路径和链接路径")
            return
        }
        root.errorText = ""
        Workspace.createLink(target, linkPath, root.linkKind)
        root.close()
    }

    ModalOverlay {
        id: modalFrame
        anchors.fill: parent
        active: root.visible
        dark: root.dark
        accessibleTitle: root.Accessible.name
        panelWidth: Math.min(480, root.width - 48)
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
                title: qsTr("创建链接")
                onCloseRequested: root.close()
            }

            Row {
                spacing: 6
                M3Chip {
                    pill: true
                    label: qsTr("符号链接 (Symlink)")
                    active: root.linkKind === "symlink"
                    tip: qsTr("可跨分区指向文件或文件夹")
                    onClicked: root.linkKind = "symlink"
                }
                M3Chip {
                    pill: true
                    label: qsTr("硬链接 (Hardlink)")
                    active: root.linkKind === "hardlink"
                    tip: qsTr("仅支持同分区文件")
                    onClicked: root.linkKind = "hardlink"
                }
                M3Chip {
                    visible: Qt.platform.os === "windows"
                    pill: true
                    label: qsTr("目录联接 (Junction)")
                    active: root.linkKind === "junction"
                    tip: qsTr("Windows 文件夹联接点")
                    onClicked: root.linkKind = "junction"
                }
            }

            M3TextField {
                id: targetField
                width: parent.width
                label: qsTr("目标路径")
                mono: true
                placeholder: qsTr("要链接到的现有文件或文件夹")
                accessibleName: qsTr("目标路径")
                onAccepted: linkField.focusInput()
            }

            M3TextField {
                id: linkField
                width: parent.width
                label: qsTr("新链接路径")
                mono: true
                placeholder: qsTr("要创建的链接完整路径")
                accessibleName: qsTr("新链接路径")
                onAccepted: root.submit()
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
                    label: qsTr("创建")
                    onClicked: root.submit()
                }
            }
        }
    }
}
