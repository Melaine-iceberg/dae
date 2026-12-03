pragma ComponentBehavior: Bound
import QtQuick
import QtQml.Models
import dae 1.0
import "DialogFocus.js" as DialogFocus
import "Localize.js" as Localize

// The macOS/Linux "Open With" picker. The model owns the three groups and the
// filter, so headers disappear with their last row; this file only draws the
// rows, keeps one application selected, and emits the command.
//
// Windows never opens this dialog: its native SHOpenWithDialog can also change
// associations, which is why `Workspace.openWithPickerSupported` guards the
// context-menu branch.
FocusScope {
    id: root

    property bool dark: true
    property color accent: Theme.accent
    property string path: ""
    property string selectedId: ""
    property bool setDefault: false
    property bool opening: false
    property string errorText: ""

    readonly property color textColor: Theme.ink
    readonly property color mutedColor: Theme.inkSecondary
    readonly property color fieldColor: Theme.field
    readonly property color hairline: Theme.hairline
    readonly property color dangerColor: Theme.danger
    readonly property string fileName: root.path.split(/[\\/]/).pop()

    signal canceled()

    visible: false
    z: 1004
    focus: visible

    Accessible.role: Accessible.Dialog
    Accessible.name: qsTr("打开方式")

    function open(targetPath: string): void {
        root.path = targetPath
        root.selectedId = ""
        root.setDefault = false
        root.opening = false
        root.errorText = ""
        filterInput.text = ""
        apps.load(targetPath)
        root.visible = true
        Qt.callLater(function () {
            if (!root.visible)
                return
            if (filterField.visible)
                filterInput.forceActiveFocus()
            else
                appList.forceActiveFocus()
        })
    }

    function close(): void {
        root.visible = false
    }

    function dismiss(): void {
        if (root.opening)
            return
        root.close()
        root.canceled()
    }

    function showError(message: string): void {
        root.opening = false
        root.errorText = Localize.message(message) || qsTr("无法打开这个项目")
    }

    function choose(appId: string): void {
        if (appId === "" || root.opening)
            return
        root.selectedId = appId
        root.errorText = ""
    }

    function ensureSelection(): void {
        for (let index = 0; index < appList.count; index++) {
            if (apps.appIdAt(index) === root.selectedId)
                return
        }
        root.selectedId = apps.suggestedAppId
        for (let index = 0; index < appList.count; index++) {
            if (apps.appIdAt(index) === root.selectedId)
                return
        }
        root.selectedId = ""
        for (let index = 0; index < appList.count; index++) {
            const appId = apps.appIdAt(index)
            if (appId !== "") {
                root.selectedId = appId
                return
            }
        }
    }

    function moveSelection(delta: int): void {
        if (appList.count === 0)
            return
        let index = appList.currentIndex
        for (let step = 0; step < appList.count; step++) {
            index += delta
            if (index < 0)
                index = appList.count - 1
            else if (index >= appList.count)
                index = 0
            if (apps.appIdAt(index) !== "") {
                appList.currentIndex = index
                root.choose(apps.appIdAt(index))
                return
            }
        }
    }

    function confirm(): void {
        if (root.opening || root.selectedId === "")
            return
        root.opening = true
        root.errorText = ""
        Workspace.openWithApp(root.path, root.selectedId, root.setDefault)
    }

    Keys.onEscapePressed: root.dismiss()
    Keys.onTabPressed: function (event) {
        event.accepted = DialogFocus.cycle(root, true)
    }
    Keys.onBacktabPressed: function (event) {
        event.accepted = DialogFocus.cycle(root, false)
    }

    Rectangle {
        anchors.fill: parent
        color: Theme.scrim

        MouseArea {
            anchors.fill: parent
            acceptedButtons: Qt.AllButtons
            onClicked: root.dismiss()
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
        width: Math.min(440, root.width - 40)
        height: Math.min(464, root.height - 48)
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
            id: contentColumn
            anchors.fill: parent
            anchors.margins: 18
            spacing: 0

            DialogHeader {
                width: parent.width
                title: qsTr("选择打开方式")
                subtitle: qsTr("用哪个应用打开“%1”？").arg(root.fileName)
                onCloseRequested: root.close()
            }

            Item { width: 1; height: 10 }

            Rectangle {
                id: filterField
                width: parent.width
                height: visible ? 30 : 0
                radius: Theme.radiusSm
                visible: apps.needsFilter
                color: root.fieldColor
                border.width: filterInput.activeFocus ? 1.5 : 1
                border.color: filterInput.activeFocus
                    ? Theme.accent
                    : root.hairline

                Text {
                    anchors.left: parent.left
                    anchors.leftMargin: 9
                    anchors.verticalCenter: parent.verticalCenter
                    visible: filterInput.text.length === 0
                    text: qsTr("筛选应用…")
                    color: root.mutedColor
                    font.pixelSize: Theme.typeCaption
                }

                TextInput {
                    id: filterInput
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
                    Accessible.name: qsTr("筛选应用")

                    onTextChanged: {
                        apps.setFilter(text)
                        Qt.callLater(root.ensureSelection)
                    }
                    onAccepted: {
                        if (root.selectedId === "" && appList.count > 0)
                            root.moveSelection(1)
                        else
                            root.confirm()
                    }
                }
            }

            Item {
                width: 1
                height: filterField.visible ? 8 : 0
            }

            Item {
                id: listArea
                width: parent.width
                // The footer stays at the bottom of the panel; the list takes
                // whatever the title, filter and error line leave over.
                height: Math.max(80, parent.height - 90
                    - (filterField.visible ? 38 : 0)
                    - (root.errorText !== "" ? errorText.height + 6 : 0))

                ListView {
                    id: appList
                    anchors.fill: parent
                    visible: apps.loaded && apps.error === ""
                    model: apps
                    clip: true
                    reuseItems: true
                    cacheBuffer: 400
                    spacing: 1
                    boundsBehavior: Flickable.StopAtBounds
                    focus: true

                    Keys.onUpPressed: root.moveSelection(-1)
                    Keys.onDownPressed: root.moveSelection(1)
                    Keys.onReturnPressed: root.confirm()
                    Keys.onEnterPressed: root.confirm()

                    onCurrentIndexChanged: {
                        if (currentIndex >= 0)
                            positionViewAtIndex(currentIndex, ListView.Contain)
                    }

                    delegate: DelegateChooser {
                        id: appChooser
                        role: "kind"

                        DelegateChoice {
                            roleValue: "header"

                            Item {
                                id: headerRow

                                required property string label

                                width: appList.width
                                height: 24

                                Accessible.role: Accessible.StaticText
                                Accessible.name: Localize.message(headerRow.label)

                                Text {
                                    anchors.left: parent.left
                                    anchors.leftMargin: 4
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: Localize.message(headerRow.label)
                                    color: root.mutedColor
                                    font.pixelSize: Theme.typeMicro
                                    font.weight: Font.Medium
                                    textFormat: Text.PlainText
                                }
                            }
                        }

                        DelegateChoice {
                            roleValue: "app"

                            Item {
                                id: entry

                                required property int index
                                required property string label
                                required property string appId
                                required property string iconName
                                required property bool isDefault

                                width: appList.width
                                height: 32
                                opacity: entry.appId !== "" ? 1 : 0

                                Rectangle {
                                    id: rowBackground
                                    anchors.fill: parent
                                    anchors.leftMargin: 2
                                    anchors.rightMargin: 2
                                    radius: Theme.radiusSm
                                    color: root.selectedId === entry.appId
                                        ? Theme.selection
                                        : (rowMouse.containsMouse
                                            ? Theme.hover
                                            : "transparent")
                                }

                                Image {
                                    id: appIcon
                                    visible: entry.iconName !== ""
                                        && status === Image.Ready
                                    x: 12
                                    width: 18
                                    height: Theme.controlXs
                                    anchors.verticalCenter: parent.verticalCenter
                                    source: entry.iconName === "" ? ""
                                        : "image://fileicon/name/" + encodeURIComponent(entry.iconName) + "?size=36"
                                    fillMode: Image.PreserveAspectFit
                                    asynchronous: true
                                    cache: true
                                }

                                Rectangle {
                                    visible: !appIcon.visible
                                    x: 12
                                    width: 18
                                    height: Theme.controlXs
                                    radius: Theme.radiusSm
                                    anchors.verticalCenter: parent.verticalCenter
                                    color: Theme.line

                                    Text {
                                        anchors.centerIn: parent
                                        text: entry.label.length > 0
                                            ? entry.label.charAt(0).toUpperCase() : "?"
                                        color: root.mutedColor
                                        font.pixelSize: Theme.typeMicro
                                        font.preferShaping: false
                                        textFormat: Text.PlainText
                                    }
                                }

                                Text {
                                    anchors.left: parent.left
                                    anchors.leftMargin: 40
                                    anchors.right: defaultBadge.left
                                    anchors.rightMargin: 8
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: entry.label
                                    color: root.textColor
                                    font.pixelSize: Theme.typeBody
                                    textFormat: Text.PlainText
                                    elide: Text.ElideRight
                                }

                                Text {
                                    id: defaultBadge
                                    visible: entry.isDefault
                                    anchors.right: parent.right
                                    anchors.rightMargin: 10
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: qsTr("默认")
                                    color: root.mutedColor
                                    font.pixelSize: Theme.typeMicro
                                    textFormat: Text.PlainText
                                }

                                MouseArea {
                                    id: rowMouse
                                    Accessible.role: Accessible.ListItem
                                    Accessible.name: entry.label
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    onClicked: {
                                        appList.currentIndex = entry.index
                                        root.choose(entry.appId)
                                    }
                                    onDoubleClicked: {
                                        root.choose(entry.appId)
                                        root.confirm()
                                    }
                                }
                            }
                        }
                    }
                }

                Column {
                    anchors.centerIn: parent
                    width: parent.width
                    visible: !apps.loaded
                    spacing: 8

                    Text {
                        width: parent.width
                        text: qsTr("正在查找可用的应用…")
                        color: root.mutedColor
                        font.pixelSize: Theme.typeCaption
                        horizontalAlignment: Text.AlignHCenter
                    }
                }

                Column {
                    anchors.centerIn: parent
                    width: parent.width
                    spacing: 10
                    visible: apps.loaded && apps.error !== ""

                    Text {
                        width: parent.width
                        text: Localize.message(apps.error)
                        color: root.dangerColor
                        font.pixelSize: Theme.typeCaption
                        horizontalAlignment: Text.AlignHCenter
                        wrapMode: Text.Wrap
                    }

                    Text {
                        width: parent.width
                        text: qsTr("重试")
                        color: root.accent
                        font.pixelSize: Theme.typeCaption
                        font.underline: true
                        horizontalAlignment: Text.AlignHCenter

                        MouseArea {
                            Accessible.role: Accessible.Button
                            Accessible.name: qsTr("重试")
                            anchors.fill: parent
                            cursorShape: Qt.PointingHandCursor
                            onClicked: apps.retry()
                        }
                    }
                }

                Text {
                    anchors.centerIn: parent
                    width: parent.width
                    visible: apps.loaded && apps.error === "" && appList.count === 0
                    text: qsTr("没有匹配的应用")
                    color: root.mutedColor
                    font.pixelSize: Theme.typeCaption
                    horizontalAlignment: Text.AlignHCenter
                }
            }

            Item {
                width: 1
                height: 10
            }

            Text {
                id: errorText
                width: parent.width
                visible: root.errorText !== ""
                text: root.errorText
                color: root.dangerColor
                font.pixelSize: Theme.typeMicro
                wrapMode: Text.Wrap
            }

            Item {
                width: 1
                height: root.errorText !== "" ? 6 : 0
            }

            Item {
                width: parent.width
                height: Theme.controlLg

                Item {
                    id: defaultBox
                    anchors.left: parent.left
                    anchors.verticalCenter: parent.verticalCenter
                    width: defaultRow.width
                    height: Theme.controlXs

                    Row {
                        id: defaultRow
                        spacing: 6

                        Rectangle {
                            width: 14
                            height: 14
                            radius: Theme.radiusSm
                            anchors.verticalCenter: parent.verticalCenter
                            color: root.setDefault ? root.accent : "transparent"
                            border.width: 1
                            border.color: root.setDefault ? root.accent
                                : Theme.line

                            Glyph {
                                anchors.centerIn: parent
                                visible: root.setDefault
                                width: 10
                                height: 10
                                kind: "check"
                                tint: Theme.inkOnAccent
                            }
                        }

                        Text {
                            anchors.verticalCenter: parent.verticalCenter
                            text: qsTr("设为默认打开方式")
                            color: root.mutedColor
                            font.pixelSize: Theme.typeMicro
                        }
                    }

                    MouseArea {
                        Accessible.role: Accessible.CheckBox
                        Accessible.name: qsTr("设为默认打开方式")
                        Accessible.checkable: true
                        Accessible.checked: root.setDefault
                        anchors.fill: parent
                        cursorShape: Qt.PointingHandCursor
                        onClicked: root.setDefault = !root.setDefault
                    }
                }

                Row {
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 8

                    Rectangle {
                        width: 66
                        height: Theme.controlMd
                        radius: Theme.radiusSm
                        color: cancelMouse.containsMouse
                            ? Theme.hover
                            : "transparent"
                        border.width: 1
                        border.color: root.hairline

                        Text {
                            anchors.centerIn: parent
                            text: qsTr("取消")
                            color: root.mutedColor
                            font.pixelSize: Theme.typeCaption
                        }

                        MouseArea {
                            id: cancelMouse
                            Accessible.role: Accessible.Button
                            Accessible.name: qsTr("取消")
                            anchors.fill: parent
                            hoverEnabled: true
                            onClicked: root.dismiss()
                        }
                    }

                    Rectangle {
                        width: 76
                        height: Theme.controlMd
                        radius: Theme.radiusSm
                        opacity: root.selectedId === "" || root.opening ? 0.45 : 1
                        color: root.accent

                        Text {
                            anchors.centerIn: parent
                            text: root.opening ? qsTr("正在打开…") : qsTr("打开")
                            color: Theme.inkOnAccent
                            font.pixelSize: Theme.typeCaption
                            font.weight: Font.Medium
                        }

                        MouseArea {
                            Accessible.role: Accessible.Button
                            Accessible.name: qsTr("打开")
                            anchors.fill: parent
                            enabled: root.selectedId !== "" && !root.opening
                            cursorShape: Qt.PointingHandCursor
                            onClicked: root.confirm()
                        }
                    }
                }
            }
        }
    }

    OpenWithModel {
        id: apps

        onLoadedChanged: {
            if (!apps.loaded || apps.error !== "")
                return
            root.selectedId = apps.suggestedAppId
            root.moveSelectionTo(root.selectedId)
        }
    }

    function moveSelectionTo(appId) {
        if (appId === "")
            return
        for (let index = 0; index < appList.count; index++) {
            if (apps.appIdAt(index) === appId) {
                appList.currentIndex = index
                return
            }
        }
    }
}
