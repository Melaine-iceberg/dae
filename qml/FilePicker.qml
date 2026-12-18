pragma ComponentBehavior: Bound
import QtQuick
import QtQml.Models
import dae 1.0
import "Localize.js" as Localize

// The Linux file/folder picker. Windows keeps the native dialogs: Explorer is
// part of the shell there, and its places and namespace are worth having.
// Linux has no required system picker (Qt falls back to an unthemed widget
// dialog when no portal is running), so this page browses with the same
// `DirectoryListModel` the shell uses and stays inside dae's own modal stack.
//
// One component covers the three verbs the shell asks for (open a file, save a
// file, choose a folder) so a call site picks options and receives a native
// path back; `FileDialog` remains the Windows implementation in the hosts.
FocusScope {
    id: root

    property bool dark: true
    property color accent: Theme.accent
    property string title: ""
    /// "open" selects one file, "save" names a file in the current folder,
    /// "folder" selects a directory.
    property string mode: "open"
    /// Qt FileDialog-style patterns: "Images (*.png *.jpg)". Empty shows every
    /// file. Directories are always listed so the user can navigate.
    property var nameFilters: []
    property string defaultSuffix: ""
    property string startFolder: ""
    /// Hidden rows are opt-in, as in the system dialogs.
    property bool showHidden: false

    property string current: ""
    property string selectedPath: ""
    property string errorText: ""
    property bool overwriteArmed: false
    /// Set by `pick()`; cleared before it is invoked so a cancel or a second
    /// pick cannot deliver the previous request's answer.
    property var acceptCallback: null

    readonly property var extensions: root.parseExtensions(root.nameFilters)
    readonly property bool saving: root.mode === "save"
    readonly property bool folderMode: root.mode === "folder"
    readonly property string confirmLabel: root.overwriteArmed
        ? qsTr("覆盖")
        : (root.saving ? qsTr("保存") : qsTr("选择"))

    readonly property color textColor: Theme.ink
    readonly property color mutedColor: Theme.inkSecondary
    readonly property color fieldColor: Theme.field
    readonly property color hairline: Theme.hairline

    signal closed()

    visible: false
    z: 1008
    focus: visible

    Accessible.role: Accessible.Dialog
    Accessible.name: root.title

    /// The entry point. `onAccepted` runs only for a confirmed choice; a
    /// canceled or replaced pick never calls it.
    function pick(options: var, onAccepted: var): void {
        const opts = options || {}
        root.title = String(opts.title || "")
        root.mode = opts.mode === "save" || opts.mode === "folder" ? String(opts.mode) : "open"
        root.nameFilters = opts.nameFilters || []
        root.defaultSuffix = String(opts.defaultSuffix || "")
        root.startFolder = String(opts.startFolder || "")
        root.acceptCallback = typeof onAccepted === "function" ? onAccepted : null
        root.showHidden = false
        root.present()
    }

    function present(): void {
        root.errorText = ""
        root.overwriteArmed = false
        root.selectedPath = ""
        fileNameInput.text = ""
        root.visible = true
        root.browse(root.initialFolder())
        modalFrame.activateModal()
        Qt.callLater(function () {
            if (!root.visible)
                return
            modalFrame.activateModal()
            if (root.saving)
                fileNameInput.forceActiveFocus()
            else
                pathInput.forceActiveFocus()
        })
    }

    function close(): void {
        if (!root.visible)
            return
        root.visible = false
        root.acceptCallback = null
        fileNameInput.text = ""
        root.closed()
    }

    function dismiss(): void {
        root.close()
    }

    function finish(path: string): void {
        const callback = root.acceptCallback
        root.acceptCallback = null
        root.close()
        if (callback !== null)
            callback(path)
    }

    function initialFolder(): string {
        if (root.startFolder !== "") {
            const start = root.expand(root.startFolder)
            if (start !== "" && Workspace.pathIsDirectory(start))
                return start
        }
        const home = root.normalize(String(Workspace.homeDirectory || ""))
        if (home !== "" && Workspace.pathIsDirectory(home))
            return home
        return "/"
    }

    /// Expands a leading `~` (the system dialogs do it; a typed path in dae
    /// should too) and drops trailing separators so `browse("/a/")` and a
    /// selected row at `/a` name the same directory.
    function expand(path: string): string {
        let text = String(path || "").trim()
        if (text === "~" || text.indexOf("~/") === 0) {
            const home = String(Workspace.homeDirectory || "").replace(/[\\/]+$/, "")
            if (home !== "")
                text = home + text.substring(1)
        }
        return root.normalize(text)
    }

    function normalize(path: string): string {
        let next = String(path || "").trim()
        while (next.length > 1 && /[\\/]$/.test(next)
               && !/^[A-Za-z]:[\\/]$/.test(next))
            next = next.substring(0, next.length - 1)
        return next
    }

    function parentOf(path: string): string {
        if (path === "/" || path === "")
            return path
        const index = Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\"))
        if (index <= 0)
            return "/"
        if (index === 2 && /^[A-Za-z]:/.test(path))
            return path.substring(0, 3)
        return path.substring(0, index)
    }

    function joinPath(directory: string, name: string): string {
        return root.normalize(directory) + "/" + name
    }

    /// Pulls the extensions out of the same `Name (*.ext *.ext2)` syntax the
    /// native dialogs take, so call sites keep one filter string per verb.
    /// A filter with no `*.` token (for example `All (*)`) leaves this empty.
    function parseExtensions(filters: var): var {
        const result = []
        const list = filters || []
        for (let index = 0; index < list.length; index += 1) {
            const match = String(list[index]).match(/\(([^)]*)\)/)
            if (!match)
                continue
            const tokens = match[1].split(/\s+/)
            for (let token = 0; token < tokens.length; token += 1) {
                if (tokens[token].indexOf("*.") !== 0)
                    continue
                const extension = tokens[token].substring(2).toLowerCase()
                if (extension !== "" && result.indexOf(extension) < 0)
                    result.push(extension)
            }
        }
        return result
    }

    function browse(path: string): void {
        const target = root.expand(path)
        if (target === "")
            return
        if (!Workspace.pathIsDirectory(target)) {
            root.errorText = qsTr("文件夹不存在")
            return
        }
        root.errorText = ""
        root.overwriteArmed = false
        root.current = target
        root.selectedPath = root.folderMode ? target : ""
        pathInput.text = target
        // Clear the cursor before the model resets: a same-family row at the
        // old index would otherwise become current in the new folder and
        // `onCurrentItemChanged` would select it behind the user's back.
        fileList.currentIndex = -1
        browser.load(target)
    }

    /// Enter in the path field. A folder navigates; a file path under the
    /// current folder picks that file in "open" mode (pasted paths are how
    /// people use a path field).
    function submitPath(): void {
        const target = root.expand(pathInput.text)
        if (target === "")
            return
        if (Workspace.pathIsDirectory(target)) {
            root.browse(target)
            return
        }
        if (root.mode === "open" && root.current !== ""
                && target.indexOf(root.current + "/") === 0) {
            const row = browser.indexOfPath(target)
            if (row >= 0 && !browser.isDirectoryAt(row)) {
                root.selectedPath = target
                root.accept()
                return
            }
        }
        root.errorText = qsTr("文件夹不存在")
    }

    function selectPath(path: string): void {
        root.selectedPath = path
        root.overwriteArmed = false
        root.errorText = ""
    }

    function withSuffix(name: string): string {
        if (root.defaultSuffix === "")
            return name
        // A dot in the name means the user chose their own extension, or a
        // dotfile that already carries the suffix.
        if (name.lastIndexOf(".") >= 0)
            return name
        return name + "." + root.defaultSuffix
    }

    function accept(): void {
        if (root.folderMode) {
            const target = root.selectedPath !== "" ? root.selectedPath : root.current
            if (target !== "" && Workspace.pathIsDirectory(target)) {
                root.finish(target)
            } else {
                root.errorText = qsTr("请选择文件夹")
            }
            return
        }
        if (!browser.finished) {
            root.errorText = qsTr("正在读取文件夹…")
            return
        }
        if (root.mode === "open") {
            if (root.selectedPath === "") {
                root.errorText = qsTr("请选择一个文件")
                return
            }
            if (Workspace.pathIsDirectory(root.selectedPath)) {
                root.browse(root.selectedPath)
                return
            }
            root.finish(root.selectedPath)
            return
        }
        // Save mode: the target is the current folder plus the typed name.
        const typed = String(fileNameInput.text || "").trim()
        if (typed === "") {
            root.errorText = qsTr("请输入文件名")
            fileNameInput.forceActiveFocus()
            return
        }
        if (typed === "." || typed === ".." || typed.indexOf("/") >= 0
                || typed.indexOf("\\") >= 0) {
            root.errorText = qsTr("文件名无效")
            fileNameInput.forceActiveFocus()
            return
        }
        const name = root.withSuffix(typed)
        const target = root.joinPath(root.current, name)
        const row = browser.indexOfPath(target)
        if (row >= 0) {
            if (browser.isDirectoryAt(row)) {
                root.errorText = qsTr("已存在同名文件夹")
                return
            }
            // The system dialog asks once; the second click is that answer.
            if (!root.overwriteArmed) {
                root.overwriteArmed = true
                root.errorText = qsTr("“%1”已存在，再次点击“覆盖”替换它").arg(name)
                return
            }
        }
        root.finish(target)
    }

    /// Arrow keys move the list's current item; selection follows it. Reads
    /// the delegate's required properties, which are not declared on Item.
    function syncCurrentRow(): void {
        const item = fileList.currentItem
        if (item === null)
            return
        // qmllint disable missing-property
        const path = String(item.filePath || "")
        const name = String(item.fileName || "")
        const isDirectory = Boolean(item.isDir)
        // qmllint enable missing-property
        if (path === "" || path === root.selectedPath)
            return
        root.selectPath(path)
        if (!isDirectory && root.saving)
            fileNameInput.text = name
    }

    DirectoryListModel {
        id: browser
    }

    SortFilterProxyModel {
        id: visibleModel
        sourceModel: browser
        filters: [
            FunctionFilter {
                function filter(fileName: string, isDir: bool, hidden: bool,
                                extension: string): bool {
                    if (!root.showHidden && hidden)
                        return false
                    if (root.folderMode)
                        return isDir
                    if (isDir)
                        return true
                    if (root.extensions.length === 0)
                        return true
                    return root.extensions.indexOf(String(extension).toLowerCase()) >= 0
                }
            }
        ]
    }

    onModeChanged: visibleModel.invalidate()
    onNameFiltersChanged: visibleModel.invalidate()
    onShowHiddenChanged: visibleModel.invalidate()

    ModalOverlay {
        id: modalFrame
        anchors.fill: parent
        active: root.visible
        dark: root.dark
        accessibleTitle: root.title
        panelWidth: Math.min(580, root.width - 40)
        panelHeight: Math.min(520, root.height - 48)
        radius: Theme.radiusXl

        onScrimCanceled: root.dismiss()
        onEscapePressed: root.dismiss()

        Item {
            anchors.fill: parent
            anchors.margins: 18

            DialogHeader {
                id: header
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: parent.top
                title: root.title
                subtitle: root.current
                onCloseRequested: root.dismiss()
            }

            Item { width: 1; height: 12 }
            Row {
                id: pathRow
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: header.bottom
                anchors.topMargin: 12
                height: Theme.controlLg
                spacing: 8

                Rectangle {
                    width: 26
                    height: Theme.controlMd
                    anchors.verticalCenter: parent.verticalCenter
                    radius: Theme.radiusSm
                    color: upMouse.containsMouse ? Theme.hover : "transparent"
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
                    anchors.verticalCenter: parent.verticalCenter
                    radius: Theme.radiusSm
                    color: root.fieldColor
                    border.width: pathInput.activeFocus ? 1.5 : 1
                    border.color: pathInput.activeFocus
                        ? root.accent
                        : root.hairline

                    TextInput {
                        id: pathInput
                        objectName: "filePickerPath"
                        anchors.fill: parent
                        anchors.leftMargin: 9
                        anchors.rightMargin: 9
                        verticalAlignment: TextInput.AlignVCenter
                        color: root.textColor
                        selectionColor: root.accent
                        selectedTextColor: Theme.inkOnAccent
                        font.pixelSize: Theme.typeCaption
                        selectByMouse: true
                        activeFocusOnTab: true
                        clip: true

                        Accessible.role: Accessible.EditableText
                        Accessible.name: qsTr("当前文件夹")

                        onTextEdited: root.errorText = ""
                        onAccepted: root.submitPath()
                    }
                }
            }

            Text {
                id: errorLabel
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: pathRow.bottom
                anchors.topMargin: root.errorText !== "" ? 6 : 0
                height: root.errorText !== "" ? 30 : 0
                visible: root.errorText !== ""
                text: root.errorText
                color: root.overwriteArmed ? root.mutedColor : Theme.danger
                font.pixelSize: Theme.typeMicro
                wrapMode: Text.Wrap
                maximumLineCount: 2
                elide: Text.ElideRight
                Accessible.role: Accessible.StaticText
                Accessible.name: text
                Accessible.ignored: !visible
            }

            Row {
                id: quickRow
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: errorLabel.bottom
                anchors.topMargin: 8
                height: Theme.controlSm
                spacing: 8

                PickerButton {
                    label: qsTr("主目录")
                    onClicked: {
                        const home = root.normalize(String(Workspace.homeDirectory || ""))
                        if (home !== "")
                            root.browse(home)
                    }
                }

                PickerButton {
                    label: qsTr("根目录")
                    onClicked: root.browse("/")
                }

                Item { width: 1; height: 1 }

                PickerButton {
                    label: qsTr("隐藏文件")
                    active: root.showHidden
                    onClicked: root.showHidden = !root.showHidden
                }
            }

            Rectangle {
                id: listFrame
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: quickRow.bottom
                anchors.topMargin: 10
                anchors.bottom: filenameRow.top
                anchors.bottomMargin: 10
                radius: Theme.radiusSm
                color: root.fieldColor
                border.width: 1
                border.color: root.hairline
                clip: true

                ListView {
                    id: fileList
                    objectName: "filePickerList"
                    anchors.fill: parent
                    anchors.margins: 4
                    model: visibleModel
                    clip: true
                    reuseItems: true
                    cacheBuffer: 400
                    spacing: 1
                    boundsBehavior: Flickable.StopAtBounds
                    activeFocusOnTab: true
                    keyNavigationEnabled: true
                    onCurrentItemChanged: root.syncCurrentRow()

                    delegate: Item {
                        id: row
                        required property string fileName
                        required property string filePath
                        required property bool isDir
                        required property string category
                        required property int index

                        width: fileList.width
                        height: 28

                        Rectangle {
                            anchors.fill: parent
                            radius: Theme.radiusSm
                            color: root.selectedPath === row.filePath
                                ? Theme.selection
                                : (rowMouse.containsMouse ? Theme.hover : "transparent")
                        }

                        FileIcon {
                            x: 10
                            anchors.verticalCenter: parent.verticalCenter
                            width: 16
                            height: 16
                            edge: 16
                            category: row.category
                            path: row.filePath
                        }

                        Text {
                            anchors.left: parent.left
                            anchors.leftMargin: 34
                            anchors.right: parent.right
                            anchors.rightMargin: 10
                            anchors.verticalCenter: parent.verticalCenter
                            text: row.fileName
                            color: root.textColor
                            font.pixelSize: Theme.typeCaption
                            textFormat: Text.PlainText
                            elide: Text.ElideRight
                        }

                        MouseArea {
                            id: rowMouse
                            anchors.fill: parent
                            hoverEnabled: true
                            acceptedButtons: Qt.LeftButton

                            Accessible.role: Accessible.ListItem
                            Accessible.name: row.fileName

                            onClicked: {
                                root.selectPath(row.filePath)
                                fileList.currentIndex = row.index
                                if (!row.isDir && root.saving)
                                    fileNameInput.text = row.fileName
                            }
                            onDoubleClicked: {
                                if (row.isDir) {
                                    root.browse(row.filePath)
                                } else {
                                    root.selectPath(row.filePath)
                                    if (root.saving)
                                        fileNameInput.text = row.fileName
                                    root.accept()
                                }
                            }
                        }
                    }
                }

                Text {
                    anchors.centerIn: parent
                    width: parent.width - 32
                    horizontalAlignment: Text.AlignHCenter
                    wrapMode: Text.WordWrap
                    visible: fileList.count === 0
                    text: {
                        if (!browser.finished)
                            return qsTr("读取中…")
                        if (browser.loaded === 0)
                            return browser.status !== ""
                                && !/^\d+ items?$/.test(browser.status)
                                ? Localize.message(browser.status)
                                : qsTr("这个文件夹是空的")
                        return qsTr("没有匹配的项目")
                    }
                    color: root.mutedColor
                    font.pixelSize: Theme.typeCaption
                }
            }

            Row {
                id: filenameRow
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.bottom: buttonRow.top
                anchors.bottomMargin: 10
                visible: root.saving
                height: root.saving ? Theme.controlLg : 0
                spacing: 8

                Text {
                    width: 52
                    anchors.verticalCenter: parent.verticalCenter
                    text: qsTr("文件名")
                    color: root.mutedColor
                    font.pixelSize: Theme.typeCaption
                }

                Rectangle {
                    width: parent.width - 52 - 8
                    height: Theme.controlMd
                    anchors.verticalCenter: parent.verticalCenter
                    radius: Theme.radiusSm
                    color: root.fieldColor
                    border.width: fileNameInput.activeFocus ? 1.5 : 1
                    border.color: fileNameInput.activeFocus
                        ? root.accent
                        : root.hairline

                    Text {
                        anchors.left: parent.left
                        anchors.leftMargin: 9
                        anchors.verticalCenter: parent.verticalCenter
                        visible: fileNameInput.text === ""
                        text: qsTr("文件名")
                        color: Theme.inkTertiary
                        font.pixelSize: Theme.typeCaption
                    }

                    TextInput {
                        id: fileNameInput
                        objectName: "filePickerName"
                        anchors.fill: parent
                        anchors.leftMargin: 9
                        anchors.rightMargin: 9
                        verticalAlignment: TextInput.AlignVCenter
                        color: root.textColor
                        selectionColor: root.accent
                        selectedTextColor: Theme.inkOnAccent
                        font.pixelSize: Theme.typeCaption
                        selectByMouse: true
                        activeFocusOnTab: true
                        clip: true

                        Accessible.role: Accessible.EditableText
                        Accessible.name: qsTr("文件名")

                        onTextEdited: {
                            root.overwriteArmed = false
                            root.errorText = ""
                        }
                        onAccepted: root.accept()
                    }
                }
            }

            Row {
                id: buttonRow
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                height: Theme.controlLg
                spacing: 8

                ActionButton {
                    label: qsTr("取消")
                    onClicked: root.dismiss()
                }

                ActionButton {
                    label: root.confirmLabel
                    primary: true
                    onClicked: root.accept()
                }
            }
        }
    }

    component PickerButton: Rectangle {
        id: button

        property string label: ""
        property bool active: false
        signal clicked()

        width: buttonLabel.width + 20
        height: Theme.controlSm
        radius: Theme.radiusSm
        color: button.active
            ? Theme.selection
            : (buttonMouse.containsMouse ? Theme.hover : "transparent")
        border.width: 1
        border.color: root.hairline

        Text {
            id: buttonLabel
            anchors.centerIn: parent
            text: button.label
            color: root.textColor
            font.pixelSize: Theme.typeMicro
        }

        MouseArea {
            id: buttonMouse
            anchors.fill: parent
            hoverEnabled: true
            onClicked: button.clicked()

            Accessible.role: Accessible.Button
            Accessible.name: button.label
            Accessible.checkable: button.active
            Accessible.checked: button.active
        }
    }

    component ActionButton: Rectangle {
        id: button

        property string label: ""
        property bool primary: false
        signal clicked()

        width: 84
        height: Theme.controlMd
        radius: Theme.radiusSm
        color: {
            if (button.primary)
                return buttonMouse.containsMouse ? Theme.accentHover : root.accent
            return buttonMouse.containsMouse ? Theme.hover : "transparent"
        }
        border.width: button.primary ? 0 : 1
        border.color: root.hairline

        Text {
            anchors.centerIn: parent
            text: button.label
            color: button.primary ? Theme.inkOnAccent : Theme.inkSecondary
            font.pixelSize: Theme.typeCaption
        }

        MouseArea {
            id: buttonMouse
            anchors.fill: parent
            hoverEnabled: true
            onClicked: button.clicked()

            Accessible.role: Accessible.Button
            Accessible.name: button.label
        }
    }
}
