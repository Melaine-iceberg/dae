pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// Tag pill flow shared by single- and multi-selection states in `Inspector.qml`.
Flow {
    id: tagFlow

    property var inspector: null

    width: parent ? parent.width : 0
    spacing: 6
    visible: tagFlow.inspector !== null
        && tagFlow.inspector.paths.length > 0
        && tagFlow.inspector.allTags.length > 0

    Repeater {
        model: tagFlow.inspector !== null ? tagFlow.inspector.allTags : []

        Rectangle {
            id: tagChip
            required property var modelData
            readonly property bool on: {
                if (tagFlow.inspector === null)
                    return false
                const current = tagFlow.inspector.currentTags
                for (let index = 0; index < current.length; index += 1) {
                    if (current[index].id === modelData.id)
                        return true
                }
                return false
            }

            width: chipRow.implicitWidth + 18
            height: Theme.controlXs + 2
            radius: Theme.radiusSm
            color: on ? Theme.selection : "transparent"
            border.width: on ? 0 : 1
            border.color: Theme.outlineVariant
            opacity: tagMouse.containsMouse ? 1 : (on ? 1 : 0.72)

            Row {
                id: chipRow
                anchors.centerIn: parent
                spacing: 5

                Rectangle {
                    width: 6
                    height: 6
                    radius: 3
                    anchors.verticalCenter: parent.verticalCenter
                    color: Theme.tagColorFor(tagChip.modelData.color)
                }

                Text {
                    anchors.verticalCenter: parent.verticalCenter
                    text: tagChip.modelData.name
                    color: tagChip.on ? Theme.selectionInk : Theme.inkSecondary
                    font.pixelSize: Theme.typeCaption
                    font.weight: tagChip.on ? Theme.weightStrong : Font.Normal
                    textFormat: Text.PlainText
                }
            }

            MouseArea {
                id: tagMouse
                Accessible.role: Accessible.CheckBox
                Accessible.name: tagChip.modelData.name
                Accessible.checkable: true
                Accessible.checked: tagChip.on
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onClicked: if (tagFlow.inspector !== null) TagStore.toggleTag(tagFlow.inspector.paths, tagChip.modelData.id)
            }
        }
    }
}
