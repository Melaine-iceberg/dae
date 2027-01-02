pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import "Localize.js" as Localize

// Every transfer the scheduler has accepted, running or waiting on a conflict
// answer, one row each; behind them the jobs still in the waiting queue.
//
// Running rows carry a transport — pause, resume and cancel — because the core
// holds a `TransferControl` per operation; cancelling removes the file it was
// writing and keeps the entries that already landed, which is what lets the
// status center offer "continue" instead of "start over". A row still in its
// pre-run phase — checking or awaiting answers — carries a ✕ that dismisses
// that job alone: other jobs' questions and every running row are untouched.
// Every queued row carries a ✕ as well, and that one simply means "drop it
// from the queue".
//
// The header's rate menu is the only place the transfer limit is set: one
// process-wide value, obeyed by every running transfer on its next chunk.
//
// A 326 px plate over the bottom of the window, the way the prototype stacks
// it: it is a read-out on the status bar, not a dialog.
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
    // qmllint disable missing-property
    readonly property int queuedCount: Workspace.queuedTransfers.length

    /// The accepted jobs, mirrored into a ListModel so a progress tick updates
    /// the row in place instead of rebuilding it (a rebuilt row would drop the
    /// hover state of the very button the pointer is resting on). Rows keep
    /// their arrival order: the shell only ever appends and removes.
    ListModel { id: transferModel }

    readonly property string transfersJson: Workspace.transfersJson
    /// True while the rows changed with the panel closed. A progress tick only
    /// parses and matches the rows while someone is looking at them; the first
    /// open (or the next tick after it) catches the model up.
    property bool transfersPending: true
    onTransfersJsonChanged: {
        if (root.visible) {
            root.transfersPending = false
            root.syncTransfers()
        } else {
            root.transfersPending = true
        }
    }
    onVisibleChanged: {
        if (visible && root.transfersPending) {
            root.transfersPending = false
            root.syncTransfers()
        }
    }

    function syncTransfers(): void {
        const rows = JSON.parse(root.transfersJson)
        for (let i = transferModel.count - 1; i >= 0; i -= 1) {
            const id = transferModel.get(i).jobId
            if (!rows.some(row => row.jobId === id))
                transferModel.remove(i)
        }
        for (const row of rows) {
            let index = -1
            for (let i = 0; i < transferModel.count; i += 1) {
                if (transferModel.get(i).jobId === row.jobId) {
                    index = i
                    break
                }
            }
            if (index >= 0)
                transferModel.set(index, row)
            else
                transferModel.append(row)
        }
    }

    /// The rate menu's presets, in KiB/s; `0` is "no limit". The value the core
    /// holds is what the button prints, so a limit set in `settings.toml` shows
    /// up here even if it is not one of these.
    readonly property var speedPresets: [
        { kib: 0, label: qsTr("不限速") },
        { kib: 1024, label: "1 MB/s" },
        { kib: 5120, label: "5 MB/s" },
        { kib: 10240, label: "10 MB/s" },
        { kib: 20480, label: "20 MB/s" },
        { kib: 51200, label: "50 MB/s" }
    ]

    property bool speedMenuOpen: false

    readonly property string speedLimitLabel: {
        // qmllint disable missing-property
        const kib = Workspace.transferSpeedLimit
        if (kib <= 0)
            return qsTr("限速")
        return (kib / 1024).toFixed(kib % 1024 === 0 ? 0 : 1) + " MB/s"
    }

    /// Kept for the shell's call site. The plate is anchored to the bottom of
    /// the window rather than to the chip: at 326 px it would otherwise jump
    /// sideways every time the progress digits changed width.
    function updatePlacement(): void {
        if (!queueWindow.useNativePopup || root.hostWindow === null)
            return
        const hostW = Math.max(1, root.hostWindow.width)
        const hostH = Math.max(1, root.hostWindow.height)
        queueWindow.placeAnchor(
            queueWindow.roleDefault,
            queueWindow.edgeBottom,
            queueWindow.edgeTop,
            queueWindow.constraintSlideXY,
            0,
            0,
            hostW,
            Math.max(1, hostH - 32),
            0,
            0,
            368,
            queueWindow.targetHeight,
            0)
    }

    function syncSizeAndPlacement(): void {
        if (queueWindow.useNativePopup) {
            root.updatePlacement()
        } else {
            queueWindow.width = 368
            queueWindow.height = queueWindow.targetHeight
        }
    }

    function openAbove(x: real, y: real): void {
        root.openEpoch += 1
        root.hadFocus = false
        root.everOpened = true
        root.speedMenuOpen = false
        root.hostBounds = queueWindow.anchorBounds(0, 0)
        queueWindow.ensureAttached()
        queueWindow.syncBackdrop()
        root.syncSizeAndPlacement()
        root.visible = true
        Qt.callLater(root.activateQueue, root.openEpoch)
    }

    function activateQueue(expectedEpoch: int): void {
        if (!root.visible || expectedEpoch !== root.openEpoch)
            return
        queueWindow.raise()
        queueWindow.requestActivate()
        queueScope.forceActiveFocus()
    }

    function deactivateCheck(expectedEpoch: int): void {
        if (!root.visible || expectedEpoch !== root.openEpoch || !root.hadFocus)
            return
        if (queueWindow.active || (speedWindow.visible && speedWindow.active))
            return
        root.close()
    }

    function syncSpeedMenuPlacement(): void {
        if (speedWindow.useNativePopup) {
            speedWindow.placeAnchor(
                speedWindow.roleMenu,
                speedWindow.edgeTop | speedWindow.edgeRight,
                speedWindow.edgeTop | speedWindow.edgeLeft,
                speedWindow.constraintSlideFlipAll,
                0,
                0,
                Math.max(1, queueWindow.width - 8),
                1,
                0,
                -6,
                224,
                speedWindow.targetHeight,
                0)
        } else {
            speedWindow.width = 224
            speedWindow.height = speedWindow.targetHeight
        }
    }

    function toggleSpeedMenu(): void {
        if (root.speedMenuOpen) {
            root.speedMenuOpen = false
            return
        }
        speedWindow.speedBounds = speedWindow.anchorBounds(
            queueWindow.width - 224 - 8, 0)
        speedWindow.ensureAttached()
        speedWindow.syncBackdrop()
        root.syncSpeedMenuPlacement()
        root.speedMenuOpen = true
    }

    function close(): void {
        root.speedMenuOpen = false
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
            if (root.visible && Qt.application.state !== Qt.ApplicationActive)
                root.close()
        }
    }

    BackdropWindow {
        id: queueWindow

        hostWindow: root.hostWindow
        darkTheme: root.dark
        cornerRadius: Theme.radiusLg
        dismissOnHostInput: true
        grabPopupOnWayland: true

        visible: root.everOpened && !root.hostClosing
            && (useNativePopup
                ? (root.visible && queueWindow.waylandPlaced)
                : (root.visible || root.windowOpacity > 0.001))
        opacity: useNativePopup ? 1 : root.windowOpacity

        readonly property real hostSpanW: root.hostWindow !== null
            ? root.hostWindow.width : 1180
        readonly property real hostSpanH: root.hostWindow !== null
            ? root.hostWindow.height : 780

        readonly property int targetHeight: Math.max(88, Math.min(320, Math.round(body.height + header.height + 8)))

        width: 368
        height: 160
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
            if (!visible)
                root.speedMenuOpen = false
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
            id: queueScope
            anchors.fill: parent
            opacity: queueWindow.useNativePopup ? root.windowOpacity : 1
            focus: true
            Accessible.role: Accessible.PopupMenu
            Accessible.ignored: !root.visible

            Keys.onEscapePressed: {
                if (root.speedMenuOpen)
                    root.speedMenuOpen = false
                else
                    root.close()
            }

            Rectangle {
                id: panel

                anchors.fill: parent
                radius: queueWindow.plateRadius
                color: queueWindow.plateColor
                border.width: queueWindow.plateBorderWidth
                border.color: queueWindow.plateBorderColor

                Item {
                    id: header
            width: parent.width
            height: Theme.shellTitle

            Text {
                x: 12
                anchors.verticalCenter: parent.verticalCenter
                text: qsTr("传输队列")
                color: root.textColor
                font.pixelSize: Theme.typeCaption
                font.weight: Theme.weightEmphasis
            }

            Row {
                anchors.right: parent.right
                anchors.rightMargin: 10
                anchors.verticalCenter: parent.verticalCenter
                spacing: 4

                M3Chip {
                    anchors.verticalCenter: parent.verticalCenter
                    pill: true
                    label: Workspace.transferQueueMode === "serial"
                        ? qsTr("顺序")
                        : (Workspace.transferQueueMode === "same_drive_serial"
                            ? qsTr("同盘串行") : qsTr("并发"))
                    active: Workspace.transferQueueMode !== "parallel"
                    tip: qsTr("切换队列并发模式（并发 / 同盘串行 / 顺序排队）")
                    onClicked: {
                        const next = Workspace.transferQueueMode === "parallel"
                            ? "same_drive_serial"
                            : (Workspace.transferQueueMode === "same_drive_serial"
                                ? "serial" : "parallel")
                        Workspace.applyTransferQueueMode(next)
                    }
                }

                M3Chip {
                    anchors.verticalCenter: parent.verticalCenter
                    pill: true
                    label: qsTr("校验")
                    active: Workspace.verifyAfterCopy
                    tip: qsTr("拷贝完成后执行 SHA-256 哈希核验")
                    onClicked: Workspace.applyVerifyAfterCopy(!Workspace.verifyAfterCopy)
                }

                Item {
                    id: speedButton
                    anchors.verticalCenter: parent.verticalCenter
                    width: speedText.implicitWidth + 16
                    height: Theme.controlSm

                    Accessible.role: Accessible.Button
                    Accessible.name: qsTr("传输限速")
                    Accessible.onPressAction: root.toggleSpeedMenu()

                    Rectangle {
                        id: speedPlate
                        anchors.fill: parent
                        radius: speedMouse.pressed ? Theme.radiusButtonPress : height / 2
                        color: (root.speedMenuOpen || Workspace.transferSpeedLimit > 0)
                            ? Theme.secondaryContainer
                            : (speedMouse.containsMouse ? Theme.hover : "transparent")

                        Behavior on color {
                            enabled: Theme.motion
                            ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                        }
                        Behavior on radius {
                            enabled: Theme.motion
                            SpringAnimation { spring: Theme.springSpatialFast; damping: Theme.dampSpatialFast; epsilon: 0.25 }
                        }

                        InkRipple { id: speedRipple; radius: speedPlate.radius }
                    }

                    Text {
                        id: speedText
                        anchors.centerIn: parent
                        text: root.speedLimitLabel
                        color: (root.speedMenuOpen || Workspace.transferSpeedLimit > 0)
                            ? Theme.inkOnSecondaryContainer
                            : (speedMouse.containsMouse ? root.textColor : root.faintColor)
                        font.pixelSize: Theme.typeMicro
                        font.weight: (root.speedMenuOpen || Workspace.transferSpeedLimit > 0)
                            ? Theme.weightStrong : Font.Normal
                        font.features: { "tnum": 1 }
                        textFormat: Text.PlainText
                    }

                    ToolTip { text: qsTr("设置传输限速") }

                    MouseArea {
                        id: speedMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onPressed: function (mouse) { speedRipple.burst(mouse.x, mouse.y) }
                        onReleased: speedRipple.release()
                        onCanceled: speedRipple.release()
                        onClicked: root.toggleSpeedMenu()
                    }
                }

                Item {
                    id: cancelAll
                    anchors.verticalCenter: parent.verticalCenter
                    width: 60
                    height: Theme.controlSm
                    visible: root.queuedCount > 0

                    Accessible.role: Accessible.Button
                    Accessible.name: qsTr("全部取消")
                    Accessible.onPressAction: Workspace.cancelQueuedTransfers()

                    Rectangle {
                        id: cancelAllPlate
                        anchors.fill: parent
                        radius: cancelAllMouse.pressed ? Theme.radiusButtonPress : height / 2
                        color: cancelAllMouse.containsMouse ? Theme.errorContainer : "transparent"

                        Behavior on color {
                            enabled: Theme.motion
                            ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                        }
                        Behavior on radius {
                            enabled: Theme.motion
                            SpringAnimation { spring: Theme.springSpatialFast; damping: Theme.dampSpatialFast; epsilon: 0.25 }
                        }

                        InkRipple { id: cancelAllRipple; radius: cancelAllPlate.radius }
                    }

                    Text {
                        anchors.centerIn: parent
                        text: qsTr("全部取消")
                        color: cancelAllMouse.containsMouse ? Theme.inkOnErrorContainer : root.faintColor
                        font.pixelSize: Theme.typeMicro
                        textFormat: Text.PlainText
                    }

                    MouseArea {
                        id: cancelAllMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onPressed: function (mouse) { cancelAllRipple.burst(mouse.x, mouse.y) }
                        onReleased: cancelAllRipple.release()
                        onCanceled: cancelAllRipple.release()
                        onClicked: Workspace.cancelQueuedTransfers()
                    }
                }

                Item {
                    id: closeButton
                    anchors.verticalCenter: parent.verticalCenter
                    width: Theme.controlMd
                    height: Theme.controlMd

                    activeFocusOnTab: true
                    Keys.onReturnPressed: { closeBtnRipple.pulse(); root.close() }
                    Keys.onSpacePressed: { closeBtnRipple.pulse(); root.close() }

                    Accessible.role: Accessible.Button
                    Accessible.name: qsTr("关闭传输队列")
                    Accessible.onPressAction: root.close()

                    Rectangle {
                        id: closeBtnPlate
                        anchors.fill: parent
                        radius: closeMouse.pressed ? Theme.radiusButtonPress : height / 2
                        color: closeMouse.pressed ? Theme.ripple
                            : (closeMouse.containsMouse ? Theme.hover : "transparent")
                        border.width: closeButton.activeFocus ? 2 : 0
                        border.color: Theme.accent

                        Behavior on color {
                            enabled: Theme.motion
                            ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                        }
                        Behavior on radius {
                            enabled: Theme.motion
                            SpringAnimation { spring: Theme.springSpatialFast; damping: Theme.dampSpatialFast; epsilon: 0.25 }
                        }

                        InkRipple { id: closeBtnRipple; radius: closeBtnPlate.radius }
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
                        onPressed: function (mouse) { closeBtnRipple.burst(mouse.x, mouse.y) }
                        onReleased: closeBtnRipple.release()
                        onCanceled: closeBtnRipple.release()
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

        // The rate menu. Floats above the header in its own non-activating
        // BackdropWindow so it matches the queue's Acrylic chrome without
        // clipping or stealing focus.
        BackdropWindow {
            id: speedWindow

            hostWindow: queueWindow
            darkTheme: root.dark
            cornerRadius: Theme.radiusMd
            nonActivating: true
            dismissOnHostInput: false
            grabPopupOnWayland: true

            property var speedBounds: ({
                "gx": 0,
                "gy": 0,
                "sx": 0,
                "sy": 0,
                "sw": 1920,
                "sh": 1080
            })

            readonly property int targetHeight: Math.max(36, Math.round(speedColumn.height + 8))

            visible: root.visible && root.speedMenuOpen && !root.hostClosing
                && (!useNativePopup || waylandPlaced)
            width: 224
            height: 180
            x: useNativePopup ? 0 : Math.round(Math.max(speedBounds.sx + 8,
                                   Math.min(speedBounds.gx,
                                            speedBounds.sx + speedBounds.sw - width - 8)))
            y: useNativePopup ? 0 : Math.round(Math.max(speedBounds.sy + 8,
                                   Math.min(speedBounds.gy - height - 6,
                                            speedBounds.sy + speedBounds.sh - height - 8)))

            onTargetHeightChanged: {
                if (root.visible && root.speedMenuOpen)
                    Qt.callLater(root.syncSpeedMenuPlacement)
            }

            Rectangle {
                id: speedMenu
                anchors.fill: parent
                radius: speedWindow.plateRadius
                color: speedWindow.plateColor
                border.width: speedWindow.plateBorderWidth
                border.color: speedWindow.plateBorderColor

                Column {
                    id: speedColumn
                    y: 4
                    width: parent.width

                    Repeater {
                        model: root.speedPresets

                        Rectangle {
                            id: preset
                            required property var modelData

                            x: 4
                            width: speedColumn.width - 8
                            height: Theme.controlMd
                            radius: Theme.radiusMd
                            color: preset.active ? Theme.secondaryContainer
                                : (presetMouse.containsMouse ? Theme.hover : "transparent")

                            Behavior on color {
                                enabled: Theme.motion
                                ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                            }

                            readonly property bool active: Workspace.transferSpeedLimit === modelData.kib

                            Text {
                                x: 10
                                anchors.verticalCenter: parent.verticalCenter
                                text: preset.modelData.label
                                color: preset.active
                                    ? Theme.inkOnSecondaryContainer
                                    : (presetMouse.containsMouse ? root.textColor : root.mutedColor)
                                font.pixelSize: Theme.typeCaption
                                font.weight: preset.active ? Theme.weightStrong : Font.Normal
                                textFormat: Text.PlainText
                            }

                            Glyph {
                                anchors.right: parent.right
                                anchors.rightMargin: 8
                                anchors.verticalCenter: parent.verticalCenter
                                width: 12
                                height: 12
                                visible: preset.active
                                kind: "check"
                                tint: Theme.inkOnSecondaryContainer
                            }

                            Accessible.role: Accessible.Button
                            Accessible.name: preset.modelData.label
                            Accessible.onPressAction: {
                                Workspace.applyTransferSpeedLimit(preset.modelData.kib)
                                root.speedMenuOpen = false
                            }

                            MouseArea {
                                id: presetMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: {
                                    Workspace.applyTransferSpeedLimit(preset.modelData.kib)
                                    root.speedMenuOpen = false
                                }
                            }
                        }
                    }

                    Rectangle {
                        width: speedColumn.width
                        height: Theme.ruleWidth(Screen.devicePixelRatio)
                        color: Theme.hairline
                    }

                    Item {
                        width: speedColumn.width
                        height: 54

                        Text {
                            x: 10
                            y: 6
                            text: qsTr("自定义 (MB/s · 0 不限速)")
                            color: root.faintColor
                            font.pixelSize: Theme.typeMicro
                            textFormat: Text.PlainText
                        }

                        Row {
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.bottom: parent.bottom
                            anchors.leftMargin: 6
                            anchors.rightMargin: 6
                            anchors.bottomMargin: 4
                            spacing: Theme.space050

                            M3Button {
                                variant: "icon"
                                size: "sm"
                                glyph: "minus"
                                tip: qsTr("降低限速")
                                onClicked: speedScrollField.step(-1)
                            }

                            ScrollField {
                                id: speedScrollField
                                width: Math.max(80, parent.width - 56)
                                rowHeight: Theme.controlMd
                                from: 0
                                to: 100
                                stepSize: 1
                                label: qsTr("传输限速")
                                unit: "MB/s"
                                Component.onCompleted: speedScrollField.value
                                    = Math.max(0, Math.min(100, Math.round(Workspace.transferSpeedLimit / 1024)))
                                onMoved: function (mb) {
                                    Workspace.applyTransferSpeedLimit(mb * 1024)
                                }

                                Connections {
                                    target: Workspace
                                    function onTransferSpeedLimitChanged() {
                                        const next = Math.max(0, Math.min(100,
                                            Math.round(Workspace.transferSpeedLimit / 1024)))
                                        if (speedScrollField.value !== next)
                                            speedScrollField.value = next
                                    }
                                }
                            }

                            M3Button {
                                variant: "icon"
                                size: "sm"
                                glyph: "plus"
                                tip: qsTr("提高限速")
                                onClicked: speedScrollField.step(1)
                            }
                        }
                    }
                }
            }
        }

        Flickable {
            id: scroller
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: header.bottom
            anchors.bottom: parent.bottom
            anchors.bottomMargin: 4
            contentWidth: width
            contentHeight: body.height
            clip: true
            boundsBehavior: Flickable.StopAtBounds

            Column {
                id: body
                width: scroller.width

                // The accepted jobs, in arrival order. Each running row is a
                // real transport: the core holds a control per operation, so
                // pause and cancel address this row's job and no other.
                Repeater {
                    model: transferModel

                    TransferRow {
                        required property var model

                        width: body.width
                        name: Localize.message(model.name)
                        target: model.running && model.current !== ""
                            ? model.current + " · " + model.target : model.target
                        status: {
                            if (model.paused)
                                return qsTr("已暂停")
                            if (!model.running)
                                return qsTr("准备中")
                            if (model.total > 0) {
                                let text = model.percent + "%"
                                if (model.speed !== "")
                                    text += " · " + model.speed
                                if (model.eta !== "" && model.eta !== undefined)
                                    text += " · " + qsTr("剩余 %1").arg(model.eta)
                                return text
                            }
                            return model.speed !== "" ? model.speed : qsTr("准备中")
                        }
                        progress: model.percent / 100
                        indeterminate: !model.paused && (!model.running || model.total <= 0)
                        cancellable: true
                        pausable: model.running
                        paused: model.paused
                        onCancelRequested: {
                            if (model.running)
                                Workspace.cancelTransfer(model.jobId)
                            else
                                Workspace.cancelConflict(model.jobId)
                        }
                        onPauseToggled: {
                            if (model.paused)
                                Workspace.resumeTransfer(model.jobId)
                            else
                                Workspace.pauseTransfer(model.jobId)
                        }
                    }
                }

                // The jobs behind it, in the order the core will start them.
                Repeater {
                    model: Workspace.queuedTransfers

                    TransferRow {
                        required property int index
                        required property string modelData
                        width: body.width
                        name: Localize.message(modelData)
                        // qmllint disable missing-property
                        target: Workspace.queuedTransferPaths.length > index
                            ? Workspace.queuedTransferPaths[index] : ""
                        status: qsTr("等待")
                        progress: 0
                        cancellable: true
                        onCancelRequested: Workspace.cancelQueuedTransfer(index)
                    }
                }

                Item {
                    width: parent.width
                    height: Theme.controlXl
                    visible: transferModel.count === 0 && root.queuedCount === 0

                    Text {
                        anchors.centerIn: parent
                        text: qsTr("没有排队中的传输")
                        color: root.mutedColor
                        font.pixelSize: Theme.typeMicro
                    }
                }
            }
        }

        ScrollBar {
            target: root.visible ? scroller : null
            anchors.right: parent.right
            anchors.rightMargin: 2
            y: scroller.y
        }
            }
        }
    }

    component TransferRow: Item {
        id: row

        property string name: ""
        /// Where this job is copying to. Printed under the name in the faint
        /// ink: the title says what is moving, this says where to.
        property string target: ""
        property string status: ""
        property real progress: 0
        property bool indeterminate: false
        property bool cancellable: false
        /// The running row only: the core can hold a transfer, so the row
        /// offers Pause (or Resume) as well as Cancel.
        property bool pausable: false
        property bool paused: false

        signal cancelRequested()
        signal pauseToggled()

        width: parent ? parent.width : 0
        height: row.target !== "" ? 58 : 44

        Rectangle {
            anchors.fill: parent
            anchors.leftMargin: 4
            anchors.rightMargin: 4
            radius: Theme.radiusMd
            color: rowMouse.containsMouse ? Theme.hover : "transparent"

            Behavior on color {
                enabled: Theme.motion
                ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
            }
        }

        Column {
            x: 8
            y: 5
            width: row.width - 16
            spacing: 3

            Item {
                width: parent.width
                height: Theme.controlXs

                Text {
                    anchors.left: parent.left
                    anchors.right: actions.left
                    anchors.rightMargin: 8
                    anchors.verticalCenter: parent.verticalCenter
                    text: row.name
                    color: root.textColor
                    font.pixelSize: Theme.typeCaption
                    elide: Text.ElideMiddle
                    textFormat: Text.PlainText
                }

                Row {
                    id: actions
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 2

                    Text {
                        anchors.verticalCenter: parent.verticalCenter
                        text: row.status
                        color: root.faintColor
                        font.pixelSize: Theme.typeMicro
                        font.features: { "tnum": 1 }
                        textFormat: Text.PlainText
                    }

                    Item {
                        id: pauseButton
                        width: row.pausable ? 20 : 0
                        height: Theme.controlXs
                        visible: row.pausable

                        Accessible.role: Accessible.Button
                        Accessible.name: row.paused ? qsTr("继续 ") + row.name : qsTr("暂停 ") + row.name
                        Accessible.onPressAction: row.pauseToggled()

                        Rectangle {
                            anchors.fill: parent
                            radius: width / 2
                            color: pauseMouse.containsMouse ? Theme.hover : "transparent"
                            Behavior on color {
                                enabled: Theme.motion
                                ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                            }
                        }

                        Glyph {
                            anchors.centerIn: parent
                            width: 10
                            height: 10
                            kind: row.paused ? "play" : "pause"
                            tint: pauseMouse.containsMouse ? root.textColor : root.faintColor
                        }

                        ToolTip { text: row.paused ? qsTr("继续") : qsTr("暂停") }

                        MouseArea {
                            id: pauseMouse
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: row.pauseToggled()
                        }
                    }

                    Item {
                        id: cancelButton
                        anchors.verticalCenter: parent.verticalCenter
                        width: row.cancellable ? 20 : 0
                        height: Theme.controlXs
                        visible: row.cancellable

                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("取消 ") + row.name
                        Accessible.onPressAction: row.cancelRequested()

                        Rectangle {
                            anchors.fill: parent
                            radius: width / 2
                            color: cancelMouse.containsMouse ? Theme.errorContainer : "transparent"
                            Behavior on color {
                                enabled: Theme.motion
                                ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                            }
                        }

                        Glyph {
                            anchors.centerIn: parent
                            width: 10
                            height: 10
                            kind: "close"
                            tint: cancelMouse.containsMouse ? Theme.inkOnErrorContainer : root.faintColor
                        }

                        ToolTip { text: qsTr("取消") }

                        MouseArea {
                            id: cancelMouse
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: row.cancelRequested()
                        }
                    }
                }
            }

            Text {
                width: parent.width
                height: row.target !== "" ? implicitHeight : 0
                visible: row.target !== ""
                text: row.target
                color: root.faintColor
                font.pixelSize: Theme.typeMicro
                elide: Text.ElideMiddle
                textFormat: Text.PlainText
            }

            M3Progress {
                width: parent.width
                height: 12
                thickness: 4
                wavy: !row.paused && (row.indeterminate || row.pausable)
                animateWave: root.visible && !row.paused && (row.indeterminate || row.pausable)
                value: Math.max(0, Math.min(1, row.progress))
                indeterminate: row.indeterminate
                activeColor: row.paused ? Theme.outline : Theme.accent
            }
        }

        MouseArea {
            id: rowMouse
            anchors.fill: parent
            hoverEnabled: true
            acceptedButtons: Qt.NoButton
        }
    }
}
