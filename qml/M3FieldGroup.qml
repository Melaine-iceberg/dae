pragma ComponentBehavior: Bound
import QtQuick

// Connected fields (m3.material.io/components/text-fields, 2026-06): related
// fields — host and port, find and replace, a password and its confirmation —
// share one visual input band while every field keeps its label and support
// line cleanly OUTSIDE the filled well. The group itself never paints a box or
// clips children, so focus rings and error captions can never be cut off.
//
// Horizontal groups join the adjacent input wells with tight inner corners and
// a 1 px `outlineVariant` rule inside the well band. Vertical groups keep a
// calm `Theme.space100` gap between labelled fields so a label never touches
// the previous field's filled box.
Item {
    id: root

    default property alias content: flow.data

    /// Stacked instead of side by side, for a pair that reads top to bottom.
    property bool vertical: false

    implicitWidth: flow.implicitWidth
    implicitHeight: flow.implicitHeight

    Flow {
        id: flow
        flow: root.vertical ? Flow.TopToBottom : Flow.LeftToRight
        spacing: root.vertical ? Theme.space100 : 0
    }

    Component.onCompleted: root.assign()
    onVerticalChanged: root.assign()

    /// Tells every field in the group where it stands: joined horizontally on
    /// the input well band only, or cleanly stacked vertically.
    function assign() {
        const items = flow.children
        const count = items.length
        for (let index = 0; index < count; index += 1) {
            const child = items[index]
            // qmllint disable missing-property
            child.grouped = !root.vertical
            child.groupFirst = index === 0
            child.groupLast = index === count - 1
            child.groupSeparator = !root.vertical && index > 0
            child.groupVertical = root.vertical
            // qmllint enable missing-property
        }
    }
}
