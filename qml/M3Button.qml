pragma ComponentBehavior: Bound
import QtQuick

// Unified Material 2026 / M3 Expressive desktop button primitive.
//
// Replaces the shell's competing button copies (DialogButton, EmptyState's
// TextButton, TrashView's ActionButton) with one surface: six variants
// (`filled`, `tonal`, `outlined`, `text`, `danger`, `icon`), three desktop
// sizes (`sm` 24 / `md` 28 / `lg` 32), pointer-originated `InkRipple`, 2 px
// `primary` focus ring, full keyboard support, and Expressive corner morphing
// on pointer press (capsule -> `Theme.radiusButtonPress`).
Rectangle {
    id: root

    property string label: ""
    property string glyph: ""
    property string trailingGlyph: ""
    /// "filled" | "tonal" | "outlined" | "text" | "danger" | "quiet" | "primary" | "icon"
    /// (`quiet` and `primary` remain accepted as aliases of `outlined` / `filled`.)
    property string variant: "tonal"
    /// "sm" (24 dp, 12 px) | "md" (28 dp, 12 px) | "lg" (32 dp, 13 px)
    property string size: "lg"
    property bool focused: false
    property bool reusing: false
    property bool selected: false
    property string tip: ""
    property int glyphSize: root.size === "sm" ? 13 : 15
    /// Overrides the resting radius when a caller wants asymmetric connected corners.
    property real cornerOverride: -1
    property real topLeftCorner: -1
    property real topRightCorner: -1
    property real bottomLeftCorner: -1
    property real bottomRightCorner: -1

    signal clicked()

    readonly property string normVariant: {
        if (root.variant === "primary")
            return "filled"
        if (root.variant === "quiet")
            return "outlined"
        return root.variant
    }
    readonly property bool isFilled: root.normVariant === "filled"
    readonly property bool isDanger: root.normVariant === "danger"
    readonly property bool isTonal: root.normVariant === "tonal"
    readonly property bool isOutlined: root.normVariant === "outlined"
    readonly property bool isText: root.normVariant === "text"
    readonly property bool isIcon: root.normVariant === "icon"
    readonly property bool pressed: buttonMouse.pressed && root.enabled
    readonly property bool hovered: buttonMouse.containsMouse && root.enabled

    readonly property int targetHeight: root.size === "sm" ? Theme.controlSm
        : (root.size === "md" ? Theme.controlMd : Theme.controlLg)
    readonly property int labelSize: root.size === "lg" ? Theme.typeRow : Theme.typeCaption
    readonly property int horizPad: root.size === "sm" ? 10 : (root.size === "md" ? 14 : 18)

    readonly property real baseRadius: root.cornerOverride >= 0
        ? root.cornerOverride : (root.height / 2)
    readonly property real animatedRadius: root.pressed
        ? Math.min(root.baseRadius, Theme.radiusButtonPress) : root.baseRadius

    readonly property color fillColor: {
        if (root.isDanger)
            return root.pressed || root.hovered ? Theme.dangerSolidHover : Theme.dangerSolid
        if (root.isFilled)
            return root.pressed || root.hovered ? Theme.accentHover : Theme.accent
        if (root.isTonal || root.selected)
            return root.pressed || root.hovered
                ? Theme.mix(Theme.inkOnSecondaryContainer, Theme.secondaryContainer, Theme.dark ? 0.12 : 0.08)
                : Theme.secondaryContainer
        if (root.isOutlined)
            return root.pressed || root.hovered || root.focused || root.activeFocus
                ? Qt.rgba(Theme.accent.r, Theme.accent.g, Theme.accent.b, 0.08)
                : "transparent"
        return root.pressed || root.hovered ? Theme.hover : "transparent"
    }

    readonly property color contentInk: {
        if (root.isDanger)
            return Theme.inkOnDanger
        if (root.isFilled)
            return Theme.inkOnAccent
        if (root.isTonal || root.selected)
            return Theme.inkOnSecondaryContainer
        if (root.isOutlined || root.isText)
            return Theme.accent
        return root.hovered ? Theme.ink : Theme.inkSecondary
    }

    activeFocusOnTab: root.enabled || root.activeFocus
    Keys.onReturnPressed: if (root.enabled) { buttonRipple.pulse(); root.clicked() }
    Keys.onEnterPressed: if (root.enabled) { buttonRipple.pulse(); root.clicked() }
    Keys.onSpacePressed: if (root.enabled) { buttonRipple.pulse(); root.clicked() }

    implicitWidth: root.isIcon
        ? root.targetHeight
        : Math.max(root.size === "sm" ? 54 : 68, contentRow.implicitWidth + root.horizPad * 2)
    implicitHeight: root.targetHeight
    opacity: root.enabled ? 1 : 0.38

    topLeftRadius: root.pressed ? Math.min(root.targetHeight / 2, Theme.radiusButtonPress)
        : (root.topLeftCorner >= 0 ? root.topLeftCorner : root.animatedRadius)
    topRightRadius: root.pressed ? Math.min(root.targetHeight / 2, Theme.radiusButtonPress)
        : (root.topRightCorner >= 0 ? root.topRightCorner : root.animatedRadius)
    bottomLeftRadius: root.pressed ? Math.min(root.targetHeight / 2, Theme.radiusButtonPress)
        : (root.bottomLeftCorner >= 0 ? root.bottomLeftCorner : root.animatedRadius)
    bottomRightRadius: root.pressed ? Math.min(root.targetHeight / 2, Theme.radiusButtonPress)
        : (root.bottomRightCorner >= 0 ? root.bottomRightCorner : root.animatedRadius)

    color: root.fillColor
    border.width: (root.focused || root.activeFocus) ? 2 : (root.isOutlined ? 1 : 0)
    border.color: {
        if (root.focused || root.activeFocus) {
            if (root.isFilled)
                return Theme.inkOnAccent
            if (root.isDanger)
                return Theme.inkOnDanger
            return Theme.accent
        }
        return Theme.outlineVariant
    }

    Behavior on color {
        enabled: Theme.motion && !root.reusing
        ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
    }
    Behavior on topLeftRadius {
        enabled: Theme.motion && !root.reusing
        SpringAnimation {
            spring: Theme.springSpatialFast
            damping: Theme.dampSpatialFast
            epsilon: 0.25
        }
    }
    Behavior on topRightRadius {
        enabled: Theme.motion && !root.reusing
        SpringAnimation {
            spring: Theme.springSpatialFast
            damping: Theme.dampSpatialFast
            epsilon: 0.25
        }
    }
    Behavior on bottomLeftRadius {
        enabled: Theme.motion && !root.reusing
        SpringAnimation {
            spring: Theme.springSpatialFast
            damping: Theme.dampSpatialFast
            epsilon: 0.25
        }
    }
    Behavior on bottomRightRadius {
        enabled: Theme.motion && !root.reusing
        SpringAnimation {
            spring: Theme.springSpatialFast
            damping: Theme.dampSpatialFast
            epsilon: 0.25
        }
    }

    InkRipple {
        id: buttonRipple
        radius: Math.min(root.height / 2, Math.max(root.topLeftRadius, root.topRightRadius))
        color: (root.isFilled || root.isDanger) ? Theme.accentRipple : Theme.ripple
    }

    Accessible.role: Accessible.Button
    Accessible.name: root.label !== "" ? root.label : root.tip
    Accessible.description: root.isDanger ? qsTr("不可撤销")
        : (root.label !== "" ? root.tip : "")
    Accessible.onPressAction: if (root.enabled) root.clicked()

    Row {
        id: contentRow
        anchors.centerIn: parent
        spacing: 6

        Glyph {
            anchors.verticalCenter: parent.verticalCenter
            visible: root.glyph !== ""
            width: root.glyphSize
            height: root.glyphSize
            kind: root.glyph
            tint: root.contentInk
        }

        Text {
            anchors.verticalCenter: parent.verticalCenter
            visible: !root.isIcon && root.label !== ""
            text: root.label
            color: root.contentInk
            font.pixelSize: root.labelSize
            font.weight: (root.isFilled || root.isDanger || root.isTonal || root.selected)
                ? Theme.weightStrong : Font.Normal
            font.variableAxes: (root.pressed || root.selected || root.isFilled || root.isDanger)
                ? Theme.fontAxesControlActive : Theme.fontAxesControl
            textFormat: Text.PlainText
        }

        Glyph {
            anchors.verticalCenter: parent.verticalCenter
            visible: !root.isIcon && root.trailingGlyph !== ""
            width: Math.max(10, root.glyphSize - 3)
            height: Math.max(10, root.glyphSize - 3)
            kind: root.trailingGlyph
            tint: root.contentInk
        }
    }

    ToolTip {
        text: root.tip
    }

    MouseArea {
        id: buttonMouse
        anchors.fill: parent
        enabled: root.enabled
        hoverEnabled: true
        cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
        onPressed: function (mouse) { buttonRipple.burst(mouse.x, mouse.y) }
        onReleased: buttonRipple.release()
        onCanceled: buttonRipple.release()
        onClicked: root.clicked()
    }
}
