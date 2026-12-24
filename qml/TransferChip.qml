pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// The running transfer, as a Material 2026 Wrapped capsule chip in the status
// strip. It is the queue's persistent door: even if the floating
// `TaskProgressCard` is collapsed, this chip keeps transfer progress visible
// in the centre of the strip.
//
// Two active states, one visual language:
//   - While bytes move: wavy `M3Progress` (flowing while active, flat when
//     paused), tabular percentage and combined throughput.
//   - While preparing / sizing / waiting: the seven-shape morphing `M3Loader`
//     beside the transfer count, so a newly submitted copy or move never looks
//     stalled at zero.
Item {
    id: chip

    /// Where the queue panel should open, in window coordinates.
    signal openRequested(real x, real y)

    width: capsule.width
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

    readonly property bool running: Workspace.transferTotalBytes > 0
    readonly property bool allPaused: Workspace.transferRunningCount > 0
        && Workspace.transferPausedCount === Workspace.transferRunningCount

    function openPanel(): void {
        const point = chip.mapToItem(null, 0, 0)
        chip.openRequested(point.x, point.y)
    }

    Rectangle {
        id: capsule

        width: transferRow.implicitWidth + 18
        height: Theme.controlSm
        radius: transferMouse.pressed ? Theme.radiusButtonPress : height / 2
        color: transferMouse.pressed ? Theme.accentSoftStrong
            : (transferMouse.containsMouse ? Theme.secondaryContainer
                                           : (chip.running && !chip.allPaused
                                               ? Theme.surfaceContainerLow
                                               : Theme.surfaceContainer))
        border.width: capsule.activeFocus ? 2 : 1
        border.color: capsule.activeFocus ? Theme.accent : Theme.outlineVariant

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
        Accessible.name: chip.running
            ? qsTr("%1 个传输，%2%").arg(chip.count).arg(chip.percent)
                + (Workspace.transferSpeed !== ""
                    ? qsTr("，%1").arg(Workspace.transferSpeed) : "")
                + qsTr("，查看传输队列")
            : qsTr("%n 个传输准备中，查看传输队列", "", chip.count)
        Accessible.onPressAction: chip.openPanel()

        activeFocusOnTab: chip.visible || capsule.activeFocus
        Keys.onReturnPressed: { transferRipple.pulse(); chip.openPanel() }
        Keys.onSpacePressed: { transferRipple.pulse(); chip.openPanel() }

        Row {
            id: transferRow
            anchors.centerIn: parent
            spacing: 6

            M3Loader {
                anchors.verticalCenter: parent.verticalCenter
                visible: !chip.running && !chip.allPaused
                width: 14
                height: 14
                color: transferMouse.containsMouse
                    ? Theme.inkOnSecondaryContainer : Theme.accent
                running: chip.visible && !chip.running && !chip.allPaused
            }

            Text {
                anchors.verticalCenter: parent.verticalCenter
                text: chip.allPaused
                    ? qsTr("%n 个传输 · 已暂停", "", chip.count)
                    : qsTr("%n 个传输", "", chip.count)
                color: transferMouse.containsMouse
                    ? Theme.inkOnSecondaryContainer : Theme.inkSecondary
                font.pixelSize: Theme.typeMicro
                font.weight: Theme.weightStrong
                textFormat: Text.PlainText
            }

            M3Progress {
                anchors.verticalCenter: parent.verticalCenter
                visible: chip.running
                width: 48
                height: 9
                thickness: 2.5
                wavy: !chip.allPaused
                animateWave: chip.visible && chip.running && !chip.allPaused
                value: chip.percent / 100
                activeColor: chip.allPaused ? Theme.outline : Theme.accent
            }

            Text {
                anchors.verticalCenter: parent.verticalCenter
                visible: chip.running
                text: chip.percent + "%"
                color: transferMouse.containsMouse
                    ? Theme.inkOnSecondaryContainer : Theme.ink
                font.pixelSize: Theme.typeMicro
                font.family: Theme.monoFamily
                font.weight: Theme.weightStrong
                font.features: { "tnum": 1 }
                textFormat: Text.PlainText
            }

            Text {
                anchors.verticalCenter: parent.verticalCenter
                visible: chip.running && Workspace.transferSpeed !== ""
                text: Workspace.transferSpeed
                color: transferMouse.containsMouse
                    ? Theme.inkOnSecondaryContainer : Theme.inkTertiary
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
