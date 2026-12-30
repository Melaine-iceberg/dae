pragma ComponentBehavior: Bound
import QtQuick

// The one chip (m3.material.io/components/chips, 2026). The tree said
// "selected" four different ways: the search bar filled the container, the
// status strip only swapped its ink, the ACL editor grew a border, the
// settings panel filled and emboldened. This is the single expression — an
// outlined chip at rest, a filled container when selected, a leading check so
// the state never rests on colour alone, pointer-originated ink ripple, and
// Expressive pill morphing when selected or pressed.
Item {
    id: root

    property string label: ""
    /// The leading mark of an unselected chip. A selected chip shows the
    /// check in its place, as an M3 filter chip does.
    property string glyph: ""
    /// A mark after the label, for a chip that opens a menu instead of
    /// toggling: the chevron is what says this one leads somewhere.
    property string trailingGlyph: ""
    property bool active: false
    property bool checkable: true
    property bool available: true
    /// A fixed square chip for marks like ".*" and "Aa".
    property bool square: false
    /// Whether the resting chip uses a capsule silhouette (status bar chips).
    /// Filter chips default to `Theme.radiusMd` and morph to a capsule when
    /// active so selection reads in shape as well as colour.
    property bool pill: false
    /// "neutral" (the default) or "danger", for a chip whose choice is
    /// destructive.
    property string tone: "neutral"
    property string tip: ""
    /// Whether a selected chip leads with a check. A square mark chip turns
    /// it off and keeps the emphasized weight as its non-colour cue.
    property bool checkWhenActive: true

    signal clicked()

    readonly property bool dangerTone: root.tone === "danger"
    readonly property color containerColor: root.dangerTone
        ? Theme.errorContainer : Theme.secondaryContainer
    readonly property color containerInk: root.dangerTone
        ? Theme.inkOnErrorContainer : Theme.inkOnSecondaryContainer
    readonly property color restInk: root.dangerTone
        ? Theme.error : Theme.inkOnSurfaceVariant
    readonly property color restEdge: root.dangerTone
        ? Theme.error : Theme.outlineVariant
    readonly property bool leadingCheck: root.active && root.checkWhenActive
    readonly property real targetRadius: chipMouse.pressed && root.available
        ? Theme.radiusButtonPress
        : ((root.pill || root.active) && !root.square ? root.height / 2 : Theme.radiusMd)

    implicitWidth: root.square ? 32 : Math.max(root.height, content.implicitWidth + (root.label !== "" ? Theme.space200 : Theme.space100) + (root.active ? 2 : 0))
    implicitHeight: Theme.controlMd
    width: implicitWidth
    height: implicitHeight
    /// M3's disabled container is 38 % of the enabled one.
    opacity: root.available ? 1 : 0.38

    Accessible.role: Accessible.Button
    Accessible.name: root.label !== "" ? root.label : root.tip
    Accessible.description: root.label !== "" ? root.tip : ""
    /// A chip is a toggle, so a reader hears the state rather than only the
    /// colour that carries it.
    Accessible.checkable: root.checkable
    Accessible.checked: root.checkable && root.active
    Accessible.onPressAction: root.clicked()

    /// Keep the tab stop while it has focus: flipping the binding to false on
    /// the focused item is the one transition Qt refuses.
    activeFocusOnTab: root.available || root.activeFocus
    Keys.onReturnPressed: { chipRipple.pulse(); root.clicked() }
    Keys.onEnterPressed: { chipRipple.pulse(); root.clicked() }
    Keys.onSpacePressed: { chipRipple.pulse(); root.clicked() }

    Rectangle {
        id: plate
        anchors.fill: parent
        radius: root.targetRadius
        color: root.active ? root.containerColor
            : (chipMouse.containsMouse ? Theme.hover : "transparent")
        border.width: root.active ? 0 : Theme.edgeWidth
        border.color: root.restEdge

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
            id: chipRipple
            radius: plate.radius
        }
    }

    /// The focus ring: an outer edge in `primary`, visible on the keyboard
    /// path as much as the pointer one.
    Rectangle {
        anchors.fill: parent
        radius: root.targetRadius
        color: "transparent"
        border.width: root.activeFocus ? 2 : 0
        border.color: Theme.primary
    }

    Row {
        id: content
        anchors.centerIn: parent
        spacing: Theme.space050

        Glyph {
            anchors.verticalCenter: parent.verticalCenter
            visible: root.leadingCheck || root.glyph !== ""
            width: 12
            height: 12
            kind: root.leadingCheck ? "check" : root.glyph
            tint: root.active ? root.containerInk : root.restInk
        }

        Text {
            anchors.verticalCenter: parent.verticalCenter
            visible: root.label !== ""
            text: root.label
            color: root.active ? root.containerInk : root.restInk
            font.pixelSize: Theme.typeCaption
            font.weight: root.active ? Theme.weightStrong : Font.Normal
            font.variableAxes: root.active ? Theme.fontAxesControlActive : Theme.fontAxesControl
            textFormat: Text.PlainText
        }

        Glyph {
            anchors.verticalCenter: parent.verticalCenter
            visible: root.trailingGlyph !== ""
            width: 10
            height: 10
            kind: root.trailingGlyph
            tint: root.active ? root.containerInk : root.restInk
        }
    }

    ToolTip {
        text: root.tip
    }

    MouseArea {
        id: chipMouse
        anchors.fill: parent
        enabled: root.available
        hoverEnabled: true
        cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
        onPressed: function (mouse) {
            if (root.available)
                chipRipple.burst(mouse.x, mouse.y)
        }
        onReleased: chipRipple.release()
        onCanceled: chipRipple.release()
        onClicked: root.clicked()
    }
}
