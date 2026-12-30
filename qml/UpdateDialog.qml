pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import "DialogFocus.js" as DialogFocus
import "Localize.js" as Localize

// Update status and the single "download and install" action. The startup
// check is silent; this dialog is the place where a failure becomes visible
// and where the user can check again.
FocusScope {
    id: root

    property bool dark: true
    property color accent: Theme.accent

    readonly property color textColor: Theme.ink
    readonly property color mutedColor: Theme.inkSecondary
    readonly property color hairline: Theme.hairline
    readonly property color dangerColor: Theme.danger
    readonly property bool busy: Updater.checking || Updater.downloading
        || Updater.restarting

    visible: false
    z: 1005
    focus: visible

    Accessible.role: Accessible.Dialog
    Accessible.name: qsTr("软件更新")

    signal canceled()

    function open(): void {
        root.visible = true
        if (!Updater.checking && !Updater.downloading && !Updater.available
                && !Updater.checked)
            Updater.check(true)
        else
            modalFrame.activateModal()
        // Opening from a menu: the menu is still unwinding and would take the
        // focus back, which silently disables Escape.
        Qt.callLater(function () {
            if (root.visible)
                modalFrame.activateModal()
        })
    }

    function close(): void {
        root.visible = false
    }

    function dismiss(): void {
        if (Updater.restarting || !root.visible)
            return
        root.close()
        root.canceled()
    }

    function checkNow(): void {
        if (!root.busy)
            Updater.check(true)
    }

    ModalOverlay {
        id: modalFrame
        anchors.fill: parent
        active: root.visible
        dark: root.dark
        accessibleTitle: root.Accessible.name
        panelWidth: Math.min(470, root.width - 40)
        panelHeight: Math.min(410, root.height - 48)
        radius: Theme.radiusXl

        onScrimCanceled: root.dismiss()
        onEscapePressed: root.dismiss()

        Item {
            id: inner
            anchors.fill: parent
            anchors.margins: 18

            Column {
                id: body
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: parent.top
                spacing: 0

                DialogHeader {
                    width: parent.width
                    title: qsTr("软件更新")
                    subtitle: qsTr("当前版本 v") + Updater.currentVersion
                    onCloseRequested: root.dismiss()
                }

                Item { width: 1; height: 12 }

                /// Debug or non-updatable packaged installs keep the fallback
                /// note; release MSIX builds enable `Updater.supported` and run
                /// the standard in-app update flow via Windows PackageManager.
                Text {
                    width: parent.width
                    height: visible ? implicitHeight + 12 : 0
                    visible: Updater.packaged && !Updater.supported
                    text: qsTr("此安装来自 Windows 应用包：更新随新版本安装包到来，应用无法自行替换自身。")
                    color: root.mutedColor
                    font.pixelSize: Theme.typeCaption
                    wrapMode: Text.Wrap
                }

                Text {
                    width: parent.width
                    visible: Updater.checking
                    text: qsTr("正在检查更新…")
                    color: root.textColor
                    font.pixelSize: Theme.typeCaption
                }

                Text {
                    width: parent.width
                    visible: !Updater.checking && Updater.restarting
                    text: qsTr("正在安装更新，应用即将重启…")
                    color: root.textColor
                    font.pixelSize: Theme.typeCaption
                }

                Text {
                    width: parent.width
                    visible: !Updater.checking && !Updater.restarting && Updater.available
                        && !Updater.downloading
                    text: qsTr("发现新版本 v") + Updater.latestVersion
                    color: root.textColor
                    font.pixelSize: Theme.typeBody
                    font.weight: Font.Medium
                }

                Item {
                    width: 1
                    height: !Updater.checking && !Updater.restarting && Updater.available
                        && !Updater.downloading ? 8 : 0
                }

                Item {
                    width: parent.width
                    height: visible ? Math.min(notesText.height, 168) : 0
                    visible: !Updater.checking && !Updater.restarting && Updater.available
                        && !Updater.downloading && Updater.notes !== ""

                    Flickable {
                        id: notesArea
                        anchors.fill: parent
                        clip: true
                        contentWidth: width
                        contentHeight: notesText.height
                        boundsBehavior: Flickable.StopAtBounds

                        Text {
                            id: notesText
                            width: notesArea.width
                            text: Updater.notes
                            color: root.mutedColor
                            font.pixelSize: Theme.typeMicro
                            lineHeight: Theme.leadingTight
                            wrapMode: Text.Wrap
                            textFormat: Text.PlainText
                        }
                    }

                    ScrollBar {
                        target: notesArea.visible ? notesArea : null
                        anchors.right: parent.right
                        anchors.rightMargin: 2
                        y: 0
                    }
                }

                Item {
                    width: 1
                    height: Updater.downloading ? 14 : 0
                }

                Text {
                    width: parent.width
                    visible: Updater.downloading
                    text: qsTr("正在下载并校验更新… ") + Updater.installProgress + "%"
                    color: root.textColor
                    font.pixelSize: Theme.typeCaption
                }

                Item {
                    width: 1
                    height: Updater.downloading ? 8 : 0
                }

                Rectangle {
                    width: parent.width
                    height: 4
                    radius: Theme.radiusSm
                    visible: Updater.downloading
                    color: Theme.hover

                    Rectangle {
                        width: parent.width * Math.max(0, Math.min(100, Updater.installProgress)) / 100
                        height: parent.height
                        radius: Theme.radiusSm
                        color: root.accent
                    }
                }

                Item {
                    width: 1
                    height: !Updater.checking && !Updater.available && !Updater.downloading
                        && !Updater.restarting && Updater.error === "" && Updater.checked ? 8 : 0
                }

                Text {
                    width: parent.width
                    visible: !Updater.checking && !Updater.available && !Updater.downloading
                        && !Updater.restarting && Updater.error === "" && Updater.checked
                    text: qsTr("已是最新版本")
                    color: root.mutedColor
                    font.pixelSize: Theme.typeCaption
                }

                Item {
                    width: 1
                    height: Updater.error !== "" ? 10 : 0
                }

                Text {
                    width: parent.width
                    visible: Updater.error !== ""
                    text: Localize.message(Updater.error)
                    color: root.dangerColor
                    font.pixelSize: Theme.typeMicro
                    wrapMode: Text.Wrap
                }
            }

            Row {
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                spacing: 8

                M3Button {
                    size: "lg"
                    variant: "quiet"
                    enabled: !Updater.restarting
                    label: qsTr("关闭")
                    onClicked: root.dismiss()
                }

                M3Button {
                    size: "lg"
                    variant: "quiet"
                    visible: !Updater.downloading && !Updater.restarting
                    enabled: !root.busy
                    label: qsTr("重新检查")
                    onClicked: root.checkNow()
                }

                M3Button {
                    size: "lg"
                    variant: "primary"
                    visible: Updater.available && !Updater.restarting
                    enabled: !Updater.downloading && !Updater.restarting
                    label: Updater.downloading ? qsTr("下载中…") : qsTr("下载并安装")
                    onClicked: Updater.downloadAndInstall()
                }
            }
        }
    }
}
