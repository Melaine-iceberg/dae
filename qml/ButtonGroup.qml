pragma ComponentBehavior: Bound
import QtQuick

// Material 2026 / M3 Expressive Connected Button Group.
//
// Segments sit side by side with a crisp 2 dp gap — no recessed outer track.
// Unselected segments join with tight inner corners (`Theme.radiusSegInner`)
// and pill outer ends; the selected segment morphs smoothly into a full pill
// with slightly wider horizontal padding on the fast spatial spring, and any
// pressed segment contracts toward `Theme.radiusButtonPress`.
FocusScope {
    id: group

    /// [{ id, label, glyph, tip }] — `glyph` is a `Glyph` kind; `label` is
    /// optional (an icon-only segment omits it).
    property var model: []
    property string currentId: ""
    property int segmentHeight: Theme.controlLg
    property int iconEdge: 16
    /// Horizontal padding inside a labelled segment; active segments add a
    /// gentle 2 dp Expressive breathing bump.
    property int labelPad: 12
    /// Whether unselected segments use `surfaceContainer` (`true`, standalone
    /// connected group) or stay transparent inside a bordered track.
    property bool connected: true
    property int gap: 2

    signal selected(string id)

    implicitWidth: row.implicitWidth
    implicitHeight: segmentHeight
    height: segmentHeight

    Accessible.role: Accessible.Grouping
    Accessible.name: qsTr("选项组")

    Row {
        id: row
        height: group.segmentHeight
        spacing: group.gap

        Repeater {
            id: segRepeater
            model: group.model

            Rectangle {
                id: segment
                required property int index
                required property var modelData

                readonly property bool chosen: group.currentId === modelData.id
                readonly property bool labelled: (modelData.label || "") !== ""
                readonly property bool isFirst: segment.index === 0
                readonly property bool isLast: segment.index === group.model.length - 1
                readonly property bool pressed: segmentMouse.pressed
                readonly property int segH: row.height
                readonly property real extraPad: segment.chosen ? 2 : 0

                readonly property real restLeft: (segment.chosen || segment.isFirst)
                    ? segH / 2 : Theme.radiusSegInner
                readonly property real restRight: (segment.chosen || segment.isLast)
                    ? segH / 2 : Theme.radiusSegInner

                width: labelled
                    ? contentRow.implicitWidth + (group.labelPad + segment.extraPad) * 2
                    : segH + (segment.chosen ? 6 : 2)
                height: segH
                topLeftRadius: segment.pressed
                    ? Math.min(segment.restLeft, Theme.radiusButtonPress) : segment.restLeft
                bottomLeftRadius: segment.pressed
                    ? Math.min(segment.restLeft, Theme.radiusButtonPress) : segment.restLeft
                topRightRadius: segment.pressed
                    ? Math.min(segment.restRight, Theme.radiusButtonPress) : segment.restRight
                bottomRightRadius: segment.pressed
                    ? Math.min(segment.restRight, Theme.radiusButtonPress) : segment.restRight

                color: segment.chosen ? Theme.secondaryContainer
                    : (segmentMouse.pressed ? Theme.surfaceContainerHighest
                        : (segmentMouse.containsMouse ? Theme.hover
                            : (group.connected ? Theme.surfaceContainer : "transparent")))
                opacity: enabled ? 1 : 0.38
                border.width: segment.activeFocus ? 2 : 0
                border.color: Theme.accent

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
                    ColorAnimation {
                        duration: Theme.motionFast
                        easing.type: Theme.motionEaseEffects
                    }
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

                InkRipple {
                    id: segRipple
                    radius: Math.max(segment.topLeftRadius, segment.topRightRadius)
                }

                Accessible.role: Accessible.RadioButton
                Accessible.name: segment.labelled ? segment.modelData.label
                    : ((segment.modelData.tip || "") !== "" ? segment.modelData.tip : segment.modelData.id)
                Accessible.checkable: true
                Accessible.checked: segment.chosen
                Accessible.onPressAction: group.selected(segment.modelData.id)

                activeFocusOnTab: true
                Keys.onReturnPressed: {
                    segRipple.pulse()
                    group.selected(segment.modelData.id)
                }
                Keys.onEnterPressed: {
                    segRipple.pulse()
                    group.selected(segment.modelData.id)
                }
                Keys.onSpacePressed: {
                    segRipple.pulse()
                    group.selected(segment.modelData.id)
                }
                Keys.onLeftPressed: {
                    const prev = segRepeater.itemAt((segment.index - 1 + group.model.length)
                                                    % group.model.length)
                    if (prev)
                        prev.forceActiveFocus()
                }
                Keys.onRightPressed: {
                    const next = segRepeater.itemAt((segment.index + 1) % group.model.length)
                    if (next)
                        next.forceActiveFocus()
                }

                Row {
                    id: contentRow
                    anchors.centerIn: parent
                    spacing: 5

                    Glyph {
                        anchors.verticalCenter: parent.verticalCenter
                        visible: (segment.modelData.glyph || "") !== ""
                        width: group.iconEdge
                        height: group.iconEdge
                        kind: segment.modelData.glyph || ""
                        tint: segment.chosen ? Theme.inkOnSecondaryContainer : Theme.inkOnSurfaceVariant
                    }

                    Text {
                        id: label
                        anchors.verticalCenter: parent.verticalCenter
                        visible: segment.labelled
                        text: segment.modelData.label || ""
                        color: segment.chosen ? Theme.inkOnSecondaryContainer : Theme.inkOnSurfaceVariant
                        font.pixelSize: Theme.typeCaption
                        font.weight: segment.chosen ? Theme.weightStrong : Font.Normal
                        font.variableAxes: segment.chosen
                            ? Theme.fontAxesControlActive : Theme.fontAxesControl
                        textFormat: Text.PlainText
                    }
                }

                ToolTip {
                    text: segment.modelData.tip || (segment.labelled ? "" : (segment.modelData.label || ""))
                }

                MouseArea {
                    id: segmentMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onPressed: function (mouse) { segRipple.burst(mouse.x, mouse.y) }
                    onReleased: segRipple.release()
                    onCanceled: segRipple.release()
                    onClicked: group.selected(segment.modelData.id)
                }
            }
        }
    }
}