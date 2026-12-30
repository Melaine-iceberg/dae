pragma ComponentBehavior: Bound
import QtQuick

// Page hero for settings tabs: tonal shape badge beside the page title and an
// optional trailing action slot.
Item {
    id: header

    property string title: ""
    property string glyph: ""
    default property alias trailing: trailingHost.data

    width: parent ? parent.width : 0
    height: 84

    onVisibleChanged: {
        if (header.visible && Theme.motion)
            badgeEntrance.restart()
    }

    Rectangle {
        id: badge

        x: 0
        anchors.verticalCenter: parent.verticalCenter
        width: 48
        height: 48
        radius: Theme.radiusControl
        color: Theme.primaryContainer

        Glyph {
            anchors.centerIn: parent
            width: 24
            height: 24
            kind: header.glyph
            tint: Theme.inkOnPrimaryContainer
        }

        SequentialAnimation {
            id: badgeEntrance

            ParallelAnimation {
                PropertyAction { target: badge; property: "scale"; value: 0.92 }
                PropertyAction { target: badge; property: "opacity"; value: 0.6 }
            }
            ParallelAnimation {
                NumberAnimation {
                    target: badge
                    property: "scale"
                    to: 1
                    duration: Theme.motionFast
                    easing.type: Theme.motionEaseEffects
                }
                NumberAnimation {
                    target: badge
                    property: "opacity"
                    to: 1
                    duration: Theme.motionFast
                    easing.type: Theme.motionEaseEffects
                }
            }
        }
    }

    Text {
        anchors.left: badge.right
        anchors.leftMargin: 16
        anchors.right: trailingHost.left
        anchors.rightMargin: 12
        anchors.verticalCenter: parent.verticalCenter
        text: header.title
        color: Theme.ink
        font.pixelSize: Theme.typeHeadlineSmall
        font.weight: Font.Medium
        font.variableAxes: Theme.fontAxesHero
        textFormat: Text.PlainText
        elide: Text.ElideRight
        Accessible.role: Accessible.Heading
        Accessible.name: header.title
    }

    Item {
        id: trailingHost
        anchors.right: parent.right
        anchors.verticalCenter: parent.verticalCenter
        width: childrenRect.width
        height: childrenRect.height
    }
}
