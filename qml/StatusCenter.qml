pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// The status center: what this shell did lately, and what failed.
//
// The transfer queue above the status bar answers "what is moving now". This
// panel answers the other question — "what happened, and can I try the failed
// one again". The rows come from `OperationModel`, backed by `Workspace`'s
// in-memory operation ring (persisting 50 across launches); the panel itself
// keeps no state, so reopening it always shows the same list.
//
// Retry is offered for failed operations that can mean the same thing again:
// copies, moves, archive creation/extraction, renames, duplicates, deletes, and
// moves to trash (retrying only what remains).
Item {
    id: root

    property bool dark: true
    property color accent: Theme.accent
    property bool everOpened: false
    property bool hadFocus: false
    property int openEpoch: 0
    property var hostBounds: ({
        "gx": 0,
        "gy": 0,
        "sx": 0,
        "sy": 0,
        "sw": 1920,
        "sh": 1080
    })

    property bool hostClosing: false
    property real windowOpacity: root.visible ? 1 : 0
    Behavior on windowOpacity {
        enabled: Theme.motion && !root.hostClosing
        NumberAnimation { duration: Theme.motionOverlay; easing.type: Easing.OutCubic }
    }

    // qmllint disable incompatible-type
    readonly property Window hostWindow: root.Window.window
    // qmllint enable incompatible-type

    visible: false
    Accessible.ignored: true

    readonly property color panelColor: Theme.raised
    readonly property color borderColor: Theme.overlayLine
    readonly property color textColor: Theme.ink
    readonly property color mutedColor: Theme.inkSecondary
    readonly property color faintColor: Theme.inkTertiary

    readonly property int failureCount: Workspace.failureCount

    OperationModel {
        id: historyModel
    }

    Component.onCompleted: historyModel.sync()

    Connections {
        target: Workspace
        function onOperationsRevisionChanged() {
            historyModel.sync()
        }
    }

    function updatePlacement(): void {
        if (!statusWindow.useNativePopup || root.hostWindow === null)
            return
        const hostW = Math.max(1, root.hostWindow.width)
        const hostH = Math.max(1, root.hostWindow.height)
        statusWindow.placeAnchor(
            statusWindow.roleDefault,
            statusWindow.edgeBottom,
            statusWindow.edgeTop,
            statusWindow.constraintSlideXY,
            0,
            0,
            hostW,
            Math.max(1, hostH - 32),
            0,
            0,
            380,
            statusWindow.targetHeight,
            0)
    }

    function syncSizeAndPlacement(): void {
        if (statusWindow.useNativePopup) {
            root.updatePlacement()
        } else {
            statusWindow.width = 380
            statusWindow.height = statusWindow.targetHeight
        }
    }

    function openAbove(x: real, y: real): void {
        root.openEpoch += 1
        root.hadFocus = false
        root.everOpened = true
        historyModel.sync()
        root.hostBounds = statusWindow.anchorBounds(0, 0)
        statusWindow.ensureAttached()
        statusWindow.syncBackdrop()
        root.syncSizeAndPlacement()
        root.visible = true
        // Opening the panel is what clears the badge; the rows stay until the
        // user clears them.
        Workspace.markOperationsRead()
        Qt.callLater(root.activateStatus, root.openEpoch)
    }

    function activateStatus(expectedEpoch: int): void {
        if (!root.visible || expectedEpoch !== root.openEpoch)
            return
        statusWindow.raise()
        statusWindow.requestActivate()
        statusScope.forceActiveFocus()
    }

    function deactivateCheck(expectedEpoch: int): void {
        if (!root.visible || expectedEpoch !== root.openEpoch || !root.hadFocus)
            return
        if (statusWindow.active)
            return
        root.close()
    }

    function close(): void {
        root.visible = false
    }

    Connections {
        target: root.hostWindow
        function onXChanged(): void { if (root.visible) root.close() }
        function onYChanged(): void { if (root.visible) root.close() }
        function onWidthChanged(): void { if (root.visible) root.close() }
        function onHeightChanged(): void { if (root.visible) root.close() }
        function onVisibleChanged(): void {
            if (root.hostWindow !== null && root.hostWindow.visible)
                root.hostClosing = false
        }
        function onClosing(): void {
            root.hostClosing = true
            root.close()
        }
    }

    Connections {
        target: Qt.application
        function onStateChanged(): void {
            // qmllint disable missing-property
            if (root.visible && Qt.application.state !== Qt.ApplicationActive)
                root.close()
            // qmllint enable missing-property
        }
    }

    function statusText(status: string, detail: string): string {
        if (status === "failed")
            return detail !== "" ? detail : qsTr("失败")
        return detail
    }

    function timeText(finished: double): string {
        const stamp = new Date(finished)
        return Qt.formatDateTime(stamp, "MM-dd HH:mm")
    }

    BackdropWindow {
        id: statusWindow

        hostWindow: root.hostWindow
        darkTheme: root.dark
        cornerRadius: Theme.radiusXl
        dismissOnHostInput: true
        grabPopupOnWayland: true

        visible: root.everOpened && !root.hostClosing
            && (useNativePopup
                ? (root.visible && statusWindow.waylandPlaced)
                : (root.visible || root.windowOpacity > 0.001))
        opacity: useNativePopup ? 1 : root.windowOpacity

        readonly property real hostSpanW: root.hostWindow !== null
            ? root.hostWindow.width : 1180
        readonly property real hostSpanH: root.hostWindow !== null
            ? root.hostWindow.height : 780

        readonly property int targetHeight: Math.max(120, Math.min(420,
            Math.round(headerRow.height + Math.max(96, list.contentHeight) + 20)))

        width: 380
        height: 220
        x: useNativePopup ? 0 : Math.round(Math.max(root.hostBounds.sx + 8,
                               Math.min(root.hostBounds.gx + (hostSpanW - width) / 2,
                                        root.hostBounds.sx + root.hostBounds.sw - width - 8)))
        y: useNativePopup ? 0 : Math.round(Math.max(root.hostBounds.sy + 8,
                               Math.min(root.hostBounds.gy + hostSpanH - height - 32,
                                        root.hostBounds.sy + root.hostBounds.sh - height - 8)))

        onTargetHeightChanged: if (root.visible) Qt.callLater(root.syncSizeAndPlacement)

        onActiveChanged: {
            if (active)
                root.hadFocus = true
            else if (root.visible && root.hadFocus)
                Qt.callLater(root.deactivateCheck, root.openEpoch)
        }

        onVisibleChanged: {
            if (useNativePopup && !visible && root.visible)
                root.close()
        }

        onClosing: function (close) {
            if (root.hostClosing) {
                close.accepted = true
                return
            }
            close.accepted = false
            if (root.visible)
                root.close()
        }

        FocusScope {
            id: statusScope
            anchors.fill: parent
            opacity: statusWindow.useNativePopup ? root.windowOpacity : 1
            focus: true
            Accessible.role: Accessible.Dialog
            Accessible.ignored: !root.visible

            Keys.onEscapePressed: root.close()

            Rectangle {
                id: panel

                anchors.fill: parent
                radius: statusWindow.plateRadius
                color: statusWindow.plateColor
                border.width: statusWindow.plateBorderWidth
                border.color: statusWindow.plateBorderColor

                Item {
                    id: headerRow
            width: parent.width
            height: Theme.shellTitle

            Text {
                x: 12
                anchors.verticalCenter: parent.verticalCenter
                text: qsTr("状态中心")
                color: root.textColor
                font.pixelSize: Theme.typeCaption
                font.weight: Theme.weightEmphasis
            }

            Row {
                anchors.right: parent.right
                anchors.rightMargin: 10
                anchors.verticalCenter: parent.verticalCenter
                spacing: 4

                Item {
                    id: clearHistoryBtn
                    width: 68
                    height: Theme.controlMd

                    activeFocusOnTab: list.count > 0 || clearHistoryBtn.activeFocus
                    Keys.onReturnPressed: { clearHistoryRipple.pulse(); Workspace.clearOperationHistory() }
                    Keys.onSpacePressed: { clearHistoryRipple.pulse(); Workspace.clearOperationHistory() }

                    Accessible.role: Accessible.Button
                    Accessible.name: qsTr("清除记录")
                    Accessible.onPressAction: Workspace.clearOperationHistory()

                    Rectangle {
                        id: clearHistoryPlate
                        anchors.fill: parent
                        radius: clearMouse.pressed ? Theme.radiusButtonPress : height / 2
                        color: clearMouse.pressed ? Theme.accentSoftStrong
                            : (clearMouse.containsMouse ? Theme.accentSoft : "transparent")
                        border.width: clearHistoryBtn.activeFocus ? 2 : 0
                        border.color: Theme.accent

                        Behavior on color {
                            enabled: Theme.motion
                            ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                        }
                        Behavior on radius {
                            enabled: Theme.motion
                            SpringAnimation { spring: Theme.springSpatialFast; damping: Theme.dampSpatialFast; epsilon: 0.25 }
                        }

                        InkRipple { id: clearHistoryRipple; radius: clearHistoryPlate.radius }
                    }

                    Text {
                        anchors.centerIn: parent
                        text: qsTr("清除记录")
                        color: clearMouse.containsMouse ? Theme.accent : root.mutedColor
                        font.pixelSize: Theme.typeMicro
                        font.weight: clearMouse.containsMouse ? Theme.weightStrong : Font.Normal
                        textFormat: Text.PlainText
                    }

                    MouseArea {
                        id: clearMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onPressed: function (mouse) { clearHistoryRipple.burst(mouse.x, mouse.y) }
                        onReleased: clearHistoryRipple.release()
                        onCanceled: clearHistoryRipple.release()
                        onClicked: Workspace.clearOperationHistory()
                    }
                }

                Item {
                    id: closeStatusBtn
                    width: Theme.controlMd
                    height: Theme.controlMd

                    activeFocusOnTab: true
                    Keys.onReturnPressed: { closeStatusRipple.pulse(); root.close() }
                    Keys.onSpacePressed: { closeStatusRipple.pulse(); root.close() }

                    Accessible.role: Accessible.Button
                    Accessible.name: qsTr("关闭")
                    Accessible.onPressAction: root.close()

                    Rectangle {
                        id: closeStatusPlate
                        anchors.fill: parent
                        radius: closeMouse.pressed ? Theme.radiusButtonPress : height / 2
                        color: closeMouse.pressed ? Theme.ripple
                            : (closeMouse.containsMouse ? Theme.hover : "transparent")
                        border.width: closeStatusBtn.activeFocus ? 2 : 0
                        border.color: Theme.accent

                        Behavior on color {
                            enabled: Theme.motion
                            ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                        }
                        Behavior on radius {
                            enabled: Theme.motion
                            SpringAnimation { spring: Theme.springSpatialFast; damping: Theme.dampSpatialFast; epsilon: 0.25 }
                        }

                        InkRipple { id: closeStatusRipple; radius: closeStatusPlate.radius }
                    }

                    Glyph {
                        anchors.centerIn: parent
                        width: 12
                        height: 12
                        kind: "close"
                        tint: closeMouse.containsMouse ? root.textColor : root.faintColor
                    }

                    ToolTip { text: qsTr("关闭 (Esc)") }

                    MouseArea {
                        id: closeMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onPressed: function (mouse) { closeStatusRipple.burst(mouse.x, mouse.y) }
                        onReleased: closeStatusRipple.release()
                        onCanceled: closeStatusRipple.release()
                        onClicked: root.close()
                    }
                }
            }

            Rectangle {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                height: Theme.ruleWidth(Screen.devicePixelRatio)
                color: Theme.hairline
            }
        }

        ListView {
            id: list
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: headerRow.bottom
            anchors.bottom: parent.bottom
            anchors.margins: 8
            anchors.topMargin: 4
            clip: true
            reuseItems: true
            cacheBuffer: 400
            model: historyModel
            spacing: 1

            Text {
                anchors.centerIn: parent
                visible: list.count === 0
                text: qsTr("还没有操作记录")
                color: root.faintColor
                font.pixelSize: Theme.typeMicro
            }

            delegate: Rectangle {
                id: recordRow
                required property string recordId
                required property string label
                required property double finished
                required property string status
                required property string detail
                required property bool retryable
                required property bool elevatable
                required property int index

                width: ListView.view ? ListView.view.width : 0
                height: content.height + 14
                radius: Theme.radiusMd
                color: rowHover.hovered ? Theme.hover : "transparent"

                Behavior on color {
                    enabled: Theme.motion
                    ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                }

                HoverHandler { id: rowHover }

                Rectangle {
                    x: 6
                    y: 10
                    width: 6
                    height: 6
                    radius: 3
                    // A cancelled transfer is neither: it stopped on purpose,
                    // and its row offers "continue" rather than a diagnosis.
                    color: recordRow.status === "failed"
                        ? Theme.danger
                        : (recordRow.status === "cancelled" ? Theme.warning : Theme.success)
                }

                Column {
                    id: content
                    x: 18
                    y: 7
                    width: parent.width - 150

                    Text {
                        width: parent.width
                        text: recordRow.label
                        color: root.textColor
                        font.pixelSize: Theme.typeCaption
                        elide: Text.ElideRight
                        textFormat: Text.PlainText
                    }

                    Text {
                        width: parent.width
                        visible: text !== ""
                        text: recordRow.status === "failed"
                            ? root.statusText(recordRow.status, recordRow.detail)
                            : (recordRow.status === "cancelled"
                                ? qsTr("已取消") + " · " + root.timeText(recordRow.finished)
                                : root.timeText(recordRow.finished))
                        color: recordRow.status === "failed"
                            ? Theme.danger
                            : (recordRow.status === "cancelled"
                                ? root.mutedColor : root.faintColor)
                        font.pixelSize: Theme.typeMicro
                        wrapMode: recordRow.status === "failed" ? Text.Wrap : Text.NoWrap
                        elide: recordRow.status === "failed" ? Text.ElideNone : Text.ElideRight
                        maximumLineCount: recordRow.status === "failed" ? 3 : 1
                        textFormat: Text.PlainText
                    }
                }

                Row {
                    anchors.right: parent.right
                    anchors.rightMargin: 6
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 4

                    Item {
                        id: elevate
                        width: Math.max(62, elevateLabel.implicitWidth + 16)
                        height: Theme.controlSm
                        // Only a failed copy or move on a platform that can
                        // raise a separate process; the row's retry payload is
                        // what the elevated job is built from.
                        visible: recordRow.status === "failed"
                            && recordRow.elevatable

                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("以管理员身份重试")
                        Accessible.onPressAction: Workspace.elevateOperation(recordRow.recordId)

                        Rectangle {
                            anchors.fill: parent
                            radius: height / 2
                            color: elevateMouse.containsMouse ? Theme.accentSoft : "transparent"
                            Behavior on color {
                                enabled: Theme.motion
                                ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                            }
                        }

                        Text {
                            id: elevateLabel
                            anchors.centerIn: parent
                            text: qsTr("提权重试")
                            color: elevateMouse.containsMouse ? Theme.accent : root.mutedColor
                            font.pixelSize: Theme.typeMicro
                            font.weight: elevateMouse.containsMouse ? Theme.weightStrong : Font.Normal
                            textFormat: Text.PlainText
                        }

                        MouseArea {
                            id: elevateMouse
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: Workspace.elevateOperation(recordRow.recordId)
                        }
                    }

                    Item {
                        id: retry
                        width: Math.max(48, retryLabel.implicitWidth + 16)
                        height: Theme.controlSm
                        // A cancelled copy is continued, not retried: the
                        // record carries `resume`, so the action merges into
                        // what already landed instead of asking about it.
                        visible: recordRow.retryable
                            && (recordRow.status === "failed"
                                || recordRow.status === "cancelled")

                        Accessible.role: Accessible.Button
                        Accessible.name: recordRow.status === "cancelled" ? qsTr("继续") : qsTr("重试")
                        Accessible.onPressAction: Workspace.retryOperation(recordRow.recordId)

                        Rectangle {
                            anchors.fill: parent
                            radius: height / 2
                            color: retryMouse.containsMouse ? Theme.accentSoft : "transparent"
                            Behavior on color {
                                enabled: Theme.motion
                                ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                            }
                        }

                        Text {
                            id: retryLabel
                            anchors.centerIn: parent
                            text: recordRow.status === "cancelled" ? qsTr("继续") : qsTr("重试")
                            color: retryMouse.containsMouse ? Theme.accent : root.mutedColor
                            font.pixelSize: Theme.typeMicro
                            font.weight: retryMouse.containsMouse ? Theme.weightStrong : Font.Normal
                            textFormat: Text.PlainText
                        }

                        MouseArea {
                            id: retryMouse
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: Workspace.retryOperation(recordRow.recordId)
                        }
                    }
                }
            }
        }

        ScrollBar {
            target: root.visible ? list : null
            anchors.right: parent.right
            anchors.rightMargin: 2
            y: list.y
        }
            }
        }
    }
}
