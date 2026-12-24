pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// The running transfer, as a chip. It used to be a "queue" chip bolted
// after the status text. The centre of the strip is where the eye looks for
// progress, and this chip is the queue's only door: without it a second paste
// looks like it did nothing until the first copy finished.
//
// Two states, one language. While bytes are moving the chip is the capsule
// with the bar and the speed; while transfers only wait their turn there is
// no percentage to report, and the chip is the shared `M3Chip` saying how many
// are queued. Both footer states (the 28 dp status strip and the 36 dp action
// bar) show the same chip, so it lives here rather than being duplicated: the
// two bars differ in what surrounds it, never in whether a transfer is visible.
Item {
    id: chip

    /// Where the queue panel should open, in window coordinates.
    signal openRequested(real x, real y)

    width: Math.max(capsule.width, textChip.width)
    height: Theme.controlSm
    visible: chip.count > 0

    // QStringList exposes `.length` to QML; qmllint's type model
    // does not (same caveat in TransferQueue).
    // qmllint disable missing-property
    readonly property int count: Workspace.queuedTransfers.length + Workspace.transferCount
    // qmllint enable missing-property

    /// Byte-weighted aggregate over running transfers, pushed from Rust as
    /// scalar totals so progress ticks skip JSON.parse across windows/bars.
    readonly property real percent: {
        const total = Workspace.transferTotalBytes
        if (total > 0)
            return Math.max(0, Math.min(100, Math.round(Workspace.transferDoneBytes * 100 / total)))
        return chip.count > 0 ? 0 : 100
    }

    /// A queue with nothing running has no percentage to show, so the chip
    /// drops to its text state rather than reporting a bar that never moves.
    readonly property bool running: Workspace.transferTotalBytes > 0

    function openPanel() {
        const point = chip.mapToItem(null, 0, 0)
        chip.openRequested(point.x, point.y)
    }

    /// Text state: waiting transfers, and the queue's door.
    M3Chip {
        id: textChip

        visible: !chip.running
        height: Theme.controlSm
        label: qsTr("%1 个传输").arg(chip.count)
        tip: qsTr("查看传输队列")
        onClicked: chip.openPanel()
    }

    /// Progress state: the capsule the eye looks for.
    Rectangle {
        id: capsule

        visible: chip.running
        width: transferRow.implicitWidth + 18
        height: Theme.controlSm
        radius: transferMouse.pressed ? Theme.radiusButtonPress : height / 2
        color: transferMouse.pressed ? Theme.accentSoft
            : (transferMouse.containsMouse ? Theme.surfaceContainerHigh
                                           : Theme.surfaceContainerLow)
        border.width: capsule.activeFocus ? 2 : 1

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

        InkRipple { id: transferRipple; radius: capsule.radius }

        Accessible.role: Accessible.Button
        Accessible.name: qsTr("%1 个传输，%2%").arg(chip.count).arg(chip.percent)
            + (Workspace.transferSpeed !== ""
                ? qsTr("，%1").arg(Workspace.transferSpeed) : "")
            + qsTr("，查看传输队列")
        Accessible.onPressAction: chip.openPanel()

        /// The chip is a tab stop only while it exists: an empty queue has
        /// nothing to show in its panel. The border it already carries turns
        /// into the focus ring rather than gaining a second one.
        activeFocusOnTab: capsule.visible || capsule.activeFocus
        border.color: capsule.activeFocus ? Theme.accent : Theme.outlineVariant
        Keys.onReturnPressed: { transferRipple.pulse(); chip.openPanel() }
        Keys.onSpacePressed: { transferRipple.pulse(); chip.openPanel() }

        Row {
            id: transferRow
            anchors.centerIn: parent
            spacing: 6

            Text {
                anchors.verticalCenter: parent.verticalCenter
                text: qsTr("%1 个传输").arg(chip.count)
                color: Theme.inkSecondary
                font.pixelSize: Theme.typeMicro
                font.weight: Theme.weightStrong
                textFormat: Text.PlainText
            }

            M3Progress {
                anchors.verticalCenter: parent.verticalCenter
                width: 36
                height: 3
                thickness: 3
                wavy: false
                value: chip.percent / 100
            }

            Text {
                anchors.verticalCenter: parent.verticalCenter
                text: chip.percent + "%"
                color: Theme.ink
                font.pixelSize: Theme.typeMicro
                font.family: Theme.monoFamily
                font.features: { "tnum": 1 }
                textFormat: Text.PlainText
            }

            Text {
                anchors.verticalCenter: parent.verticalCenter
                visible: Workspace.transferSpeed !== ""
                text: Workspace.transferSpeed
                color: Theme.inkTertiary
                font.pixelSize: Theme.typeMicro
                font.family: Theme.monoFamily
                font.features: { "tnum": 1 }
                textFormat: Text.PlainText
            }
        }

        ToolTip { text: qsTr("查看传输队列") }

        MouseArea {
            id: transferMouse
            anchors.fill: parent
            hoverEnabled: true
            cursorShape: Qt.PointingHandCursor
            onPressed: function (mouse) { transferRipple.burst(mouse.x, mouse.y) }
            onReleased: transferRipple.release()
            onCanceled: transferRipple.release()
            onClicked: chip.openPanel()
        }
    }
}
