pragma ComponentBehavior: Bound
import QtQuick

// Material 2026 settings option chip: connected segmented button by default,
// or standalone filter chip when `connected: false`.
Rectangle {
    id: chip

    property string label: ""
    property bool selected: false
    property bool connected: true
    property color swatch: "transparent"

    signal clicked()

    readonly property bool isChoiceChip: true
    // A Row's children are typed `Item`; only chips declare the marker.
    // qmllint disable missing-property
    readonly property var peers: {
        const out = []
        const kids = chip.parent ? chip.parent.children : []
        for (let index = 0; index < kids.length; index += 1) {
            const kid = kids[index]
            if (kid.isChoiceChip === true && kid.visible)
                out.push(kid)
        }
        return out
    }
    // qmllint enable missing-property
    readonly property bool isFirst: chip.peers.length === 0 || chip.peers[0] === chip
    readonly property bool isLast: chip.peers.length === 0
        || chip.peers[chip.peers.length - 1] === chip
    readonly property bool pressed: chipMouse.pressed
    readonly property bool hasSwatch: chip.swatch.a > 0
    readonly property bool showCheck: chip.selected && !chip.hasSwatch
    readonly property real pill: chip.height / 2
    readonly property real restLeft: !chip.connected
        ? (chip.selected ? chip.pill : Theme.radiusMd)
        : (chip.selected || chip.isFirst ? chip.pill : Theme.radiusSegInner)
    readonly property real restRight: !chip.connected
        ? (chip.selected ? chip.pill : Theme.radiusMd)
        : (chip.selected || chip.isLast ? chip.pill : Theme.radiusSegInner)
    readonly property real leftCorner: chip.pressed
        ? Math.min(chip.restLeft, Theme.radiusButtonPress) : chip.restLeft
    readonly property real rightCorner: chip.pressed
        ? Math.min(chip.restRight, Theme.radiusButtonPress) : chip.restRight
    readonly property real sidePad: chip.connected
        ? (chip.selected ? 16 : 14) : (chip.showCheck ? 10 : 14)

    width: contentRow.implicitWidth + chip.sidePad * 2
    height: Theme.controlLg
    topLeftRadius: chip.leftCorner
    bottomLeftRadius: chip.leftCorner
    topRightRadius: chip.rightCorner
    bottomRightRadius: chip.rightCorner
    color: chip.selected ? Theme.secondaryContainer
        : (chip.connected ? Theme.surfaceContainer : "transparent")
    border.width: chip.activeFocus ? 2 : (!chip.connected && !chip.selected ? 1 : 0)
    border.color: chip.activeFocus ? Theme.accent : Theme.outlineVariant
    opacity: chip.enabled ? 1 : 0.38

    Behavior on width {
        enabled: Theme.motion
        SpringAnimation {
            spring: Theme.springSpatialFast
            damping: Theme.dampSpatialFast
            epsilon: 0.25
        }
    }
    Behavior on color {
        enabled: Theme.motion
        ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
    }
    Behavior on topLeftRadius {
        enabled: Theme.motion
        SpringAnimation {
            spring: Theme.springSpatialFast
            damping: Theme.dampSpatialFast
            epsilon: 0.25
        }
    }
    Behavior on bottomLeftRadius {
        enabled: Theme.motion
        SpringAnimation {
            spring: Theme.springSpatialFast
            damping: Theme.dampSpatialFast
            epsilon: 0.25
        }
    }
    Behavior on topRightRadius {
        enabled: Theme.motion
        SpringAnimation {
            spring: Theme.springSpatialFast
            damping: Theme.dampSpatialFast
            epsilon: 0.25
        }
    }
    Behavior on bottomRightRadius {
        enabled: Theme.motion
        SpringAnimation {
            spring: Theme.springSpatialFast
            damping: Theme.dampSpatialFast
            epsilon: 0.25
        }
    }

    Accessible.role: Accessible.RadioButton
    Accessible.name: chip.label
    Accessible.checkable: true
    Accessible.checked: chip.selected
    Accessible.onPressAction: chip.clicked()

    activeFocusOnTab: true
    Keys.onReturnPressed: {
        chipRipple.pulse()
        chip.clicked()
    }
    Keys.onSpacePressed: {
        chipRipple.pulse()
        chip.clicked()
    }

    Rectangle {
        anchors.fill: parent
        topLeftRadius: chip.topLeftRadius
        bottomLeftRadius: chip.bottomLeftRadius
        topRightRadius: chip.topRightRadius
        bottomRightRadius: chip.bottomRightRadius
        color: Theme.hover
        opacity: chipMouse.containsMouse ? 1 : 0
    }

    InkRipple {
        id: chipRipple
        radius: Math.max(chip.topLeftRadius, chip.topRightRadius)
    }

    Row {
        id: contentRow
        anchors.centerIn: parent
        spacing: 6

        Glyph {
            visible: chip.showCheck
            anchors.verticalCenter: parent.verticalCenter
            width: 14
            height: 14
            kind: "check"
            tint: Theme.inkOnSecondaryContainer
        }

        Rectangle {
            visible: chip.hasSwatch
            anchors.verticalCenter: parent.verticalCenter
            width: 12
            height: 12
            radius: width / 2
            color: chip.swatch
            border.width: 1
            border.color: chip.selected ? Theme.inkOnSecondaryContainer : Theme.outlineVariant
        }

        Text {
            anchors.verticalCenter: parent.verticalCenter
            text: chip.label
            color: chip.selected ? Theme.inkOnSecondaryContainer : Theme.inkOnSurfaceVariant
            font.pixelSize: Theme.typeCaption
            font.weight: chip.selected ? Theme.weightEmphasis : Font.Normal
            font.variableAxes: chip.selected
                ? Theme.fontAxesControlActive : Theme.fontAxesControl
            textFormat: Text.PlainText
        }
    }

    MouseArea {
        id: chipMouse
        anchors.fill: parent
        hoverEnabled: true
        cursorShape: Qt.PointingHandCursor
        onPressed: function (mouse) { chipRipple.burst(mouse.x, mouse.y) }
        onReleased: chipRipple.release()
        onCanceled: chipRipple.release()
        onClicked: chip.clicked()
    }
}
