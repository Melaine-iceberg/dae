pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// Persistent bottom status strip extracted from `ShellWindow.qml`.
Rectangle {
    id: statusBar

    property color chromeColor: Theme.chrome
    property string statusLabel: ""
    property real windowWidth: 1200
    property bool taskCardShown: false
    property bool taskCardCollapsed: false
    property bool statusCenterShown: false
    property bool gitPanelShown: false
    property bool gitVisible: false
    property string gitBranch: ""
    property bool gitDetached: false
    property bool folderActive: false
    property bool trashActive: false
    property bool filterActive: false
    property bool flattenActive: false
    property bool remoteLocation: false
    property bool inspectorVisible: false
    property bool terminalActive: false

    signal taskCardExpandRequested()
    signal clearClipboardRequested()
    signal transferQueueRequested(real x, real y)
    signal statusCenterRequested(real x, real y)
    signal gitPanelRequested(real x, real y)
    signal filterMenuRequested(real x, real y)
    signal toggleFlattenRequested()
    signal toggleShelfRequested()
    signal toggleInspectorRequested()
    signal toggleTerminalRequested()

    // Persistent status strip: selection actions now float above the
    // listing in `FloatingActionBar`, so counts, Git status, filters,
    // transfers and pane switches remain visible at all times.
    height: Theme.shellStatus
    clip: true
    enabled: true
    Accessible.ignored: false
    color: statusBar.chromeColor

    // A hairline instead of a colour step: the strip is the same surface
    // as the path bar above, and two shades of chrome would read as a
    // third region rather than as the bottom of the window.
    Rectangle {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        height: Theme.ruleWidth(Screen.devicePixelRatio)
        color: Theme.hairline
    }

    /// The shared operation's bar. Everything the shell runs that is not
    /// a transfer — a delete, a trash purge, an extraction, a size walk —
    /// reports into `progressDone` / `progressTotal`, and until now only
    /// its caption reached the strip: a purge said what it was doing but
    /// never how much was left. The bottom edge is the track, so the bar
    /// takes no horizontal room and cannot push the transfer chip or the
    /// pane switches aside on a narrow window.
    M3Progress {
        id: operationLine

        /// Held back for a blink, the same rule the listing's loading
        /// line follows: a rename or a single-file delete finishes
        /// inside it and must not flash a bar. Shown only when the
        /// floating `TaskProgressCard` is collapsed or not yet shown.
        property bool armed: false
        readonly property real total: Workspace.progressTotal
        readonly property real done: Workspace.progressDone
        /// No total yet — the operation is still working out how much
        /// work there is (a trash purge lists the bin first) — so the
        /// segment sweeps instead of sitting at zero.
        readonly property bool pending: operationLine.total <= 0

        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        height: 6
        visible: (operationLine.armed || statusBar.taskCardCollapsed)
            && Workspace.operationActive && !statusBar.taskCardShown
        thickness: 2.5
        wavy: true
        animateWave: operationLine.visible
        value: operationLine.pending ? 0
            : Math.max(0, Math.min(1, operationLine.done / operationLine.total))
        indeterminate: operationLine.pending
        z: 5

        Timer {
            repeat: false
            interval: 220
            running: Workspace.operationActive && !statusBar.taskCardShown
            onTriggered: operationLine.armed = true
        }

        Connections {
            target: Workspace

            function onOperationActiveChanged() {
                if (!Workspace.operationActive)
                    operationLine.armed = false
            }
        }
    }

    // ── Left: what the listing holds ──────────────────────────────
    Text {
        id: statusText
        x: 12
        anchors.verticalCenter: parent.verticalCenter
        text: statusBar.statusLabel
        color: Theme.inkSecondary
        font.family: Theme.uiFamily
        font.pixelSize: Theme.typeCaption
        font.features: { "tnum": 1 }
        elide: Text.ElideRight
        Accessible.role: Accessible.StaticText
        Accessible.name: text
        width: Math.min(implicitWidth,
            Math.max(0, statusRight.x - x - 12))
    }

    // Restore chip when the user collapsed the floating progress card
    // during a non-transfer operation (emptying Trash, delete, etc.).
    Rectangle {
        id: operationChip
        anchors.left: statusText.right
        anchors.leftMargin: 10
        anchors.verticalCenter: parent.verticalCenter
        visible: Workspace.operationActive && statusBar.taskCardCollapsed
        width: opChipRow.implicitWidth + 16
        height: Theme.controlSm
        radius: opChipMouse.pressed ? Theme.radiusButtonPress : height / 2
        color: opChipMouse.pressed ? Theme.accentSoftStrong
            : (opChipMouse.containsMouse ? Theme.secondaryContainer : Theme.surfaceContainer)
        border.width: operationChip.activeFocus ? 2 : 1
        border.color: operationChip.activeFocus ? Theme.accent : Theme.outlineVariant

        Behavior on color {
            enabled: Theme.motion
            ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
        }
        Behavior on radius {
            enabled: Theme.motion
            SpringAnimation {
                spring: Theme.springSpatialFast
                damping: Theme.dampSpatialFast
                epsilon: 0.25
            }
        }

        InkRipple { id: opChipRipple; radius: operationChip.radius }

        activeFocusOnTab: operationChip.visible || operationChip.activeFocus
        Keys.onReturnPressed: { opChipRipple.pulse(); statusBar.taskCardExpandRequested() }
        Keys.onEnterPressed: { opChipRipple.pulse(); statusBar.taskCardExpandRequested() }
        Keys.onSpacePressed: { opChipRipple.pulse(); statusBar.taskCardExpandRequested() }

        Accessible.role: Accessible.Button
        Accessible.name: qsTr("展开任务进度卡片")
        Accessible.onPressAction: statusBar.taskCardExpandRequested()

        Row {
            id: opChipRow
            anchors.centerIn: parent
            spacing: 6

            M3Loader {
                anchors.verticalCenter: parent.verticalCenter
                visible: Workspace.progressTotal <= 0
                width: 13
                height: 13
                color: opChipMouse.containsMouse
                    ? Theme.inkOnSecondaryContainer : Theme.accent
                running: operationChip.visible && Workspace.progressTotal <= 0
            }

            M3Progress {
                anchors.verticalCenter: parent.verticalCenter
                visible: Workspace.progressTotal > 0
                width: 36
                height: 8
                thickness: 2
                wavy: true
                animateWave: operationChip.visible && Workspace.progressTotal > 0
                value: Workspace.progressTotal > 0
                    ? Math.max(0, Math.min(1, Workspace.progressDone / Workspace.progressTotal))
                    : 0
            }

            Text {
                anchors.verticalCenter: parent.verticalCenter
                text: qsTr("任务进度")
                color: opChipMouse.containsMouse
                    ? Theme.inkOnSecondaryContainer : Theme.inkSecondary
                font.pixelSize: Theme.typeMicro
                font.weight: Theme.weightStrong
                textFormat: Text.PlainText
            }
        }

        ToolTip { text: qsTr("展开任务进度") }

        MouseArea {
            id: opChipMouse
            anchors.fill: parent
            hoverEnabled: true
            cursorShape: Qt.PointingHandCursor
            onPressed: function (mouse) { opChipRipple.burst(mouse.x, mouse.y) }
            onReleased: opChipRipple.release()
            onCanceled: opChipRipple.release()
            onClicked: statusBar.taskCardExpandRequested()
        }
    }

    /// What is on the clipboard, while something is. The in-app
    /// clipboard outlives the menu that filled it, so the footer is the
    /// only place that says a paste is still possible — and, per
    /// §10.5, the place to clear it.
    Rectangle {
        id: clipboardChip
        anchors.left: operationChip.visible ? operationChip.right : statusText.right
        anchors.leftMargin: 10
        anchors.verticalCenter: parent.verticalCenter
        visible: Workspace.clipboardMode !== "" && statusBar.windowWidth > 900
        width: clipboardRow.implicitWidth + 16
        height: Theme.controlSm
        radius: clipboardMouse.pressed ? Theme.radiusButtonPress : height / 2
        color: clipboardMouse.pressed ? Theme.accentSoftStrong
            : (clipboardMouse.containsMouse ? Theme.accentSoft : Theme.secondaryContainer)
        border.width: clipboardChip.activeFocus ? 2 : 0
        border.color: Theme.accent

        Behavior on color {
            enabled: Theme.motion
            ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
        }
        Behavior on radius {
            enabled: Theme.motion
            SpringAnimation {
                spring: Theme.springSpatialFast
                damping: Theme.dampSpatialFast
                epsilon: 0.25
            }
        }

        InkRipple { id: clipboardRipple; radius: clipboardChip.radius }

        activeFocusOnTab: clipboardChip.visible || clipboardChip.activeFocus
        Keys.onReturnPressed: { clipboardRipple.pulse(); statusBar.clearClipboardRequested() }
        Keys.onEnterPressed: { clipboardRipple.pulse(); statusBar.clearClipboardRequested() }
        Keys.onSpacePressed: { clipboardRipple.pulse(); statusBar.clearClipboardRequested() }

        Accessible.role: Accessible.Button
        Accessible.name: qsTr("剪贴板 %n 项，点击清空", "", clipboardCount)
        Accessible.onPressAction: statusBar.clearClipboardRequested()

        /// QStringList exposes `.length` to QML; qmllint's type model
        /// does not (same caveat as the transfer chip).
        // qmllint disable missing-property
        readonly property int clipboardCount: Workspace.clipboardPaths.length
        // qmllint enable missing-property

        Row {
            id: clipboardRow
            anchors.centerIn: parent
            spacing: 5

            Glyph {
                anchors.verticalCenter: parent.verticalCenter
                width: 11
                height: 11
                kind: Workspace.clipboardMode === "cut" ? "cut" : "copy"
                tint: Theme.inkOnSecondaryContainer
            }

            Text {
                anchors.verticalCenter: parent.verticalCenter
                text: qsTr("剪贴板") + " " + clipboardChip.clipboardCount
                    + " · " + (Workspace.clipboardMode === "cut"
                               ? qsTr("剪切") : qsTr("复制"))
                color: Theme.inkOnSecondaryContainer
                font.pixelSize: Theme.typeMicro
                font.weight: Theme.weightStrong
                font.features: { "tnum": 1 }
                textFormat: Text.PlainText
            }

            Glyph {
                anchors.verticalCenter: parent.verticalCenter
                width: 9
                height: 9
                kind: "close"
                tint: Theme.inkOnSecondaryContainer
                opacity: clipboardMouse.containsMouse ? 1 : 0.65
            }
        }

        ToolTip { text: qsTr("清空剪贴板") }

        MouseArea {
            id: clipboardMouse
            anchors.fill: parent
            hoverEnabled: true
            cursorShape: Qt.PointingHandCursor
            onPressed: function (mouse) { clipboardRipple.burst(mouse.x, mouse.y) }
            onReleased: clipboardRipple.release()
            onCanceled: clipboardRipple.release()
            onClicked: statusBar.clearClipboardRequested()
        }
    }

    // ── Centre: the running transfer ──────────────────────────────
    // The capsule is shared with the action bar (TransferChip.qml):
    // both footer states must keep the queue's only door visible, and
    // a paste is exactly what a selection leads to.
    TransferChip {
        id: statusTransfer
        anchors.verticalCenter: parent.verticalCenter
        x: Math.max(clipboardChip.visible
                ? clipboardChip.x + clipboardChip.width + 12
                : (operationChip.visible
                    ? operationChip.x + operationChip.width + 12
                    : statusText.x + statusText.width + 12),
            (parent.width - width) / 2)
        visible: statusTransfer.count > 0
            && statusTransfer.x + statusTransfer.width < statusRight.x - 8
        onOpenRequested: function (x, y) { statusBar.transferQueueRequested(x, y) }
    }

    // ── Right: repository and pane switches ───────────────────────
    Row {
        id: statusRight
        anchors.right: parent.right
        anchors.rightMargin: 8
        anchors.verticalCenter: parent.verticalCenter
        spacing: 2

        // The status center's door. The badge is the unread failure
        // count; opening the panel clears it, the rows stay until the
        // user clears the history.
        Item {
            id: historyChip
            width: historyRow.implicitWidth + 12
            height: Theme.controlSm
            visible: Workspace.operationCount > 0

            Accessible.role: Accessible.Button
            Accessible.name: Workspace.failureCount > 0
                ? qsTr("状态中心，%n 项失败", "", Workspace.failureCount)
                : qsTr("状态中心")
            Accessible.onPressAction: historyChip.openPanel()

            activeFocusOnTab: historyChip.visible || historyChip.activeFocus
            Keys.onReturnPressed: historyChip.openPanel()
            Keys.onSpacePressed: historyChip.openPanel()

            function openPanel() {
                const point = historyChip.mapToItem(null, 0, 0)
                statusBar.statusCenterRequested(point.x, point.y)
            }

            Rectangle {
                id: historyPlate
                anchors.fill: parent
                radius: historyMouse.pressed ? Theme.radiusButtonPress : height / 2
                color: statusBar.statusCenterShown ? Theme.secondaryContainer
                    : (historyMouse.containsMouse ? Theme.hover : "transparent")
                border.width: historyChip.activeFocus ? 2 : 0
                border.color: Theme.accent

                Behavior on color {
                    enabled: Theme.motion
                    ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                }
                Behavior on radius {
                    enabled: Theme.motion
                    SpringAnimation { spring: Theme.springSpatialFast; damping: Theme.dampSpatialFast; epsilon: 0.25 }
                }

                InkRipple { id: historyRipple; radius: historyPlate.radius }
            }

            Row {
                id: historyRow
                anchors.centerIn: parent
                spacing: 4

                Glyph {
                    anchors.verticalCenter: parent.verticalCenter
                    kind: "clock"
                    implicitWidth: 12
                    implicitHeight: 12
                    tint: Workspace.failureCount > 0 ? Theme.danger
                        : (statusBar.statusCenterShown ? Theme.inkOnSecondaryContainer : Theme.inkSecondary)
                }

                Text {
                    visible: Workspace.failureCount > 0
                    anchors.verticalCenter: parent.verticalCenter
                    text: Workspace.failureCount
                    color: Theme.danger
                    font.pixelSize: Theme.typeMicro
                    font.family: Theme.monoFamily
                }
            }

            ToolTip { text: qsTr("状态中心") }

            MouseArea {
                id: historyMouse
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onPressed: function (mouse) { historyRipple.burst(mouse.x, mouse.y) }
                onReleased: historyRipple.release()
                onCanceled: historyRipple.release()
                onClicked: historyChip.openPanel()
            }
        }

        // The branch is a name, not a pill: the colour in this bar
        // belongs to the signal and to nothing else.
        Item {
            id: gitStatus
            width: gitStatusRow.implicitWidth + 14
            height: Theme.controlSm
            visible: statusBar.gitVisible && statusBar.windowWidth >= 900

            Accessible.role: Accessible.Button
            Accessible.name: qsTr("分支 %1，打开分支面板")
                .arg(statusBar.gitBranch)
            Accessible.onPressAction: gitStatus.openPanel()

            activeFocusOnTab: gitStatus.visible || gitStatus.activeFocus
            Keys.onReturnPressed: { gitRipple.pulse(); gitStatus.openPanel() }
            Keys.onSpacePressed: { gitRipple.pulse(); gitStatus.openPanel() }

            function openPanel(): void {
                const point = gitStatus.mapToItem(null, 0, 0)
                statusBar.gitPanelRequested(point.x, point.y)
            }

            Rectangle {
                id: gitPlate
                anchors.fill: parent
                radius: gitStatusMouse.pressed ? Theme.radiusButtonPress : height / 2
                color: statusBar.gitPanelShown ? Theme.secondaryContainer
                    : (gitStatusMouse.containsMouse ? Theme.hover : "transparent")
                border.width: gitStatus.activeFocus ? 2 : 0
                border.color: Theme.accent

                Behavior on color {
                    enabled: Theme.motion
                    ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                }
                Behavior on radius {
                    enabled: Theme.motion
                    SpringAnimation { spring: Theme.springSpatialFast; damping: Theme.dampSpatialFast; epsilon: 0.25 }
                }

                InkRipple { id: gitRipple; radius: gitPlate.radius }
            }

            Row {
                id: gitStatusRow
                anchors.centerIn: parent
                spacing: 4

                Glyph {
                    anchors.verticalCenter: parent.verticalCenter
                    kind: "branch"
                    implicitWidth: 12
                    implicitHeight: 12
                    tint: statusBar.gitPanelShown ? Theme.inkOnSecondaryContainer : Theme.inkSecondary
                }

                Text {
                    anchors.verticalCenter: parent.verticalCenter
                    width: Math.min(implicitWidth, 120)
                    text: statusBar.gitBranch
                    color: statusBar.gitPanelShown ? Theme.inkOnSecondaryContainer
                        : (statusBar.gitDetached
                            ? Theme.inkTertiary : Theme.inkSecondary)
                    font.family: Theme.monoFamily
                    font.pixelSize: Theme.typeMicro
                    textFormat: Text.PlainText
                    elide: Text.ElideMiddle
                }
            }

            ToolTip { text: qsTr("Git 分支与状态") }

            MouseArea {
                id: gitStatusMouse
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onPressed: function (mouse) { gitRipple.burst(mouse.x, mouse.y) }
                onReleased: gitRipple.release()
                onCanceled: gitRipple.release()
                onClicked: gitStatus.openPanel()
            }
        }

        Rectangle {
            width: Theme.ruleWidth(Screen.devicePixelRatio)
            height: 12
            anchors.verticalCenter: parent.verticalCenter
            color: Theme.hairline
            visible: gitStatus.visible
        }

        // §7.3.3: tags, filters and the sidebar are status-bar
        // entries, not view-menu secrets. They only make sense over a
        // real listing, so the overview, a space and the bin keep
        // their own footers.
        StatusChip {
            id: filtersStatus
            label: qsTr("已筛选")
            glyph: "filter"
            checked: true
            visible: statusBar.folderActive && statusBar.filterActive
            onActivated: {
                const point = filtersStatus.mapToItem(null, 0, 0)
                statusBar.filterMenuRequested(point.x, point.y)
            }
        }

        StatusChip {
            id: flattenStatus
            label: qsTr("压平")
            glyph: "branch"
            checked: statusBar.flattenActive
            visible: statusBar.folderActive && !statusBar.remoteLocation
            onActivated: statusBar.toggleFlattenRequested()
        }

        StatusChip {
            id: shelfStatus
            label: ShelfStore.count > 0
                ? qsTr("暂存篮 (%1)").arg(ShelfStore.count)
                : qsTr("暂存篮")
            glyph: "plus"
            checked: ShelfStore.panelOpen
            visible: ShelfStore.count > 0 || ShelfStore.panelOpen
            onActivated: statusBar.toggleShelfRequested()
        }

        Rectangle {
            width: Theme.ruleWidth(Screen.devicePixelRatio)
            height: 12
            anchors.verticalCenter: parent.verticalCenter
            color: Theme.hairline
            visible: filtersStatus.visible || flattenStatus.visible || shelfStatus.visible
        }

        Item {
            id: inspectorToggle
            width: inspectorToggleRow.implicitWidth + 12
            height: Theme.controlSm
            visible: statusBar.folderActive || statusBar.trashActive

            Accessible.role: Accessible.Button
            Accessible.name: statusBar.inspectorVisible ? qsTr("隐藏检查器") : qsTr("显示检查器")

            /// The status bar closes the tab chain, so its two pane
            /// switches are the last stops: Enter flips them the way a
            /// click does.
            activeFocusOnTab: inspectorToggle.visible || inspectorToggle.activeFocus
            Keys.onReturnPressed: statusBar.toggleInspectorRequested()
            Keys.onSpacePressed: statusBar.toggleInspectorRequested()

            Rectangle {
                anchors.fill: parent
                visible: inspectorToggle.activeFocus
                color: "transparent"
                border.width: 1
                border.color: Theme.accent
                radius: Theme.radiusSm
            }

            Rectangle {
                anchors.fill: parent
                radius: Theme.radiusSm
                color: inspectorToggleMouse.containsMouse
                    ? Theme.hover : "transparent"
            }

            Row {
                id: inspectorToggleRow
                anchors.centerIn: parent
                spacing: 4

                Glyph {
                    anchors.verticalCenter: parent.verticalCenter
                    kind: "panel"
                    implicitWidth: 14
                    implicitHeight: 14
                    tint: statusBar.inspectorVisible ? Theme.ink : Theme.inkTertiary
                }

                Text {
                    anchors.verticalCenter: parent.verticalCenter
                    text: qsTr("检查器")
                    visible: statusBar.windowWidth >= 720
                    color: statusBar.inspectorVisible ? Theme.ink : Theme.inkTertiary
                    font.pixelSize: Theme.typeMicro
                }
            }

            MouseArea {
                id: inspectorToggleMouse
                anchors.fill: parent
                hoverEnabled: true
                onClicked: statusBar.toggleInspectorRequested()
            }
        }

        Item {
            id: terminalToggle
            width: terminalToggleRow.implicitWidth + 12
            height: Theme.controlSm
            visible: statusBar.folderActive
            opacity: statusBar.remoteLocation ? 0.35 : 1

            Accessible.role: Accessible.Button
            Accessible.name: statusBar.terminalActive ? qsTr("隐藏终端") : qsTr("显示终端")

            activeFocusOnTab: (terminalToggle.visible && !statusBar.remoteLocation) || terminalToggle.activeFocus
            Keys.onReturnPressed: statusBar.toggleTerminalRequested()
            Keys.onSpacePressed: statusBar.toggleTerminalRequested()

            Rectangle {
                anchors.fill: parent
                visible: terminalToggle.activeFocus
                color: "transparent"
                border.width: 1
                border.color: Theme.accent
                radius: Theme.radiusSm
            }

            Rectangle {
                anchors.fill: parent
                radius: Theme.radiusSm
                color: terminalToggleMouse.containsMouse
                    ? Theme.hover : "transparent"
            }

            Row {
                id: terminalToggleRow
                anchors.centerIn: parent
                spacing: 4

                Glyph {
                    anchors.verticalCenter: parent.verticalCenter
                    kind: "terminal"
                    implicitWidth: 14
                    implicitHeight: 14
                    tint: statusBar.terminalActive ? Theme.ink : Theme.inkTertiary
                }

                Text {
                    anchors.verticalCenter: parent.verticalCenter
                    text: qsTr("终端")
                    visible: statusBar.windowWidth >= 720
                    color: statusBar.terminalActive ? Theme.ink : Theme.inkTertiary
                    font.pixelSize: Theme.typeMicro
                }
            }

            MouseArea {
                id: terminalToggleMouse
                anchors.fill: parent
                hoverEnabled: true
                enabled: !statusBar.remoteLocation
                onClicked: statusBar.toggleTerminalRequested()
            }
        }
    }

    /// (`M3Chip.qml`) rather than growing a third copy: outlined at rest, a
    /// filled container when on. A status chip's mark is its identity, so an
    /// active one keeps the mark and takes the strong weight instead of the
    /// check.
    component StatusChip: M3Chip {
        id: chip

        property bool checked: false

        signal activated()

        height: Theme.controlSm
        pill: true
        active: chip.checked
        checkWhenActive: false
        /// Keep the tab stop while it has focus: flipping the binding to false
        /// on the focused item is the one transition Qt refuses.
        activeFocusOnTab: chip.visible || chip.activeFocus
        onClicked: chip.activated()
    }

}
