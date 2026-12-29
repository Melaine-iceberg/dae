pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// Key/value (or on-demand text action) metadata row extracted from `Inspector.qml`.
Item {
    id: metaRow

    property string key: ""
    property var value: ""
    property string actionLabel: ""

    signal actionClicked()

    width: parent ? parent.width : 0
    height: Theme.controlMd

    Rectangle {
        anchors.fill: parent
        anchors.topMargin: 1
        anchors.bottomMargin: 1
        radius: Theme.radiusSegInner
        color: metaRow.actionLabel !== "" && actionMouse.containsMouse
            ? Theme.hover : Theme.surfaceContainerLowest
        opacity: metaRow.actionLabel !== "" && actionMouse.containsMouse ? 1 : 0.72
    }

    Rectangle {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.leftMargin: 8
        anchors.rightMargin: 8
        y: Math.round((parent.height - height) * Screen.devicePixelRatio)
            / Screen.devicePixelRatio
        height: Theme.ruleWidth(Screen.devicePixelRatio)
        color: Theme.hairline
    }

    Text {
        id: keyLabel
        anchors.left: parent.left
        anchors.leftMargin: 8
        anchors.verticalCenter: parent.verticalCenter
        width: Math.min(implicitWidth, metaRow.width * 0.42)
        text: metaRow.key
        color: Theme.inkTertiary
        font.family: Theme.uiFamily
        font.pixelSize: Theme.typeCaption
        elide: Text.ElideRight
        textFormat: Text.PlainText
    }

    Text {
        id: valueLabel
        anchors.left: keyLabel.right
        anchors.leftMargin: 12
        anchors.right: parent.right
        anchors.rightMargin: 8
        anchors.verticalCenter: parent.verticalCenter
        horizontalAlignment: Text.AlignRight
        visible: metaRow.actionLabel === ""
        text: metaRow.value
        color: Theme.inkSecondary
        font.pixelSize: Theme.typeCaption
        font.features: { "tnum": 1 }
        elide: Text.ElideMiddle
        textFormat: Text.PlainText
    }

    Text {
        id: actionLabelText
        anchors.left: keyLabel.right
        anchors.leftMargin: 12
        anchors.right: parent.right
        anchors.rightMargin: 8
        anchors.verticalCenter: parent.verticalCenter
        horizontalAlignment: Text.AlignRight
        visible: metaRow.actionLabel !== ""
        text: metaRow.actionLabel
        color: actionMouse.containsMouse ? Theme.accentHover : Theme.accent
        font.pixelSize: Theme.typeCaption
        elide: Text.ElideRight
        textFormat: Text.PlainText
    }

    MouseArea {
        id: actionMouse
        anchors.fill: parent
        enabled: metaRow.actionLabel !== ""
        hoverEnabled: enabled
        cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
        Accessible.role: Accessible.Button
        Accessible.name: metaRow.actionLabel !== ""
            ? metaRow.actionLabel : metaRow.key
        onClicked: metaRow.actionClicked()
    }
}
