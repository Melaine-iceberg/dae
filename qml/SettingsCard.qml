pragma ComponentBehavior: Bound
import QtQuick

// Material 2026 Wrapped segmented card container for settings pages.
// Visible child rows/blocks are measured dynamically so hiding a platform row
// re-rounds its neighbours automatically.
Item {
    id: card

    default property alias content: cardColumn.data

    width: parent ? parent.width : 0
    height: cardColumn.implicitHeight

    // The children are typed `Item`; the two optional segment hints are
    // declared by SettingsRow and SettingsBlock only.
    // qmllint disable missing-property
    readonly property var segments: {
        const out = []
        const kids = cardColumn.children
        for (let index = 0; index < kids.length; index += 1) {
            const kid = kids[index]
            if (!kid.visible || kid.height <= 0)
                continue
            if (kid.segmentJoin === true && out.length > 0) {
                const previous = out[out.length - 1]
                previous.h = kid.y + kid.height - previous.y
                continue
            }
            out.push({
                y: kid.y,
                h: kid.height,
                row: kid.isSettingsRow === true ? kid : null
            })
        }
        return out
    }
    // qmllint enable missing-property

    Repeater {
        model: card.segments

        delegate: Rectangle {
            id: tile

            required property var modelData
            required property int index

            readonly property real topCorner: tile.index === 0
                ? Theme.radiusSegOuter : Theme.radiusSegInner
            readonly property real bottomCorner: tile.index === card.segments.length - 1
                ? Theme.radiusSegOuter : Theme.radiusSegInner
            // qmllint disable missing-property
            readonly property bool hovered: tile.modelData.row !== null
                && tile.modelData.row.hovered === true
            // qmllint enable missing-property

            y: tile.modelData.y
            width: card.width
            height: tile.modelData.h
            topLeftRadius: tile.topCorner
            topRightRadius: tile.topCorner
            bottomLeftRadius: tile.bottomCorner
            bottomRightRadius: tile.bottomCorner
            color: Theme.raised

            Rectangle {
                anchors.fill: parent
                topLeftRadius: tile.topCorner
                topRightRadius: tile.topCorner
                bottomLeftRadius: tile.bottomCorner
                bottomRightRadius: tile.bottomCorner
                color: Theme.hover
                opacity: tile.hovered ? 1 : 0

                Behavior on opacity {
                    enabled: Theme.motion
                    NumberAnimation {
                        duration: Theme.motionFast
                        easing.type: Theme.motionEaseEffects
                    }
                }
            }
        }
    }

    Column {
        id: cardColumn
        x: 16
        width: card.width - 32
        spacing: 2
    }
}
