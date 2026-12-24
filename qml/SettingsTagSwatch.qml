pragma ComponentBehavior: Bound
import QtQuick

// Tag colour swatch dot with Expressive press spring and non-colour selection
// ring + check mark.
Rectangle {
    id: swatch

    property int option: 0
    property bool selected: false

    signal clicked()

    width: 20
    height: 20
    radius: width / 2
    color: Theme.tagColor(option)
    scale: tagSwatchMouse.pressed ? 0.86 : 1

    Behavior on scale {
        enabled: Theme.motion
        SpringAnimation {
            spring: Theme.springSpatialFast
            damping: Theme.dampSpatialFast
            epsilon: 0.01
        }
    }

    Accessible.role: Accessible.RadioButton
    Accessible.name: qsTr("标签颜色 %1").arg(swatch.option + 1)
    Accessible.checkable: true
    Accessible.checked: swatch.selected
    Accessible.onPressAction: swatch.clicked()

    Rectangle {
        anchors.centerIn: parent
        width: parent.width + 6
        height: parent.height + 6
        radius: width / 2
        color: "transparent"
        border.width: 2
        border.color: Theme.ink
        visible: swatch.selected
    }

    Glyph {
        anchors.centerIn: parent
        width: 12
        height: 12
        visible: swatch.selected
        kind: "check"
        tint: Theme.readableInk(swatch.color, Theme.white)
    }

    MouseArea {
        id: tagSwatchMouse
        anchors.fill: parent
        cursorShape: Qt.PointingHandCursor
        onClicked: swatch.clicked()
    }
}
