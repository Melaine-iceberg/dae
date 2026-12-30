pragma ComponentBehavior: Bound
import QtQuick

// The one desktop checkbox: a 16×16 box with `Theme.radiusXs` corners,
// `Theme.accent` fill when checked, a leading `check` glyph, a 2 px `primary`
// focus ring, full keyboard navigation (Tab / Space / Return / Enter), and
// unified accessible semantics on the root item.
Item {
    id: root

    property string label: ""
    property string accessibleName: ""
    property bool checked: false
    property bool indeterminate: false
    property bool showLabel: true
    property bool tabStop: true
    property real dpr: Screen.devicePixelRatio
    property int labelPixelSize: Theme.typeCaption
    property color labelColor: Theme.ink
    property string tip: ""

    signal toggled()

    readonly property bool activeMark: root.checked || root.indeterminate

    implicitWidth: box.width
        + (root.showLabel && root.label !== "" ? Theme.space100 + labelText.implicitWidth : 0)
    implicitHeight: Theme.controlSm
    width: implicitWidth
    height: implicitHeight
    opacity: root.enabled ? 1 : 0.38

    /// Keep the tab stop while it has focus: flipping the binding to false on
    /// the focused item is the one transition Qt refuses.
    activeFocusOnTab: (root.tabStop && root.enabled) || root.activeFocus
    Keys.onSpacePressed: if (root.enabled) { checkRipple.pulse(); root.toggled() }
    Keys.onReturnPressed: if (root.enabled) { checkRipple.pulse(); root.toggled() }
    Keys.onEnterPressed: if (root.enabled) { checkRipple.pulse(); root.toggled() }

    Accessible.role: Accessible.CheckBox
    Accessible.checkable: true
    Accessible.checked: root.checked
    Accessible.name: root.accessibleName !== "" ? root.accessibleName : root.label
    Accessible.description: root.indeterminate ? qsTr("部分选中") : ""
    Accessible.onPressAction: if (root.enabled) root.toggled()

    Rectangle {
        id: stateHalo
        anchors.centerIn: box
        width: Theme.controlSm
        height: Theme.controlSm
        radius: width / 2
        color: checkMouse.containsMouse && root.enabled ? Theme.hover : "transparent"
        Accessible.ignored: true

        Behavior on color {
            enabled: Theme.motion
            ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
        }

        InkRipple {
            id: checkRipple
            radius: stateHalo.width / 2
        }
    }

    Rectangle {
        id: box
        width: 16
        height: 16
        anchors.verticalCenter: parent.verticalCenter
        radius: Theme.radiusXs
        color: root.activeMark ? Theme.accent : "transparent"
        border.width: root.activeMark ? 0 : 1
        border.color: root.activeMark ? Theme.accent
            : (checkMouse.containsMouse && root.enabled ? Theme.inkSecondary : Theme.outline)

        Behavior on color {
            enabled: Theme.motion
            ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
        }

        Glyph {
            anchors.centerIn: parent
            visible: root.activeMark
            width: 11
            height: 11
            kind: root.indeterminate ? "minus" : "check"
            dpr: root.dpr
            tint: Theme.inkOnAccent
            Accessible.ignored: true
        }
    }

    Rectangle {
        anchors.fill: box
        anchors.margins: -2
        radius: Theme.radiusXs + 2
        color: "transparent"
        border.width: root.activeFocus ? 2 : 0
        border.color: Theme.primary
        Accessible.ignored: true
    }

    Text {
        id: labelText
        anchors.left: box.right
        anchors.leftMargin: Theme.space100
        anchors.verticalCenter: parent.verticalCenter
        width: Math.max(0, root.width - box.width - Theme.space100)
        visible: root.showLabel && root.label !== ""
        text: root.label
        color: root.labelColor
        font.pixelSize: root.labelPixelSize
        textFormat: Text.PlainText
        elide: Text.ElideRight
    }

    ToolTip {
        text: root.tip
    }

    MouseArea {
        id: checkMouse
        anchors.fill: parent
        enabled: root.enabled
        hoverEnabled: true
        cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
        Accessible.ignored: true
        onPressed: function (mouse) {
            if (root.enabled) {
                const pt = stateHalo.mapFromItem(checkMouse, mouse.x, mouse.y)
                checkRipple.burst(pt.x, pt.y)
            }
        }
        onReleased: checkRipple.release()
        onCanceled: checkRipple.release()
        onClicked: root.toggled()
    }
}
