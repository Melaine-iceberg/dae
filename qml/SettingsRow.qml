pragma ComponentBehavior: Bound
import QtQuick

// Single key-value settings row with trailing control slot and hover/focus
// reset button. Emits `resetMenuRequested` on right click so the host can open
// its shared context menu without every row owning a Menu instance.
Item {
    id: setting

    property string label
    property string description
    property bool showReset: true
    default property alias control: controlHost.data

    signal reset()
    signal resetMenuRequested(var rowItem, var sourceItem, real localX, real localY)

    /// Read by SettingsCard: a row's segment carries the hover layer.
    readonly property bool isSettingsRow: true
    readonly property bool segmentJoin: false
    readonly property bool hovered: rowHover.hovered

    width: parent ? parent.width : 0
    height: Math.max(setting.description !== "" ? 64 : 52,
                     controlHost.height + 20)

    HoverHandler {
        id: rowHover
    }

    Column {
        anchors.left: parent.left
        anchors.verticalCenter: parent.verticalCenter
        width: Math.max(80, controlHost.x - 16)
        spacing: 2

        Text {
            width: parent.width
            text: setting.label
            color: Theme.ink
            font.pixelSize: Theme.typeBody
            textFormat: Text.PlainText
            elide: Text.ElideRight
        }

        Text {
            visible: setting.description !== ""
            width: parent.width
            text: setting.description
            color: Theme.inkOnSurfaceVariant
            font.pixelSize: Theme.typeCaption
            textFormat: Text.PlainText
            elide: Text.ElideRight
        }
    }

    Item {
        id: controlHost
        anchors.right: setting.showReset ? resetButton.left : parent.right
        anchors.rightMargin: setting.showReset ? 8 : 0
        anchors.verticalCenter: parent.verticalCenter
        width: childrenRect.width
        height: childrenRect.height
    }

    function subtreeFocused(item: var): bool {
        if (item === null || item === undefined)
            return false
        if (item.activeFocus === true)
            return true
        const kids = item.children
        if (kids === undefined)
            return false
        for (let index = 0; index < kids.length; index += 1) {
            if (setting.subtreeFocused(kids[index]))
                return true
        }
        return false
    }

    readonly property bool rowFocused: setting.subtreeFocused(setting)

    Rectangle {
        id: resetButton
        visible: setting.showReset
        anchors.right: parent.right
        anchors.rightMargin: 4
        anchors.verticalCenter: parent.verticalCenter
        width: 28
        height: 28
        radius: Theme.radiusFull
        color: resetMouse.containsMouse ? Theme.hover : "transparent"
        opacity: rowHover.hovered || resetMouse.containsMouse
            || resetButton.activeFocus || setting.rowFocused ? 1 : 0
        Behavior on opacity {
            enabled: Theme.motion
            NumberAnimation {
                duration: Theme.motionFast
                easing.type: Easing.OutCubic
            }
        }

        activeFocusOnTab: true
        Keys.onReturnPressed: setting.reset()
        Keys.onSpacePressed: setting.reset()

        Rectangle {
            anchors.fill: parent
            anchors.margins: -2
            radius: Theme.radiusFull
            color: "transparent"
            border.width: 2
            border.color: Theme.accent
            visible: resetButton.activeFocus
        }

        Glyph {
            anchors.centerIn: parent
            width: 14
            height: 14
            kind: "undo"
            tint: resetMouse.containsMouse ? Theme.ink : Theme.inkSecondary
        }

        ToolTip {
            text: qsTr("恢复默认")
        }

        MouseArea {
            id: resetMouse
            Accessible.role: Accessible.Button
            Accessible.name: qsTr("恢复%1的默认值").arg(setting.label)
            anchors.fill: parent
            hoverEnabled: true
            cursorShape: Qt.PointingHandCursor
            onClicked: setting.reset()
        }
    }

    MouseArea {
        id: rowContextMouse
        anchors.fill: parent
        z: -1
        acceptedButtons: Qt.RightButton
        Accessible.ignored: true
        onPressed: function (mouse) {
            mouse.accepted = true
            if (!setting.showReset)
                return
            setting.resetMenuRequested(setting, rowContextMouse, mouse.x, mouse.y)
        }
    }
}
