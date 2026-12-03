pragma ComponentBehavior: Bound
import QtQuick
import QtQml.Models
import dae 1.0
import "DialogFocus.js" as DialogFocus

// "移动到": pick a destination folder, then hand the selection to the same
// transfer queue a paste uses.
//
// The folder list wraps a `DirectoryListModel` in `SortFilterProxyModel` +
// `ValueFilter` so only directory rows enter `folderList` without creating
// collapsed delegates for files. That keeps one reader for local and network
// paths and one scroll behaviour; the dialog only adds the destination field
// and the confirm step.
FocusScope {
    id: root

    property bool dark: true
    property color accent: Theme.accent

    /// The paths being moved.
    property list<string> paths: []
    /// The folder the list is showing.
    property string current: ""
    /// The folder the user picked, empty when they typed nothing else.
    property string picked: ""
    /// Why the typed destination cannot be used, shown under the path field.
    property string pathError: ""
    /// The directory the menu was opened in, shown as one-click target.
    property string origin: ""
    /// When set, the picker belongs to "extract to": the confirm hands this
    /// archive to `extractArchive` instead of the transfer queue. Empty means
    /// the normal move dialog.
    property string extractSource: ""

    /// The dialog borrows its folder picker for two verbs. Everything that
    /// names the action (title, count line, confirm button) reads this, so a
    /// new caller cannot end up with a "move" label on an extraction.
    readonly property bool extractMode: extractSource !== ""

    readonly property string actionTitle: root.extractMode
        ? qsTr("解压到新文件夹") : qsTr("移动到")
    readonly property string actionDetail: root.extractMode
        ? qsTr("将压缩包解压到下面的文件夹。")
        : root.paths.length + qsTr(" 项将移动到下面的文件夹。")
    readonly property string confirmLabel: root.extractMode
        ? qsTr("解压") : qsTr("移动")

    readonly property color textColor: Theme.ink
    readonly property color mutedColor: Theme.inkSecondary
    readonly property color fieldColor: Theme.field
    readonly property color hairline: Theme.hairline

    signal closed()

    visible: false
    z: 1007
    focus: visible

    Accessible.role: Accessible.Dialog
    Accessible.name: root.actionTitle

    function open(destination: string, moving: list<string>): void {
        root.extractSource = ""
        root.paths = moving
        root.present(destination)
    }

    /// "解压到新文件夹…": the archive replaces the moved paths as the
    /// subject, and the picked folder is handed to `extractArchive`.
    function openExtract(destination: string, source: string): void {
        root.extractSource = source
        root.paths = []
        root.present(destination)
    }

    function present(destination: string): void {
        root.origin = destination
        root.picked = ""
        root.pathError = ""
        root.browse(destination)
        root.visible = true
        root.forceActiveFocus()
        Qt.callLater(function () {
            if (root.visible)
                pathInput.forceActiveFocus()
        })
    }

    function close(): void {
        root.visible = false
        root.closed()
    }

    function browse(path: string): void {
        const clean = root.normalize(path)
        if (clean === "")
            return
        root.pathError = ""
        root.current = clean
        root.picked = clean
        pathInput.text = clean
        browser.load(clean)
    }

    function normalize(path: string): string {
        let next = (path || "").trim()
        if (next === "")
            return ""
        // Keep the separator after a drive letter / root: "C:" alone is the
        // drive's working directory, not its root.
        while (next.length > 1 && /[\\/]$/.test(next)
               && !/^[A-Za-z]:[\\/]$/.test(next))
            next = next.substring(0, next.length - 1)
        return next
    }

    function parentOf(path: string): string {
        if (/^[A-Za-z]:[\\/]$/.test(path))
            return path
        if (path === "/" || path === "")
            return path
        const index = Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\"))
        if (index <= 0)
            return path
        if (index === 2 && /^[A-Za-z]:/.test(path))
            return path.substring(0, 3)
        return path.substring(0, index)
    }

    function accept(): void {
        const target = root.normalize(root.picked !== "" ? root.picked : pathInput.text)
        if (target === "") {
            root.pathError = qsTr("请输入目标路径")
            pathInput.forceActiveFocus()
            return
        }
        if (!root.extractMode && !Workspace.pathIsDirectory(target)) {
            // The dialog used to close and queue the transfer anyway; the
            // engine then failed in the status center, which is not where the
            // user is looking after pressing 移动.
            root.pathError = qsTr("目标文件夹不存在")
            pathInput.forceActiveFocus()
            return
        }
        if (root.extractSource !== "") {
            // A destination equal to the archive's own folder is a valid
            // "extract into this folder"; the move verb's no-op guard does
            // not apply to extraction.
            Workspace.extractArchive(root.extractSource, target, "")
            root.close()
            return
        }
        if (target === root.origin || root.paths.length === 0) {
            root.close()
            return
        }
        Workspace.transferEntries(root.paths, target, true)
        root.close()
    }

    Keys.onEscapePressed: root.close()
    Keys.onTabPressed: function (event) {
        event.accepted = DialogFocus.cycle(root, true)
    }
    Keys.onBacktabPressed: function (event) {
        event.accepted = DialogFocus.cycle(root, false)
    }

    DirectoryListModel {
        id: browser
    }

    SortFilterProxyModel {
        id: dirModel
        model: browser
        filters: [
            ValueFilter {
                roleName: "isDir"
                value: true
            }
        ]
    }

    Rectangle {
        anchors.fill: parent
        color: Theme.scrim

        MouseArea {
            anchors.fill: parent
            acceptedButtons: Qt.AllButtons
            onClicked: root.close()
        }
    }

    /// The plate's hard shadow, declared before the plate so it paints
    /// behind it (see `Shadow.qml`).
    Shadow {
        target: dialogPanel
    }

    Rectangle {
        id: dialogPanel
        anchors.centerIn: parent
        width: Math.min(520, root.width - 40)
        height: Math.min(480, root.height - 48)
        radius: Theme.radiusXl
        color: "transparent"

        Glass { radius: Theme.radiusXl }
        border.width: 1
        border.color: Theme.overlayLine

        MouseArea {
            anchors.fill: parent
            acceptedButtons: Qt.AllButtons
            onWheel: function (wheel) { wheel.accepted = true }
        }

        Column {
            id: layout
            anchors.fill: parent
            anchors.margins: 18
            spacing: 0

            DialogHeader {
                width: parent.width
                title: root.actionTitle
                subtitle: root.actionDetail
                onCloseRequested: root.close()
            }

            Item { width: 1; height: 12 }

            Row {
                width: parent.width
                height: Theme.controlLg
                spacing: 8

                Rectangle {
                    width: 26
                    height: Theme.controlMd
                    radius: Theme.radiusSm
                    color: upMouse.containsMouse
                        ? Theme.hover : "transparent"
                    border.width: 1
                    border.color: root.hairline

                    Text {
                        anchors.centerIn: parent
                        text: "\u2191"
                        color: root.textColor
                        font.pixelSize: Theme.typeBody
                    }

                    MouseArea {
                        id: upMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        onClicked: root.browse(root.parentOf(root.current))

                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("上一级")
                    }
                }

                Rectangle {
                    width: parent.width - 26 - 8
                    height: Theme.controlMd
                    radius: Theme.radiusSm
                    color: root.fieldColor
                    border.width: pathInput.activeFocus ? 1.5 : 1
                    border.color: pathInput.activeFocus
                        ? Theme.accent
                        : root.hairline

                    TextInput {
                        id: pathInput
                        anchors.fill: parent
                        anchors.leftMargin: 9
                        anchors.rightMargin: 9
                        verticalAlignment: TextInput.AlignVCenter
                        color: root.textColor
                        selectionColor: root.accent
                        selectedTextColor: Theme.inkOnAccent
                        font.pixelSize: Theme.typeCaption
                        selectByMouse: true
                        clip: true

                        Accessible.role: Accessible.EditableText
                        Accessible.name: qsTr("目标路径")

                        // `browse()` seeds `picked` with the current folder.
                        // A typed path must win over that seed, or the dialog
                        // would ignore every destination the user types.
                        onTextEdited: {
                            root.picked = ""
                            root.pathError = ""
                        }

                        onAccepted: root.browse(text)
                    }
                }
            }

            Item { width: 1; height: root.pathError !== "" ? 6 : 8 }

            Text {
                width: parent.width
                height: root.pathError !== "" ? 16 : 0
                visible: root.pathError !== ""
                text: root.pathError
                color: Theme.danger
                font.pixelSize: Theme.typeMicro
                wrapMode: Text.Wrap
                Accessible.role: Accessible.StaticText
                Accessible.name: text
                Accessible.ignored: !visible
            }

            Item { width: 1; height: 4 }

            Row {
                width: parent.width
                height: Theme.controlSm
                spacing: 8

                QuickButton {
                    label: qsTr("主目录")
                    path: Workspace.homeDirectory
                }

                QuickButton {
                    label: qsTr("当前文件夹")
                    path: root.origin
                }
            }

            Item { width: 1; height: 10 }

            Rectangle {
                width: parent.width
                height: Math.max(120, layout.height - y - 46)
                radius: Theme.radiusSm
                color: root.fieldColor
                border.width: 1
                border.color: root.hairline
                clip: true

                Text {
                    anchors.centerIn: parent
                    visible: !browser.finished
                    text: qsTr("读取中…")
                    color: root.mutedColor
                    font.pixelSize: Theme.typeCaption
                    textFormat: Text.PlainText
                }

                ListView {
                    id: folderList
                    anchors.fill: parent
                    anchors.margins: 4
                    model: dirModel
                    clip: true
                    reuseItems: true
                    cacheBuffer: 400
                    spacing: 1
                    boundsBehavior: Flickable.StopAtBounds

                    delegate: Item {
                        id: folderRow
                        required property string fileName
                        required property string filePath

                        width: folderList.width
                        height: 26

                        Rectangle {
                            anchors.fill: parent
                            radius: Theme.radiusSm
                            color: root.picked === folderRow.filePath
                                ? Theme.selection
                                : (folderMouse.containsMouse
                                    ? Theme.hover
                                    : "transparent")
                        }

                        Text {
                            anchors.left: parent.left
                            anchors.leftMargin: 10
                            anchors.right: parent.right
                            anchors.rightMargin: 10
                            anchors.verticalCenter: parent.verticalCenter
                            text: folderRow.fileName
                            color: root.textColor
                            font.pixelSize: Theme.typeCaption
                            textFormat: Text.PlainText
                            elide: Text.ElideRight
                        }

                        MouseArea {
                            id: folderMouse
                            Accessible.role: Accessible.ListItem
                            Accessible.name: folderRow.fileName
                            anchors.fill: parent
                            hoverEnabled: true
                            acceptedButtons: Qt.LeftButton
                            onClicked: {
                                root.picked = folderRow.filePath
                                pathInput.text = folderRow.filePath
                            }
                            onDoubleClicked: root.browse(folderRow.filePath)
                        }
                    }
                }
            }

            Item { width: 1; height: 10 }

            Row {
                width: parent.width
                height: Theme.controlLg
                spacing: 8

                Item {
                    width: Math.max(0, parent.width - 76 - 84 - 16)
                    height: 1
                }

                Rectangle {
                    width: 76
                    height: Theme.controlMd
                    anchors.verticalCenter: parent.verticalCenter
                    radius: Theme.radiusSm
                    color: cancelMouse.containsMouse
                        ? Theme.hover : "transparent"
                    border.width: 1
                    border.color: root.hairline

                    Text {
                        anchors.centerIn: parent
                        text: qsTr("取消")
                        color: Theme.inkSecondary
                        font.pixelSize: Theme.typeCaption
                    }

                    MouseArea {
                        id: cancelMouse
                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("取消")
                        anchors.fill: parent
                        hoverEnabled: true
                        onClicked: root.close()
                    }
                }

                Rectangle {
                    width: 84
                    height: Theme.controlMd
                    anchors.verticalCenter: parent.verticalCenter
                    radius: Theme.radiusSm
                    color: moveMouse.containsMouse ? Theme.accentHover : Theme.accent

                    Text {
                        anchors.centerIn: parent
                        text: root.confirmLabel
                        color: Theme.inkOnAccent
                        font.pixelSize: Theme.typeCaption
                    }

                    MouseArea {
                        id: moveMouse
                        Accessible.role: Accessible.Button
                        Accessible.name: root.confirmLabel
                        anchors.fill: parent
                        hoverEnabled: true
                        onClicked: root.accept()
                    }
                }
            }
        }
    }

    component QuickButton: Rectangle {
        id: quick

        property string label: ""
        property string path: ""

        width: quickLabel.width + 20
        height: Theme.controlSm
        radius: Theme.radiusSm
        color: quickMouse.containsMouse
            ? Theme.hover : "transparent"
        border.width: 1
        border.color: root.hairline
        opacity: quick.path !== "" ? 1 : 0

        Text {
            id: quickLabel
            anchors.centerIn: parent
            text: quick.label
            color: root.textColor
            font.pixelSize: Theme.typeMicro
        }

        MouseArea {
            id: quickMouse
            anchors.fill: parent
            hoverEnabled: true
            onClicked: root.browse(quick.path)
        }
    }
}
