pragma ComponentBehavior: Bound
import QtQuick
import QtQml.Models
import dae 1.0
import "Localize.js" as Localize

// Grouped content-search results: one header row per file, then one row per
// match. The backend has already trimmed each line and turned its character
// ranges into spans, so a delegate only paints `lineHtml`.
Item {
    id: root

    property ContentSearchModel model: null
    property color headerColor: Theme.canvas
    property int currentIndex: -1
    property bool globBarOpen: false
    property bool replaceBarOpen: false
    property string includeGlob: ""
    property string excludeGlob: ""
    property var replaceFiles: []
    property var excludedReplacePaths: ({})

    readonly property color contentColor: Theme.content
    readonly property color textColor: Theme.ink
    readonly property color mutedColor: Theme.inkSecondary
    readonly property color hairline: Theme.hairline
    readonly property real controlsHeight: (root.globBarOpen ? 40 : 0)
        + (root.replaceBarOpen ? 42 : 0)
    readonly property var selectedReplacePaths: {
        const out = []
        for (let i = 0; i < root.replaceFiles.length; i += 1) {
            const p = root.replaceFiles[i].path
            if (!root.excludedReplacePaths[p])
                out.push(p)
        }
        return out
    }
    readonly property bool replacePreviewShown: root.replaceBarOpen && root.replaceFiles.length > 0

    signal previewRequested(string path)
    signal includeGlobEdited(string value)
    signal excludeGlobEdited(string value)
    signal replaceAppliedNotice(int filesUpdated, int replacements, string error)

    function syncReplacePreview(): void {
        root.excludedReplacePaths = ({})
        if (root.model === null || !root.model.replacePreviewJson) {
            root.replaceFiles = []
            return
        }
        try {
            const parsed = JSON.parse(root.model.replacePreviewJson)
            root.replaceFiles = Array.isArray(parsed.files) ? parsed.files : []
        } catch (err) {
            root.replaceFiles = []
        }
    }

    function toggleReplaceFile(path: string): void {
        const next = Object.assign({}, root.excludedReplacePaths)
        if (next[path])
            delete next[path]
        else
            next[path] = true
        root.excludedReplacePaths = next
    }

    onModelChanged: root.syncReplacePreview()

    Connections {
        target: root.model
        function onReplacePreviewJsonChanged(): void { root.syncReplacePreview() }
        function onReplaceApplied(filesUpdated: int, replacements: int, error: string): void {
            root.replaceAppliedNotice(filesUpdated, replacements, error)
        }
    }

    function openCurrent() {
        if (model === null || currentIndex < 0)
            return
        const path = model.pathAt(currentIndex)
        if (path !== "")
            Workspace.openPath(path)
    }

    function takeFocus() {
        list.forceActiveFocus()
    }

    Rectangle {
        anchors.fill: parent
        color: root.contentColor
    }

    Column {
        id: topBars
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top

        // Optional custom include / exclude glob bar
        Rectangle {
            width: parent.width
            height: root.globBarOpen ? 40 : 0
            visible: root.globBarOpen
            color: Theme.chrome
            clip: true

            Row {
                anchors.left: parent.left
                anchors.leftMargin: 12
                anchors.right: parent.right
                anchors.rightMargin: 12
                anchors.verticalCenter: parent.verticalCenter
                spacing: 8

                Text {
                    anchors.verticalCenter: parent.verticalCenter
                    text: qsTr("包含")
                    color: root.mutedColor
                    font.pixelSize: Theme.typeMicro
                }

                M3TextField {
                    id: includeField
                    width: Math.max(110, Math.min(240, (parent.width - 140) * 0.5))
                    fieldHeight: Theme.controlSm
                    mono: true
                    text: root.includeGlob
                    placeholder: qsTr("如 *.rs, src/**/*.ts")
                    accessibleName: qsTr("包含通配符")
                    onEdited: root.includeGlobEdited(includeField.text)
                }

                Text {
                    anchors.verticalCenter: parent.verticalCenter
                    text: qsTr("排除")
                    color: root.mutedColor
                    font.pixelSize: Theme.typeMicro
                }

                M3TextField {
                    id: excludeField
                    width: Math.max(110, Math.min(240, (parent.width - 140) * 0.5))
                    fieldHeight: Theme.controlSm
                    mono: true
                    text: root.excludeGlob
                    placeholder: qsTr("如 *.min.js, dist")
                    accessibleName: qsTr("排除通配符")
                    onEdited: root.excludeGlobEdited(excludeField.text)
                }
            }

            Rectangle {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                height: Theme.ruleWidth(Screen.devicePixelRatio)
                color: root.hairline
            }
        }

        // Optional cross-file find & replace bar
        Rectangle {
            width: parent.width
            height: root.replaceBarOpen ? 42 : 0
            visible: root.replaceBarOpen
            color: Theme.chrome
            clip: true

            Row {
                anchors.left: parent.left
                anchors.leftMargin: 12
                anchors.right: parent.right
                anchors.rightMargin: 12
                anchors.verticalCenter: parent.verticalCenter
                spacing: 8

                Text {
                    anchors.verticalCenter: parent.verticalCenter
                    text: qsTr("替换为")
                    color: root.mutedColor
                    font.pixelSize: Theme.typeMicro
                }

                M3TextField {
                    id: replaceField
                    width: Math.max(120, Math.min(280, parent.width - 330))
                    fieldHeight: Theme.controlSm
                    mono: true
                    placeholder: qsTr("输入替换文本")
                    accessibleName: qsTr("替换文本")
                    onAccepted: {
                        if (root.model !== null)
                            root.model.previewReplace(replaceField.text)
                    }
                }

                M3Button {
                    variant: "tonal"
                    size: "sm"
                    label: qsTr("预览替换")
                    enabled: root.model !== null && !root.model.replaceBusy
                    onClicked: {
                        if (root.model !== null)
                            root.model.previewReplace(replaceField.text)
                    }
                }

                M3Button {
                    variant: "filled"
                    size: "sm"
                    label: qsTr("执行替换 (%1)").arg(root.selectedReplacePaths.length)
                    enabled: root.model !== null && !root.model.replaceBusy
                        && root.selectedReplacePaths.length > 0
                    onClicked: {
                        if (root.model !== null)
                            root.model.applyReplace(replaceField.text, root.selectedReplacePaths)
                    }
                }

                Text {
                    anchors.verticalCenter: parent.verticalCenter
                    text: root.model !== null ? Localize.message(root.model.replaceStatus) : ""
                    color: root.mutedColor
                    font.pixelSize: Theme.typeMicro
                    textFormat: Text.PlainText
                    elide: Text.ElideRight
                    width: Math.max(0, parent.width - 520)
                }
            }

            Rectangle {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                height: Theme.ruleWidth(Screen.devicePixelRatio)
                color: root.hairline
            }
        }
    }

    Rectangle {
        id: columnHeader
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: topBars.bottom
        height: Theme.controlXl
        color: root.headerColor

        Text {
            x: 16
            anchors.verticalCenter: parent.verticalCenter
            text: root.replacePreviewShown ? qsTr("替换预览") : qsTr("内容匹配")
            color: Theme.inkTertiary
            font.pixelSize: Theme.typeMicro
            font.weight: Font.Medium
            textFormat: Text.PlainText
        }

        Row {
            anchors.right: parent.right
            anchors.rightMargin: 12
            anchors.verticalCenter: parent.verticalCenter
            spacing: 8

            Text {
                anchors.verticalCenter: parent.verticalCenter
                text: root.model !== null ? Localize.message(root.model.status) : ""
                color: root.mutedColor
                font.pixelSize: Theme.typeMicro
                textFormat: Text.PlainText
            }

            M3Button {
                variant: "text"
                size: "sm"
                visible: !root.replacePreviewShown && root.model !== null
                    && root.model.truncated && !root.model.busy && root.model.maxFiles < 2000
                label: qsTr("加载更多")
                onClicked: {
                    if (root.model !== null)
                        root.model.loadMore()
                }
            }

            M3Button {
                variant: "text"
                size: "sm"
                visible: root.replacePreviewShown
                label: qsTr("返回匹配")
                onClicked: {
                    if (root.model !== null)
                        root.model.clearReplacePreview()
                }
            }
        }
    }

    // Inline replace preview list (shown after clicking "预览替换")
    ListView {
        id: replaceList
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: columnHeader.bottom
        anchors.bottom: parent.bottom
        visible: root.replacePreviewShown
        model: root.replaceFiles
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        spacing: 6

        delegate: Rectangle {
            id: previewFileCard
            required property var modelData
            readonly property bool checked: !root.excludedReplacePaths[modelData.path]

            width: replaceList.width
            height: previewCardCol.implicitHeight + 12
            color: Theme.inset

            Column {
                id: previewCardCol
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: parent.top
                anchors.margins: 8
                spacing: 4

                Row {
                    width: parent.width
                    spacing: 8

                    M3CheckBox {
                        anchors.verticalCenter: parent.verticalCenter
                        showLabel: false
                        accessibleName: qsTr("包含 %1").arg(previewFileCard.modelData.relativePath)
                        tip: qsTr("包含此文件")
                        checked: previewFileCard.checked
                        onToggled: root.toggleReplaceFile(previewFileCard.modelData.path)
                    }

                    Text {
                        anchors.verticalCenter: parent.verticalCenter
                        text: previewFileCard.modelData.relativePath
                        color: root.textColor
                        font.pixelSize: Theme.typeCaption
                        font.weight: Font.Medium
                        textFormat: Text.PlainText
                        elide: Text.ElideMiddle
                        width: Math.max(0, parent.width - 110)
                    }

                    Text {
                        anchors.verticalCenter: parent.verticalCenter
                        text: previewFileCard.modelData.matchCount + qsTr(" 处")
                        color: root.mutedColor
                        font.pixelSize: Theme.typeMicro
                        textFormat: Text.PlainText
                    }
                }

                Repeater {
                    model: previewFileCard.modelData.lines

                    delegate: Column {
                        id: diffLineCol
                        required property var modelData
                        width: previewCardCol.width
                        spacing: 1

                        Text {
                            width: parent.width
                            text: diffLineCol.modelData.lineNumber + " −  " + diffLineCol.modelData.before
                            color: Theme.danger
                            font.family: Theme.monoFamily
                            font.pixelSize: Theme.typeMicro
                            textFormat: Text.PlainText
                            elide: Text.ElideRight
                        }

                        Text {
                            width: parent.width
                            text: diffLineCol.modelData.lineNumber + " +  " + diffLineCol.modelData.after
                            color: Theme.success
                            font.family: Theme.monoFamily
                            font.pixelSize: Theme.typeMicro
                            textFormat: Text.PlainText
                            elide: Text.ElideRight
                        }
                    }
                }
            }
        }
    }

    Text {
        x: 24
        anchors.top: columnHeader.bottom
        anchors.topMargin: 24
        width: Math.min(parent.width - 48, 420)
        visible: !root.replacePreviewShown && root.model !== null && root.model.finished && root.model.loaded === 0
        text: root.model !== null && root.model.status !== ""
            ? Localize.message(root.model.status) : qsTr("没有匹配内容")
        color: Theme.inkSecondary
        font.pixelSize: Theme.typeBody
        textFormat: Text.PlainText
        wrapMode: Text.Wrap
        lineHeight: Theme.leadingBody
    }

    ListView {
        id: list
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: columnHeader.bottom
        anchors.bottom: parent.bottom
        visible: !root.replacePreviewShown
        model: root.model
        reuseItems: true
        cacheBuffer: 1200
        clip: true
        focus: true
        activeFocusOnTab: true
        boundsBehavior: Flickable.StopAtBounds
        currentIndex: -1

        Keys.onPressed: function (event) {
            if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter) {
                root.openCurrent()
                event.accepted = true
            }
        }

        delegate: DelegateChooser {
            id: resultChooser
            role: "isHeader"

            DelegateChoice {
                roleValue: true

                Item {
                    id: headerRow

                    required property int index
                    required property string fileName
                    required property string filePath
                    required property string relativePath
                    required property int matchCount

                    width: list.width
                    height: 30

                    /// A group header is a label over the hits, and the only
                    /// thing to press in it is 定位, which is its own button.
                    Accessible.role: Accessible.StaticText
                    Accessible.name: headerRow.relativePath || headerRow.fileName

                    Rectangle {
                        anchors.fill: parent
                        color: headerMouse.containsMouse ? Theme.hover : Theme.inset
                    }

                    Text {
                        x: 16
                        anchors.verticalCenter: parent.verticalCenter
                        width: Math.max(0, headerRow.width - 230)
                        text: headerRow.relativePath || headerRow.fileName
                        color: root.textColor
                        font.pixelSize: Theme.typeCaption
                        font.weight: Font.Medium
                        textFormat: Text.PlainText
                        elide: Text.ElideMiddle
                    }

                    Text {
                        anchors.right: revealButton.left
                        anchors.rightMargin: 12
                        anchors.verticalCenter: parent.verticalCenter
                        text: headerRow.matchCount + qsTr(" 处")
                        color: root.mutedColor
                        font.pixelSize: Theme.typeMicro
                        textFormat: Text.PlainText
                    }

                    Item {
                        id: revealButton
                        z: 2
                        anchors.right: parent.right
                        anchors.rightMargin: 10
                        anchors.verticalCenter: parent.verticalCenter
                        width: 34
                        height: Theme.controlXs

                        /// "定位" is drawn as text inside a strip; the strip is
                        /// the control, and it reveals the file in the listing.
                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("定位")
                        Accessible.onPressAction: Workspace.reveal(headerRow.filePath)

                        Text {
                            anchors.centerIn: parent
                            text: qsTr("定位")
                            color: root.mutedColor
                            font.pixelSize: Theme.typeMicro
                            textFormat: Text.PlainText
                        }

                        MouseArea {
                            anchors.fill: parent
                            cursorShape: Qt.PointingHandCursor
                            onClicked: Workspace.reveal(headerRow.filePath)
                        }
                    }

                    MouseArea {
                        id: headerMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        acceptedButtons: Qt.LeftButton
                        onClicked: {
                            list.forceActiveFocus()
                            list.currentIndex = headerRow.index
                            root.currentIndex = headerRow.index
                            root.previewRequested(headerRow.filePath)
                        }
                        onDoubleClicked: Workspace.openPath(headerRow.filePath)
                    }
                }
            }

            DelegateChoice {
                roleValue: false

                Item {
                    id: matchRow

                    required property int index
                    required property string fileName
                    required property string filePath
                    required property int lineNumber
                    required property string lineText
                    required property string lineHtml

                    readonly property bool selected: matchRow.index === list.currentIndex

                    width: list.width
                    height: 24

                    /// A hit is read as "file, line, text".
                    Accessible.role: Accessible.ListItem
                    Accessible.name: matchRow.fileName + " · " + qsTr("%n 行", "", matchRow.lineNumber)
                    Accessible.description: matchRow.lineText
                    Accessible.selectable: true
                    Accessible.selected: matchRow.selected
                    Accessible.onPressAction: {
                        list.forceActiveFocus()
                        list.currentIndex = matchRow.index
                        root.currentIndex = matchRow.index
                        root.previewRequested(matchRow.filePath)
                    }

                    Rectangle {
                        anchors.fill: parent
                        color: matchRow.selected
                            ? Theme.accentSoft
                            : (matchMouse.containsMouse ? Theme.hover : "transparent")
                    }

                    Rectangle {
                        anchors.left: parent.left
                        anchors.top: parent.top
                        anchors.bottom: parent.bottom
                        width: 3
                        color: Theme.accent
                        visible: matchRow.selected
                    }

                    Text {
                        anchors.left: parent.left
                        anchors.leftMargin: 16
                        anchors.verticalCenter: parent.verticalCenter
                        width: 42
                        horizontalAlignment: Text.AlignRight
                        text: matchRow.lineNumber
                        color: root.mutedColor
                        font.pixelSize: Theme.typeMicro
                        font.family: Theme.monoFamily
                        font.preferShaping: false
                        textFormat: Text.PlainText
                    }

                    Text {
                        anchors.left: parent.left
                        anchors.leftMargin: 66
                        anchors.right: parent.right
                        anchors.rightMargin: 16
                        anchors.verticalCenter: parent.verticalCenter
                        text: matchRow.lineHtml
                        color: root.textColor
                        font.pixelSize: Theme.typeCaption
                        font.family: Theme.monoFamily
                        textFormat: Text.StyledText
                        elide: Text.ElideRight
                        clip: true
                    }

                    MouseArea {
                        id: matchMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        acceptedButtons: Qt.LeftButton
                        onClicked: {
                            list.forceActiveFocus()
                            list.currentIndex = matchRow.index
                            root.currentIndex = matchRow.index
                            root.previewRequested(matchRow.filePath)
                        }
                        onDoubleClicked: Workspace.openPath(matchRow.filePath)
                    }
                }
            }
        }

        onCurrentIndexChanged: root.currentIndex = currentIndex
    }

    /// The result list is the only scroller under the fixed column header.
    ScrollBar {
        target: list
        anchors.right: parent.right
        anchors.rightMargin: 2
        anchors.top: columnHeader.bottom
        anchors.bottom: parent.bottom
    }
}
