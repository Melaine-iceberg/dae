pragma ComponentBehavior: Bound
import QtQuick

// Material 2026 / M3 Expressive Split Button for the desktop toolbar.
//
// Combines the primary creation action (default: new folder) with an attached
// chevron trigger separated by a crisp 2 dp gap. Inner edges stay tight
// (`Theme.radiusSegInner`) while outer ends are full capsules; when the menu
// opens, the trailing chevron segment morphs smoothly into a full circle and
// rotates its chevron 180° on the fast spatial spring.
Item {
    id: root

    property string label: qsTr("新建")
    property string glyph: "plus"
    property bool compact: false
    property bool menuOpen: false
    /// "filled" (high emphasis) or "tonal" (quieter toolbar integration).
    property string tone: "filled"
    property string primaryTip: qsTr("新建文件夹 (Ctrl+Shift+N)")
    property string menuTip: qsTr("更多新建选项")

    signal primaryClicked()
    signal menuRequested(real x, real y)

    readonly property int btnHeight: Theme.controlLg
    readonly property int chevronWidth: 28
    readonly property int gap: 2
    readonly property bool isFilled: root.tone === "filled"
    readonly property color fillColor: root.isFilled ? Theme.accent : Theme.secondaryContainer
    readonly property color hoverFill: root.isFilled ? Theme.accentHover
        : Theme.mix(Theme.inkOnSecondaryContainer, Theme.secondaryContainer, Theme.dark ? 0.12 : 0.08)
    readonly property color inkColor: root.isFilled ? Theme.inkOnAccent : Theme.inkOnSecondaryContainer

    implicitWidth: row.implicitWidth
    implicitHeight: root.btnHeight
    width: implicitWidth
    height: implicitHeight

    function openMenu(): void {
        const pt = menuSegment.mapToItem(null, menuSegment.width, menuSegment.height + 4)
        root.menuRequested(pt.x, pt.y)
    }

    Row {
        id: row
        spacing: root.gap
        anchors.verticalCenter: parent.verticalCenter

        // Leading primary segment
        Rectangle {
            id: primarySegment

            readonly property bool pressed: primaryMouse.pressed
            readonly property bool hovered: primaryMouse.containsMouse

            width: root.compact ? root.btnHeight : primaryRow.implicitWidth + 22
            height: root.btnHeight
            topLeftRadius: pressed ? Theme.radiusButtonPress : height / 2
            bottomLeftRadius: pressed ? Theme.radiusButtonPress : height / 2
            topRightRadius: pressed ? Theme.radiusButtonPress : Theme.radiusSegInner
            bottomRightRadius: pressed ? Theme.radiusButtonPress : Theme.radiusSegInner
            color: (pressed || hovered) ? root.hoverFill : root.fillColor
            border.width: activeFocus ? 2 : 0
            border.color: root.isFilled ? Theme.inkOnAccent : Theme.accent

            Behavior on color {
                enabled: Theme.motion
                ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
            }
            Behavior on topLeftRadius {
                enabled: Theme.motion
                SpringAnimation { spring: Theme.springSpatialFast; damping: Theme.dampSpatialFast; epsilon: 0.25 }
            }
            Behavior on bottomLeftRadius {
                enabled: Theme.motion
                SpringAnimation { spring: Theme.springSpatialFast; damping: Theme.dampSpatialFast; epsilon: 0.25 }
            }
            Behavior on topRightRadius {
                enabled: Theme.motion
                SpringAnimation { spring: Theme.springSpatialFast; damping: Theme.dampSpatialFast; epsilon: 0.25 }
            }
            Behavior on bottomRightRadius {
                enabled: Theme.motion
                SpringAnimation { spring: Theme.springSpatialFast; damping: Theme.dampSpatialFast; epsilon: 0.25 }
            }

            InkRipple {
                id: primaryRipple
                radius: height / 2
                color: root.isFilled ? Theme.accentRipple : Theme.ripple
            }

            activeFocusOnTab: true
            Accessible.role: Accessible.Button
            Accessible.name: root.label
            Accessible.description: root.primaryTip
            Accessible.onPressAction: root.primaryClicked()

            Keys.onReturnPressed: { primaryRipple.pulse(); root.primaryClicked() }
            Keys.onEnterPressed: { primaryRipple.pulse(); root.primaryClicked() }
            Keys.onSpacePressed: { primaryRipple.pulse(); root.primaryClicked() }
            Keys.onDownPressed: function (event) {
                if ((event.modifiers & Qt.AltModifier) !== 0) {
                    root.openMenu()
                    event.accepted = true
                }
            }

            Row {
                id: primaryRow
                anchors.centerIn: parent
                spacing: 5

                Glyph {
                    anchors.verticalCenter: parent.verticalCenter
                    width: 15
                    height: 15
                    kind: root.glyph
                    tint: root.inkColor
                }

                Text {
                    anchors.verticalCenter: parent.verticalCenter
                    visible: !root.compact
                    text: root.label
                    color: root.inkColor
                    font.pixelSize: Theme.typeRow
                    font.weight: Theme.weightStrong
                    font.variableAxes: Theme.fontAxesControlActive
                    textFormat: Text.PlainText
                }
            }

            ToolTip { text: root.primaryTip }

            MouseArea {
                id: primaryMouse
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onPressed: function (mouse) { primaryRipple.burst(mouse.x, mouse.y) }
                onReleased: primaryRipple.release()
                onCanceled: primaryRipple.release()
                onClicked: root.primaryClicked()
            }
        }

        // Trailing menu segment — morphs to full circle when menu is open.
        Rectangle {
            id: menuSegment

            readonly property bool pressed: menuMouse.pressed
            readonly property bool hovered: menuMouse.containsMouse

            width: root.menuOpen ? root.btnHeight : root.chevronWidth
            height: root.btnHeight
            topLeftRadius: root.menuOpen ? height / 2
                : (pressed ? Theme.radiusButtonPress : Theme.radiusSegInner)
            bottomLeftRadius: root.menuOpen ? height / 2
                : (pressed ? Theme.radiusButtonPress : Theme.radiusSegInner)
            topRightRadius: pressed && !root.menuOpen ? Theme.radiusButtonPress : height / 2
            bottomRightRadius: pressed && !root.menuOpen ? Theme.radiusButtonPress : height / 2
            color: (root.menuOpen || pressed || hovered) ? root.hoverFill : root.fillColor
            border.width: activeFocus ? 2 : 0
            border.color: root.isFilled ? Theme.inkOnAccent : Theme.accent

            Behavior on width {
                enabled: Theme.motion
                SpringAnimation { spring: Theme.springSpatialFast; damping: Theme.dampSpatialFast; epsilon: 0.25 }
            }
            Behavior on color {
                enabled: Theme.motion
                ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
            }
            Behavior on topLeftRadius {
                enabled: Theme.motion
                SpringAnimation { spring: Theme.springSpatialFast; damping: Theme.dampSpatialFast; epsilon: 0.25 }
            }
            Behavior on bottomLeftRadius {
                enabled: Theme.motion
                SpringAnimation { spring: Theme.springSpatialFast; damping: Theme.dampSpatialFast; epsilon: 0.25 }
            }
            Behavior on topRightRadius {
                enabled: Theme.motion
                SpringAnimation { spring: Theme.springSpatialFast; damping: Theme.dampSpatialFast; epsilon: 0.25 }
            }
            Behavior on bottomRightRadius {
                enabled: Theme.motion
                SpringAnimation { spring: Theme.springSpatialFast; damping: Theme.dampSpatialFast; epsilon: 0.25 }
            }

            InkRipple {
                id: menuRipple
                radius: height / 2
                color: root.isFilled ? Theme.accentRipple : Theme.ripple
            }

            activeFocusOnTab: true
            Accessible.role: Accessible.Button
            Accessible.name: root.menuTip
            Accessible.onPressAction: root.openMenu()

            Keys.onReturnPressed: { menuRipple.pulse(); root.openMenu() }
            Keys.onEnterPressed: { menuRipple.pulse(); root.openMenu() }
            Keys.onSpacePressed: { menuRipple.pulse(); root.openMenu() }

            Glyph {
                anchors.centerIn: parent
                width: 12
                height: 12
                kind: "chevronDown"
                tint: root.inkColor
                rotation: root.menuOpen ? 180 : 0

                Behavior on rotation {
                    enabled: Theme.motion
                    SpringAnimation { spring: Theme.springSpatialFast; damping: Theme.dampSpatialFast; epsilon: 0.5 }
                }
            }

            ToolTip { text: root.menuTip }

            MouseArea {
                id: menuMouse
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onPressed: function (mouse) { menuRipple.burst(mouse.x, mouse.y) }
                onReleased: menuRipple.release()
                onCanceled: menuRipple.release()
                onClicked: root.openMenu()
            }
        }
    }
}
