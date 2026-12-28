pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// Material 2026 / M3 Expressive Floating Contextual Toolbar.
//
// Replaces the bottom-edge status-bar swap so the status strip (item counts,
// Git branch, filter chips, transfer chip, inspector toggle) never vanishes
// when the user selects files. The toolbar hovers centred above the listing's
// bottom edge as an elevated pill with one filled primary verb (`打开` in a
// folder, `还原` in the recycle bin), a clear-selection button, and
// width-adaptive secondary actions whose overflow stays reachable via `更多`.
Item {
    id: bar

    property int count: 0
    property string sizeText: ""
    property bool remote: false
    property bool clipboardReady: false
    /// "listing" (default) or "trash".
    property string mode: "listing"
    /// Logical visibility — drives the spring entrance/exit without dropping
    /// the bar out of the scene before the animation finishes.
    property bool shown: bar.count > 0
    /// Host surface width used to fold labels / secondary actions cleanly.
    property real availableWidth: bar.parent !== null ? bar.parent.width : 800

    signal actionRequested(string id)
    signal menuRequested(string kind, real x, real y)
    signal clearRequested()

    readonly property bool isTrash: bar.mode === "trash"
    readonly property bool compactIcons: bar.availableWidth < 520

    readonly property int layoutTier: {
        const room = bar.availableWidth - 180
        if (room >= 840)
            return 3
        if (room >= 700)
            return 2
        if (room >= 560)
            return 1
        return 0
    }

    readonly property var allItems: bar.isTrash
        ? [
            { id: "restore", label: qsTr("还原"), glyph: "undo", tier: 0,
              enabled: bar.count > 0 && !Workspace.busy, primary: true },
            { id: "restoreTo", label: qsTr("还原到…"), glyph: "folder", tier: 0,
              enabled: bar.count > 0 && !Workspace.busy },
            { id: "purge", label: qsTr("永久删除"), glyph: "trash", tier: 0,
              enabled: bar.count > 0 && !Workspace.busy, danger: true }
        ]
        : [
            { id: "open", label: qsTr("打开"), glyph: "external", tier: 0,
              enabled: bar.count > 0, primary: true },
            { id: "cut", label: qsTr("剪切"), glyph: "cut", tier: 0,
              enabled: bar.count > 0 },
            { id: "copy", label: qsTr("复制"), glyph: "copy", tier: 0,
              enabled: bar.count > 0 },
            { id: "paste", label: qsTr("粘贴"), glyph: "paste", tier: 1,
              enabled: bar.clipboardReady && !bar.remote },
            { id: "rename", label: bar.count > 1 ? qsTr("批量重命名") : qsTr("重命名"),
              glyph: "pencil", tier: 1,
              enabled: bar.count > 0 && !bar.remote },
            { id: "moveTo", label: qsTr("移动到…"), glyph: "folder", tier: 2,
              enabled: bar.count > 0 && !bar.remote },
            { id: "compareHashes", label: qsTr("比较哈希"), glyph: "check", tier: 1,
              visible: bar.count === 2 && !bar.remote,
              enabled: bar.count === 2 && !bar.remote },
            { id: "addToShelf", label: qsTr("暂存"), glyph: "plus", tier: 3,
              visible: !bar.remote,
              enabled: bar.count > 0 && !bar.remote },
            { id: "compress", label: qsTr("压缩"), glyph: "archive", tier: 3,
              enabled: bar.count > 0 && !bar.remote },
            { id: "tags", label: qsTr("标签"), glyph: "tag", tier: 2,
              enabled: bar.count > 0, menu: true },
            { id: "trash", label: qsTr("删除"), glyph: "trash", tier: 0,
              enabled: bar.count > 0, danger: true },
            { id: "more", label: qsTr("更多"), glyph: "more", tier: 0,
              enabled: bar.count > 0, menu: true }
        ]

    FontMetrics {
        id: labelMetrics
        font.family: Theme.uiFamily
        font.pixelSize: Theme.typeRow
        font.weight: Font.Normal
    }

    FontMetrics {
        id: primaryLabelMetrics
        font.family: Theme.uiFamily
        font.pixelSize: Theme.typeRow
        font.weight: Theme.weightStrong
    }

    FontMetrics {
        id: captionMetrics
        font.family: Theme.uiFamily
        font.pixelSize: Theme.typeCaption
        font.weight: Theme.weightStrong
    }

    readonly property string countLabel: qsTr("已选 %1").arg(bar.count)
    readonly property string countWithSizeLabel: bar.sizeText !== ""
        ? bar.countLabel + " · " + bar.sizeText : bar.countLabel

    function measureClearWidth(includeSize: bool): real {
        const text = includeSize ? bar.countWithSizeLabel : bar.countLabel
        return 16 + 11 + 5 + Math.ceil(captionMetrics.advanceWidth(text))
    }

    function measureButtonWidth(entry, showLabel: bool): real {
        if (!showLabel)
            return Theme.controlLg
        const metrics = entry.primary === true ? primaryLabelMetrics : labelMetrics
        const pad = entry.primary === true ? 24 : 18
        return 14 + 5 + Math.ceil(metrics.advanceWidth(entry.label)) + pad
    }

    // Measure actual button text widths so longer translations (English, Russian,
    // German, etc.) fold secondary actions into `更多` instead of clipping the
    // clear button on the left or `更多` on the right.
    readonly property var layoutPlan: {
        const maxBarWidth = Math.max(120, bar.availableWidth - 24)
        const maxRowWidth = maxBarWidth - 12
        const sepWidth = 4 + Theme.ruleWidth(Screen.devicePixelRatio) + 4
        const eligible = []
        for (let i = 0; i < bar.allItems.length; i += 1) {
            if (bar.allItems[i].visible !== false)
                eligible.push(bar.allItems[i])
        }

        function fits(list, includeSize, iconOnly) {
            let total = bar.measureClearWidth(includeSize) + sepWidth
            for (let i = 0; i < list.length; i += 1) {
                const entry = list[i]
                const showLabel = entry.primary === true || entry.id === "more" || !iconOnly
                total += bar.measureButtonWidth(entry, showLabel) + 4
            }
            return total <= maxRowWidth
        }

        function pickTier(tierLimit) {
            const out = []
            for (let i = 0; i < eligible.length; i += 1) {
                if (eligible[i].tier <= tierLimit)
                    out.push(eligible[i])
            }
            return out
        }

        const canShowSize = bar.sizeText !== "" && bar.availableWidth >= 760
        const sizeChoices = canShowSize ? [true, false] : [false]
        for (let s = 0; s < sizeChoices.length; s += 1) {
            const incSize = sizeChoices[s]
            for (let tier = 3; tier >= 0; tier -= 1) {
                const candidate = pickTier(tier)
                if (fits(candidate, incSize, false))
                    return { showSize: incSize, iconOnly: false, items: candidate }
            }
        }

        // Still wider than the pane: keep labels on primary/`more` and switch
        // secondary buttons to icons so they stay clickable without clipping.
        for (let tier = 3; tier >= 0; tier -= 1) {
            const candidate = pickTier(tier)
            if (fits(candidate, false, true))
                return { showSize: false, iconOnly: true, items: candidate }
        }

        // Extreme narrow fallback: keep only primary + essential trailing action.
        const essential = []
        for (let i = 0; i < eligible.length; i += 1) {
            const entry = eligible[i]
            if (entry.primary === true || entry.id === "more" || entry.id === "purge")
                essential.push(entry)
        }
        return { showSize: false, iconOnly: true, items: essential }
    }

    readonly property var visibleItems: bar.layoutPlan.items

    property real reveal: bar.shown ? 1 : 0
    Behavior on reveal {
        enabled: Theme.motion
        SpringAnimation {
            spring: Theme.springSpatialFast
            damping: Theme.dampSpatialFast
            epsilon: 0.01
        }
    }

    readonly property real slideY: (1 - Math.min(1, Math.max(0, bar.reveal))) * 16

    implicitWidth: Math.min(Math.max(120, bar.availableWidth - 24), pillRow.implicitWidth + 12)
    implicitHeight: Theme.floatingBarHeight
    width: implicitWidth
    height: Theme.floatingBarHeight
    visible: bar.shown || bar.reveal > 0.02
    opacity: Math.max(0, Math.min(1, bar.reveal))
    transform: Translate { y: Math.round(bar.slideY) }
    Accessible.ignored: !bar.shown

    // Soft elevated drop shadow halo so the pill floats clearly above rows.
    Rectangle {
        anchors.fill: plate
        anchors.topMargin: 3
        anchors.bottomMargin: -3
        anchors.leftMargin: -1
        anchors.rightMargin: -1
        radius: height / 2
        color: Theme.dark ? Qt.rgba(0, 0, 0, 0.34) : Qt.rgba(0.06, 0.09, 0.16, 0.14)
        Accessible.ignored: true
    }

    Rectangle {
        id: plate
        anchors.fill: parent
        radius: Theme.radiusToolbarFloat
        clip: true
        color: Theme.surfaceContainerHigh
        border.width: Theme.edgeWidth
        border.color: Theme.outlineVariant

        Row {
            id: pillRow
            anchors.centerIn: parent
            height: Theme.controlLg
            spacing: 4

            // Selection count + clear button (Esc twin)
            Rectangle {
                id: clearBtn
                height: Theme.controlLg
                width: clearRow.implicitWidth + 16
                radius: clearMouse.pressed ? Theme.radiusButtonPress : height / 2
                color: clearMouse.pressed ? Theme.ripple
                    : (clearMouse.containsMouse ? Theme.hover : "transparent")
                border.width: activeFocus ? 2 : 0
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

                InkRipple { id: clearRipple; radius: clearBtn.radius }

                activeFocusOnTab: bar.shown || activeFocus
                Accessible.role: Accessible.Button
                Accessible.name: qsTr("取消选择（已选 %n 项）", "", bar.count)
                Accessible.onPressAction: bar.clearRequested()
                Keys.onReturnPressed: { clearRipple.pulse(); bar.clearRequested() }
                Keys.onSpacePressed: { clearRipple.pulse(); bar.clearRequested() }

                Row {
                    id: clearRow
                    anchors.centerIn: parent
                    spacing: 5

                    Glyph {
                        anchors.verticalCenter: parent.verticalCenter
                        width: 11
                        height: 11
                        kind: "close"
                        tint: Theme.inkSecondary
                    }

                    Text {
                        anchors.verticalCenter: parent.verticalCenter
                        text: bar.layoutPlan.showSize
                            ? bar.countWithSizeLabel : bar.countLabel
                        color: Theme.ink
                        font.pixelSize: Theme.typeCaption
                        font.weight: Theme.weightStrong
                        font.features: { "tnum": 1 }
                        textFormat: Text.PlainText
                    }
                }

                ToolTip { text: qsTr("清空选区 (Esc)") }

                MouseArea {
                    id: clearMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onPressed: function (mouse) { clearRipple.burst(mouse.x, mouse.y) }
                    onReleased: clearRipple.release()
                    onCanceled: clearRipple.release()
                    onClicked: bar.clearRequested()
                }
            }

            Rectangle {
                anchors.verticalCenter: parent.verticalCenter
                width: Theme.ruleWidth(Screen.devicePixelRatio)
                height: 18
                color: Theme.hairline
            }

            Repeater {
                model: bar.visibleItems

                delegate: Rectangle {
                    id: actionBtn
                    required property var modelData

                    readonly property bool isPrimary: modelData.primary === true
                    readonly property bool isDanger: modelData.danger === true
                    readonly property bool isEnabled: modelData.enabled !== false
                    readonly property bool showLabel: isPrimary || modelData.id === "more"
                        || (!bar.compactIcons && !bar.layoutPlan.iconOnly)
                    readonly property bool pressed: actionMouse.pressed && isEnabled

                    height: Theme.controlLg
                    width: showLabel
                        ? (actionRow.implicitWidth + (isPrimary ? 24 : 18))
                        : Theme.controlLg
                    radius: pressed ? Theme.radiusButtonPress : height / 2
                    color: {
                        if (isPrimary)
                            return (pressed || actionMouse.containsMouse) && isEnabled
                                ? Theme.accentHover : Theme.accent
                        if (isDanger)
                            return (pressed || actionMouse.containsMouse) && isEnabled
                                ? Theme.errorContainer : "transparent"
                        return pressed && isEnabled ? Theme.selection
                            : (actionMouse.containsMouse && isEnabled ? Theme.hover : "transparent")
                    }
                    opacity: isEnabled ? 1 : 0.38
                    border.width: activeFocus ? 2 : 0
                    border.color: isPrimary ? Theme.inkOnAccent : Theme.accent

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

                    InkRipple {
                        id: actionRipple
                        radius: actionBtn.radius
                        color: actionBtn.isPrimary ? Theme.accentRipple : Theme.ripple
                    }

                    activeFocusOnTab: (bar.shown && isEnabled) || activeFocus
                    Accessible.role: Accessible.Button
                    Accessible.name: modelData.label
                    Accessible.onPressAction: actionBtn.trigger()
                    Keys.onReturnPressed: { actionRipple.pulse(); actionBtn.trigger() }
                    Keys.onEnterPressed: { actionRipple.pulse(); actionBtn.trigger() }
                    Keys.onSpacePressed: { actionRipple.pulse(); actionBtn.trigger() }

                    function trigger(): void {
                        if (!actionBtn.isEnabled)
                            return
                        if (actionBtn.modelData.menu === true) {
                            const point = actionBtn.mapToItem(null, 0, 0)
                            bar.menuRequested(actionBtn.modelData.id, point.x, point.y)
                        } else {
                            bar.actionRequested(actionBtn.modelData.id)
                        }
                    }

                    Row {
                        id: actionRow
                        anchors.centerIn: parent
                        spacing: 5

                        Glyph {
                            anchors.verticalCenter: parent.verticalCenter
                            width: 14
                            height: 14
                            kind: actionBtn.modelData.glyph
                            tint: actionBtn.isPrimary ? Theme.inkOnAccent
                                : (actionBtn.isDanger
                                    ? (actionMouse.containsMouse && actionBtn.isEnabled
                                        ? Theme.inkOnErrorContainer : Theme.danger)
                                    : Theme.inkSecondary)
                        }

                        Text {
                            anchors.verticalCenter: parent.verticalCenter
                            visible: actionBtn.showLabel
                            text: actionBtn.modelData.label
                            color: actionBtn.isPrimary ? Theme.inkOnAccent
                                : (actionBtn.isDanger
                                    ? (actionMouse.containsMouse && actionBtn.isEnabled
                                        ? Theme.inkOnErrorContainer : Theme.danger)
                                    : Theme.ink)
                            font.pixelSize: Theme.typeRow
                            font.weight: actionBtn.isPrimary ? Theme.weightStrong : Font.Normal
                            textFormat: Text.PlainText
                        }
                    }

                    ToolTip { text: actionBtn.modelData.label }

                    MouseArea {
                        id: actionMouse
                        anchors.fill: parent
                        enabled: actionBtn.isEnabled
                        hoverEnabled: true
                        cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                        onPressed: function (mouse) {
                            if (actionBtn.isEnabled)
                                actionRipple.burst(mouse.x, mouse.y)
                        }
                        onReleased: actionRipple.release()
                        onCanceled: actionRipple.release()
                        onClicked: actionBtn.trigger()
                    }
                }
            }
        }
    }
}
