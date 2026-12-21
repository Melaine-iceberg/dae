pragma ComponentBehavior: Bound
import QtQuick

// Connected fields (m3.material.io/components/text-fields, 2026-06): related
// fields — host and port, find and replace, a password and its confirmation —
// share one container, so the group reads as one control instead of two
// wells that happen to sit near each other. The group paints the well and
// clips its corners; every `M3TextField` inside keeps its own label, its state
// layers, its error border and its focus ring, so exactly one ring is ever on
// screen and it sits on the field being typed into. Spacing inside the group
// is zero — a 1 px `outlineVariant` rule separates the fields — and the
// caller spaces the group itself by `Theme.space100`.
//
// The group is static: it assigns each field its place once, when it is
// complete, and again if `vertical` changes. A field added later would not be
// told where it stands.
Item {
    id: root

    default property alias content: flow.data

    /// Stacked instead of side by side, for a pair that reads top to bottom.
    property bool vertical: false

    implicitWidth: plate.width
    implicitHeight: plate.height

    Rectangle {
        id: plate
        width: flow.implicitWidth
        height: flow.implicitHeight
        radius: Theme.radiusSm
        color: Theme.surfaceContainer
        clip: true

        Flow {
            id: flow
            flow: root.vertical ? Flow.TopToBottom : Flow.LeftToRight
            spacing: 0
        }
    }

    Component.onCompleted: root.assign()
    onVerticalChanged: root.assign()

    /// Tells every field in the group where it stands: the group owns the
    /// container, and every field but the first carries the rule that
    /// separates it from the one before it.
    function assign() {
        const items = flow.children
        for (let index = 0; index < items.length; index += 1) {
            const child = items[index]
            // qmllint disable missing-property
            child.grouped = true
            child.groupSeparator = index > 0
            child.groupVertical = root.vertical
            // qmllint enable missing-property
        }
    }
}
