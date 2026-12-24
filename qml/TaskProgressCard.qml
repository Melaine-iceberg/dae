pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import "Localize.js" as Localize

// Material 2026 Wrapped floating task progress card.
//
// Surfaces every long-running operation in one calm, glanceable place above
// the status strip: non-transfer commands (emptying Trash, permanent delete,
// move to Trash, restore, duplicate, compress, extract, batch rename, size
// walk) and queued/running transfers (copy, move, elevated transfer).
//
// Follows the desktop-calibrated M3 Expressive / Material 2026 Wrapped tokens:
// elevated container (`radiusControl: 16`), segmented inner task tiles
// (`radiusSegOuter: 12` / `radiusSegInner: 4`), tonal circular icon badge
// switching between the seven-shape morphing `M3Loader` (preparing / unknown
// total) and a crisp glyph (determinate / paused), tabular-numeral percentage
// pill, and a full-width wavy `M3Progress` with a live flowing wave while
// active that straightens out when paused or under reduced motion.
//
// A 220 ms arming delay keeps instant actions (single-file rename or delete)
// from flashing the card. Users can collapse it into the status strip and
// re-open it from the strip chip at any time; the next new batch re-arms it.
Item {
    id: root

    property real availableWidth: root.parent !== null ? root.parent.width : 800
    /// Controlled externally when the user clicks the collapsed status-strip
    /// pill. Resets to false automatically whenever a fresh task batch begins.
    property bool userCollapsed: false
    /// Armed once work has lasted past `showDelayMs` so fast ops never flash.
    property bool armed: false
    readonly property int showDelayMs: 220
    /// Maximum visible task segments inside the floating card before folding
    /// the remainder into a "view queue" footer row.
    readonly property int maxVisibleTasks: 2

    signal openQueueRequested(real x, real y)

    // QStringList exposes `.length` to QML; qmllint's type model does not.
    // qmllint disable missing-property
    readonly property int queuedCount: Workspace.queuedTransfers.length
    // qmllint enable missing-property
    readonly property int activeTransferCount: Workspace.transferCount
    readonly property int transferTotalCount: root.activeTransferCount + root.queuedCount
    readonly property bool hasOperation: Workspace.operationActive
    readonly property int totalTaskCount: (root.hasOperation ? 1 : 0) + root.transferTotalCount
    readonly property bool hasWork: root.totalTaskCount > 0

    readonly property bool shown: root.hasWork && root.armed && !root.userCollapsed

    // Mirror active transfer rows in place so 60 ms progress ticks never tear
    // down hovered Pause / Cancel buttons.
    ListModel { id: transferRows }

    readonly property string transfersJson: Workspace.transfersJson
    property bool transfersPending: true

    onTransfersJsonChanged: {
        if (root.hasWork) {
            root.transfersPending = false
            root.syncTransfers()
        } else {
            root.transfersPending = true
        }
    }

    // Snapshot the last non-transfer operation while the card fades out so the
    // exit transition keeps its height, dot tint, and completed readout
    // instead of collapsing to the bare header row.
    property bool cachedOpVisible: false
    property string cachedOpTitle: ""
    property string cachedOpSubtitle: ""
    property string cachedOpDetail: ""
    property string cachedOpGlyph: "clock"
    property bool cachedOpDestructive: false
    property bool cachedOpIndeterminate: false
    property real cachedOpProgress: 0
    property int cachedOpPercent: 0
    property bool cachedOpShowPercent: false

    readonly property bool opSegmentVisible: root.hasOperation
        || (!root.hasWork && root.reveal > 0.02 && root.cachedOpVisible)

    function snapshotOp(): void {
        if (!root.hasOperation)
            return
        root.cachedOpVisible = true
        root.cachedOpTitle = root.opTitle
        root.cachedOpSubtitle = root.opSubtitle
        root.cachedOpDetail = root.opDetail
        root.cachedOpGlyph = root.opGlyph
        root.cachedOpDestructive = root.opDestructive
        root.cachedOpIndeterminate = root.opIndeterminate
        root.cachedOpProgress = root.opProgress
        root.cachedOpPercent = root.opPercent
        root.cachedOpShowPercent = !root.opIndeterminate
    }

    onHasOperationChanged: {
        if (root.hasOperation)
            root.snapshotOp()
    }
    onOpTitleChanged: root.snapshotOp()
    onOpSubtitleChanged: root.snapshotOp()
    onOpDetailChanged: root.snapshotOp()
    onOpProgressChanged: root.snapshotOp()
    onOpIndeterminateChanged: root.snapshotOp()
    onOpDestructiveChanged: root.snapshotOp()
    onHasWorkChanged: {
        if (root.hasWork) {
            root.userCollapsed = false
            if (root.hasOperation)
                root.snapshotOp()
            if (root.transfersPending) {
                root.transfersPending = false
                root.syncTransfers()
            }
            showDelay.restart()
        } else {
            showDelay.stop()
            root.armed = false
            root.userCollapsed = false
        }
    }
    onRevealChanged: {
        if (!root.hasWork && root.reveal <= 0.02)
            root.cachedOpVisible = false
    }

    onShownChanged: {
        if (root.shown && root.transfersPending) {
            root.transfersPending = false
            root.syncTransfers()
        }
    }

    Component.onCompleted: {
        if (root.hasWork) {
            root.transfersPending = false
            root.syncTransfers()
            showDelay.restart()
        }
    }

    function expand(): void {
        root.userCollapsed = false
        if (root.hasWork && !root.armed)
            root.armed = true
    }

    function collapse(): void {
        root.userCollapsed = true
    }

    function syncTransfers(): void {
        let rows = []
        try {
            rows = JSON.parse(root.transfersJson)
        } catch (error) {
            rows = []
        }
        for (let i = transferRows.count - 1; i >= 0; i -= 1) {
            const id = transferRows.get(i).jobId
            if (!rows.some(row => row.jobId === id))
                transferRows.remove(i)
        }
        for (const row of rows) {
            let index = -1
            for (let i = 0; i < transferRows.count; i += 1) {
                if (transferRows.get(i).jobId === row.jobId) {
                    index = i
                    break
                }
            }
            if (index >= 0)
                transferRows.set(index, row)
            else
                transferRows.append(row)
        }
    }

    // ── Non-transfer operation snapshot ────────────────────────────────────
    readonly property string opRawTitle: {
        if (Workspace.progressTitle !== "")
            return Workspace.progressTitle
        return Workspace.progressLabel
    }
    readonly property string opTitle: root.opRawTitle !== ""
        ? Localize.message(root.opRawTitle) : qsTr("正在处理…")
    readonly property string opCurrent: {
        const label = Workspace.progressLabel
        if (label === "" || label === root.opRawTitle)
            return ""
        return label
    }
    readonly property string opKind: Workspace.progressKind
    readonly property real opDone: Workspace.progressDone
    readonly property real opTotal: Workspace.progressTotal
    readonly property bool opIndeterminate: root.opTotal <= 0
    readonly property real opProgress: root.opTotal > 0
        ? Math.max(0, Math.min(1, root.opDone / root.opTotal)) : 0
    readonly property int opPercent: Math.round(root.opProgress * 100)
    readonly property bool opDestructive: root.opKind === "delete"
        || root.opRawTitle.indexOf("Trash") >= 0
        || root.opRawTitle.indexOf("Deleting") >= 0
    readonly property string opGlyph: {
        const raw = root.opRawTitle
        if (raw.indexOf("Restoring") >= 0)
            return "undo"
        if (raw.indexOf("Trash") >= 0 || root.opKind === "delete" || raw.indexOf("Deleting") >= 0)
            return "trash"
        if (root.opKind === "compress" || raw.indexOf("Compressing") >= 0)
            return "archive"
        if (root.opKind === "extract" || raw.indexOf("Extracting") >= 0)
            return "extract"
        if (raw.indexOf("Renaming") >= 0)
            return "pencil"
        if (root.opKind === "copy" || raw.indexOf("Duplicating") >= 0)
            return "copy"
        if (root.opKind === "move")
            return "cut"
        if (root.opKind === "properties" || raw.indexOf("Calculating") >= 0)
            return "info"
        return "clock"
    }
    readonly property string opSubtitle: {
        if (root.opIndeterminate)
            return qsTr("正在准备…")
        if (root.opKind === "delete" || root.opKind === "properties")
            return Math.round(root.opDone) + " / " + Math.round(root.opTotal)
        return qsTr("正在处理…")
    }
    readonly property string opDetail: root.opCurrent

    // How many accepted transfer rows fit below the optional non-transfer op.
    readonly property int visibleTransferLimit: Math.max(0,
        root.maxVisibleTasks - (root.hasOperation ? 1 : 0))
    readonly property int displayedTransferCount: Math.min(transferRows.count, root.visibleTransferLimit)
    readonly property int displayedTaskCount: (root.hasOperation ? 1 : 0) + root.displayedTransferCount
    readonly property int hiddenTaskCount: Math.max(0, root.totalTaskCount - root.displayedTaskCount)

    // ── Motion & geometry ──────────────────────────────────────────────────
    property real reveal: root.shown ? 1 : 0
    Behavior on reveal {
        enabled: Theme.motion
        SpringAnimation {
            spring: Theme.springSpatialFast
            damping: Theme.dampSpatialFast
            epsilon: 0.01
        }
    }

    readonly property real slideY: (1 - Math.min(1, Math.max(0, root.reveal))) * 18
    readonly property real cardWidth: Math.min(344, Math.max(248, root.availableWidth - 24))

    width: root.cardWidth
    height: cardBody.implicitHeight + 20
    implicitWidth: root.cardWidth
    implicitHeight: height
    visible: root.shown || root.reveal > 0.02
    opacity: Math.max(0, Math.min(1, root.reveal))
    transform: Translate { y: Math.round(root.slideY) }

    Accessible.role: Accessible.Pane
    Accessible.name: qsTr("任务进度")
    Accessible.ignored: !root.shown

    Timer {
        id: showDelay
        repeat: false
        interval: root.showDelayMs
        onTriggered: {
            if (root.hasWork)
                root.armed = true
        }
    }

    // Dual-layer soft shadow halo matching FloatingActionBar elevation.
    Rectangle {
        anchors.fill: plate
        anchors.topMargin: 4
        anchors.bottomMargin: -4
        anchors.leftMargin: -1
        anchors.rightMargin: -1
        radius: Theme.radiusControl + 1
        color: Theme.dark ? Qt.rgba(0, 0, 0, 0.36) : Qt.rgba(0.06, 0.09, 0.16, 0.13)
        Accessible.ignored: true
    }

    Rectangle {
        id: plate
        anchors.fill: parent
        radius: Theme.radiusControl
        color: Theme.dark
            ? Qt.rgba(Theme.surfaceContainerHigh.r, Theme.surfaceContainerHigh.g,
                      Theme.surfaceContainerHigh.b, 0.96)
            : Qt.rgba(Theme.surfaceContainerHigh.r, Theme.surfaceContainerHigh.g,
                      Theme.surfaceContainerHigh.b, 0.98)
        border.width: Theme.edgeWidth
        border.color: Theme.glassEdge

        Column {
            id: cardBody
            x: 10
            y: 10
            width: parent.width - 20
            spacing: Theme.space100

            // ── Compact Wrapped header ─────────────────────────────────────
            Item {
                width: parent.width
                height: Theme.controlSm

                Row {
                    anchors.left: parent.left
                    anchors.leftMargin: 4
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 6

                    Rectangle {
                        anchors.verticalCenter: parent.verticalCenter
                        width: 6
                        height: 6
                        radius: 3
                        color: (root.hasOperation ? root.opDestructive : root.cachedOpDestructive)
                            && root.opSegmentVisible
                            ? Theme.error : Theme.accent
                    }

                    Text {
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("任务进度")
                        color: Theme.inkSecondary
                        font.family: Theme.uiFamily
                        font.pixelSize: Theme.typeMicro
                        font.weight: Theme.weightEmphasis
                        textFormat: Text.PlainText
                    }

                    Rectangle {
                        anchors.verticalCenter: parent.verticalCenter
                        visible: root.totalTaskCount > 1
                        width: countLabel.implicitWidth + 12
                        height: 18
                        radius: 9
                        color: Theme.secondaryContainer

                        Text {
                            id: countLabel
                            anchors.centerIn: parent
                            text: qsTr("%1 项").arg(root.totalTaskCount)
                            color: Theme.inkOnSecondaryContainer
                            font.family: Theme.monoFamily
                            font.pixelSize: Theme.typeMicro
                            font.weight: Theme.weightStrong
                            font.features: { "tnum": 1 }
                            textFormat: Text.PlainText
                        }
                    }
                }

                Row {
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 2

                    IconPill {
                        id: queueBtn
                        visible: root.transferTotalCount > 0
                        glyph: "list"
                        tip: qsTr("查看传输队列")
                        accessibleName: qsTr("查看传输队列")
                        onClicked: {
                            const point = queueBtn.mapToItem(null, 0, 0)
                            root.openQueueRequested(point.x, point.y)
                        }
                    }

                    IconPill {
                        glyph: "chevronDown"
                        tip: qsTr("收起到状态栏")
                        accessibleName: qsTr("收起任务进度")
                        onClicked: root.collapse()
                    }
                }
            }

            // ── Segmented M3 Expressive task tiles ─────────────────────────
            Column {
                width: parent.width
                spacing: Theme.space050

                TaskSegment {
                    visible: root.opSegmentVisible
                    width: parent.width
                    isFirst: true
                    isLast: root.displayedTransferCount === 0
                    title: root.hasOperation ? root.opTitle : root.cachedOpTitle
                    subtitle: root.hasOperation ? root.opSubtitle : root.cachedOpSubtitle
                    detail: root.hasOperation ? root.opDetail : root.cachedOpDetail
                    glyph: root.hasOperation ? root.opGlyph : root.cachedOpGlyph
                    destructive: root.hasOperation ? root.opDestructive : root.cachedOpDestructive
                    indeterminate: root.hasOperation ? root.opIndeterminate : root.cachedOpIndeterminate
                    progress: root.hasOperation ? root.opProgress : root.cachedOpProgress
                    percent: root.hasOperation ? root.opPercent : root.cachedOpPercent
                    paused: false
                    showPercent: root.hasOperation ? !root.opIndeterminate : root.cachedOpShowPercent
                    showPause: false
                    showCancel: false
                }

                Repeater {
                    model: transferRows

                    // Wrapper avoids shadowing `TaskSegment`'s own `percent` /
                    // `paused` properties with ListModel role properties.
                    Item {
                        id: transferDelegate
                        required property int index
                        required property var model

                        visible: transferDelegate.index < root.visibleTransferLimit
                        width: parent.width
                        height: transferSeg.height

                        TaskSegment {
                            id: transferSeg
                            width: parent.width
                            isFirst: !root.hasOperation && transferDelegate.index === 0
                            isLast: transferDelegate.index === root.displayedTransferCount - 1
                            title: Localize.message(transferDelegate.model.name)
                            subtitle: {
                                const m = transferDelegate.model
                                if (m.paused)
                                    return qsTr("已暂停")
                                if (!m.running)
                                    return qsTr("准备中")
                                const parts = []
                                if (m.speed !== "")
                                    parts.push(m.speed)
                                if (m.eta !== "" && m.eta !== undefined)
                                    parts.push(qsTr("剩余 %1").arg(m.eta))
                                if (parts.length > 0)
                                    return parts.join(" · ")
                                return qsTr("正在处理…")
                            }
                            detail: {
                                const m = transferDelegate.model
                                if (m.current !== "" && m.current !== undefined)
                                    return m.current
                                return m.target !== undefined ? m.target : ""
                            }
                            glyph: transferDelegate.model.cut ? "cut" : "copy"
                            destructive: false
                            indeterminate: !transferDelegate.model.paused
                                && (!transferDelegate.model.running || transferDelegate.model.total <= 0)
                            progress: Math.max(0, Math.min(1, transferDelegate.model.percent / 100))
                            percent: transferDelegate.model.percent
                            paused: transferDelegate.model.paused === true
                            showPercent: transferDelegate.model.running && transferDelegate.model.total > 0
                            showPause: transferDelegate.model.running === true
                            showCancel: true
                            onPauseToggled: {
                                if (transferDelegate.model.paused)
                                    Workspace.resumeTransfer(transferDelegate.model.jobId)
                                else
                                    Workspace.pauseTransfer(transferDelegate.model.jobId)
                            }
                            onCancelRequested: {
                                if (transferDelegate.model.running)
                                    Workspace.cancelTransfer(transferDelegate.model.jobId)
                                else
                                    Workspace.cancelConflict(transferDelegate.model.jobId)
                            }
                        }
                    }
                }
            }

            // ── Overflow queue pill ────────────────────────────────────────
            Rectangle {
                id: overflowPill
                visible: root.hiddenTaskCount > 0 && root.transferTotalCount > 0
                width: parent.width
                height: Theme.controlMd
                radius: overflowMouse.pressed ? Theme.radiusButtonPress : Theme.radiusSegOuter
                color: overflowMouse.pressed ? Theme.accentSoftStrong
                    : (overflowMouse.containsMouse ? Theme.secondaryContainer : Theme.inset)
                border.width: overflowPill.activeFocus ? 2 : 0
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

                InkRipple { id: overflowRipple; radius: overflowPill.radius }

                activeFocusOnTab: overflowPill.visible || overflowPill.activeFocus
                Accessible.role: Accessible.Button
                Accessible.name: qsTr("查看其余 %1 个任务").arg(root.hiddenTaskCount)
                Accessible.onPressAction: {
                    const point = overflowPill.mapToItem(null, 0, 0)
                    root.openQueueRequested(point.x, point.y)
                }
                Keys.onReturnPressed: {
                    overflowRipple.pulse()
                    const point = overflowPill.mapToItem(null, 0, 0)
                    root.openQueueRequested(point.x, point.y)
                }
                Keys.onSpacePressed: {
                    overflowRipple.pulse()
                    const point = overflowPill.mapToItem(null, 0, 0)
                    root.openQueueRequested(point.x, point.y)
                }

                Row {
                    anchors.centerIn: parent
                    spacing: 6

                    Text {
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("还有 %1 个任务 · 查看队列").arg(root.hiddenTaskCount)
                        color: overflowMouse.containsMouse
                            ? Theme.inkOnSecondaryContainer : Theme.inkSecondary
                        font.family: Theme.uiFamily
                        font.pixelSize: Theme.typeMicro
                        font.weight: Theme.weightStrong
                        font.features: { "tnum": 1 }
                        textFormat: Text.PlainText
                    }

                    Glyph {
                        anchors.verticalCenter: parent.verticalCenter
                        width: 11
                        height: 11
                        kind: "chevronRight"
                        tint: overflowMouse.containsMouse
                            ? Theme.inkOnSecondaryContainer : Theme.inkTertiary
                    }
                }

                MouseArea {
                    id: overflowMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onPressed: function (mouse) { overflowRipple.burst(mouse.x, mouse.y) }
                    onReleased: overflowRipple.release()
                    onCanceled: overflowRipple.release()
                    onClicked: {
                        const point = overflowPill.mapToItem(null, 0, 0)
                        root.openQueueRequested(point.x, point.y)
                    }
                }
            }
        }
    }

    component IconPill: Item {
        id: btn

        property string glyph: ""
        property string tip: ""
        property string accessibleName: ""
        property bool destructive: false
        signal clicked()

        width: Theme.controlSm
        height: Theme.controlSm

        activeFocusOnTab: btn.visible || btn.activeFocus
        Accessible.role: Accessible.Button
        Accessible.name: btn.accessibleName
        Accessible.onPressAction: btn.clicked()
        Keys.onReturnPressed: { btnRipple.pulse(); btn.clicked() }
        Keys.onSpacePressed: { btnRipple.pulse(); btn.clicked() }

        Rectangle {
            id: btnPlate
            anchors.fill: parent
            radius: btnMouse.pressed ? Theme.radiusButtonPress : height / 2
            color: btnMouse.pressed
                ? (btn.destructive ? Theme.errorContainer : Theme.ripple)
                : (btnMouse.containsMouse
                    ? (btn.destructive ? Theme.errorContainer : Theme.hover)
                    : "transparent")
            border.width: btn.activeFocus ? 2 : 0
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

            InkRipple { id: btnRipple; radius: btnPlate.radius }
        }

        Glyph {
            anchors.centerIn: parent
            width: 12
            height: 12
            kind: btn.glyph
            tint: btnMouse.containsMouse
                ? (btn.destructive ? Theme.inkOnErrorContainer : Theme.ink)
                : Theme.inkSecondary
        }

        ToolTip { text: btn.tip }

        MouseArea {
            id: btnMouse
            anchors.fill: parent
            hoverEnabled: true
            cursorShape: Qt.PointingHandCursor
            onPressed: function (mouse) { btnRipple.burst(mouse.x, mouse.y) }
            onReleased: btnRipple.release()
            onCanceled: btnRipple.release()
            onClicked: btn.clicked()
        }
    }

    component TaskSegment: Rectangle {
        id: seg

        property bool isFirst: true
        property bool isLast: true
        property string title: ""
        property string subtitle: ""
        property string detail: ""
        property string glyph: "clock"
        property bool destructive: false
        property bool indeterminate: false
        property real progress: 0
        property int percent: 0
        property bool paused: false
        property bool showPercent: false
        property bool showPause: false
        property bool showCancel: false

        signal pauseToggled()
        signal cancelRequested()

        readonly property color badgeFill: seg.paused
            ? Theme.surfaceContainerHighest
            : (seg.destructive ? Theme.errorContainer : Theme.primaryContainer)
        readonly property color badgeInk: seg.paused
            ? Theme.inkSecondary
            : (seg.destructive ? Theme.inkOnErrorContainer : Theme.inkOnPrimaryContainer)
        readonly property color activeWave: seg.paused
            ? Theme.outline
            : (seg.destructive ? Theme.error : Theme.accent)
        readonly property color trackFill: seg.destructive
            ? Theme.mix(Theme.error, Theme.surfaceContainerLow, Theme.dark ? 0.24 : 0.16)
            : Theme.secondaryContainer

        readonly property real topR: seg.isFirst ? Theme.radiusSegOuter : Theme.radiusSegInner
        readonly property real bottomR: seg.isLast ? Theme.radiusSegOuter : Theme.radiusSegInner

        height: segCol.implicitHeight + 20
        topLeftRadius: seg.topR
        topRightRadius: seg.topR
        bottomLeftRadius: seg.bottomR
        bottomRightRadius: seg.bottomR
        color: Theme.dark ? Theme.surfaceContainer : Theme.surfaceContainerLow

        Column {
            id: segCol
            x: 10
            y: 10
            width: parent.width - 20
            spacing: Theme.space100

            Item {
                width: parent.width
                height: Math.max(34, segTextCol.implicitHeight)

                // Tonal circular badge switching between morphing 7-shape
                // M3Loader (indeterminate) and semantic glyph (determinate / paused).
                Rectangle {
                    id: badge
                    anchors.left: parent.left
                    anchors.verticalCenter: parent.verticalCenter
                    width: 34
                    height: 34
                    radius: 17
                    color: seg.badgeFill

                    Behavior on color {
                        enabled: Theme.motion
                        ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                    }

                    M3Loader {
                        anchors.centerIn: parent
                        visible: seg.indeterminate && !seg.paused
                        width: 22
                        height: 22
                        color: seg.badgeInk
                        running: root.shown && seg.visible && seg.indeterminate && !seg.paused
                    }

                    Glyph {
                        anchors.centerIn: parent
                        visible: !seg.indeterminate || seg.paused
                        width: 16
                        height: 16
                        kind: seg.glyph
                        tint: seg.badgeInk
                    }
                }

                Column {
                    id: segTextCol
                    anchors.left: badge.right
                    anchors.leftMargin: 10
                    anchors.right: trailing.left
                    anchors.rightMargin: 8
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 2

                    Text {
                        width: parent.width
                        text: seg.title
                        color: Theme.ink
                        font.family: Theme.uiFamily
                        font.pixelSize: Theme.typeRow
                        font.weight: Theme.weightEmphasis
                        elide: Text.ElideMiddle
                        textFormat: Text.PlainText
                    }

                    Text {
                        width: parent.width
                        text: seg.subtitle
                        color: Theme.inkSecondary
                        font.family: Theme.uiFamily
                        font.pixelSize: Theme.typeMicro
                        font.features: { "tnum": 1 }
                        elide: Text.ElideRight
                        textFormat: Text.PlainText
                    }

                    Text {
                        width: parent.width
                        visible: seg.detail !== ""
                        text: seg.detail
                        color: Theme.inkTertiary
                        font.family: Theme.uiFamily
                        font.pixelSize: Theme.typeMicro
                        elide: Text.ElideMiddle
                        textFormat: Text.PlainText
                    }
                }

                Row {
                    id: trailing
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 4

                    Rectangle {
                        anchors.verticalCenter: parent.verticalCenter
                        visible: seg.showPercent
                        width: pctText.implicitWidth + 12
                        height: 20
                        radius: 10
                        color: seg.destructive ? Theme.errorContainer : Theme.secondaryContainer

                        Text {
                            id: pctText
                            anchors.centerIn: parent
                            text: seg.percent + "%"
                            color: seg.destructive
                                ? Theme.inkOnErrorContainer : Theme.inkOnSecondaryContainer
                            font.family: Theme.monoFamily
                            font.pixelSize: Theme.typeMicro
                            font.weight: Theme.weightEmphasis
                            font.features: { "tnum": 1 }
                            textFormat: Text.PlainText
                        }
                    }

                    IconPill {
                        anchors.verticalCenter: parent.verticalCenter
                        visible: seg.showPause
                        glyph: seg.paused ? "play" : "pause"
                        tip: seg.paused ? qsTr("继续") : qsTr("暂停")
                        accessibleName: (seg.paused ? qsTr("继续 ") : qsTr("暂停 ")) + seg.title
                        onClicked: seg.pauseToggled()
                    }

                    IconPill {
                        anchors.verticalCenter: parent.verticalCenter
                        visible: seg.showCancel
                        glyph: "close"
                        tip: qsTr("取消")
                        accessibleName: qsTr("取消 ") + seg.title
                        destructive: true
                        onClicked: seg.cancelRequested()
                    }
                }
            }

            M3Progress {
                width: parent.width
                height: 12
                thickness: 4
                wavy: !seg.paused
                animateWave: !seg.paused && root.shown && seg.visible
                indeterminate: seg.indeterminate
                value: seg.progress
                activeColor: seg.activeWave
                trackColor: seg.trackFill
            }
        }
    }
}
