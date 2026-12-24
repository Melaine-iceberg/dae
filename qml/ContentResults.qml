pragma ComponentBehavior: Bound
import QtQuick
import QtQml.Models
import dae 1.0
import "Localize.js" as Localize

// Grouped content-search results: one header row per file, then one row per
// match. The backend has already trimmed each line and turned its character
// ranges into spans, so a delegate only paints `lineHtml`.
Item {
    id: root

    property var model: null
    property color headerColor: Theme.canvas
    property int currentIndex: -1

    readonly property color contentColor: Theme.content
    readonly property color textColor: Theme.ink
    readonly property color mutedColor: Theme.inkSecondary
    readonly property color hairline: Theme.hairline

    signal previewRequested(string path)

    function openCurrent() {
        if (model === null || currentIndex < 0)
            return
        const path = model.pathAt(currentIndex)
        if (path !== "")
            Workspace.openPath(path)
    }

    function takeFocus() {
        list.forceActiveFocus()
    }

    Rectangle {
        anchors.fill: parent
        color: root.contentColor
    }

    Rectangle {
        id: columnHeader
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        height: Theme.controlXl
        color: root.headerColor

        Text {
            x: 16
            anchors.verticalCenter: parent.verticalCenter
            text: qsTr("内容匹配")
            color: Theme.inkTertiary
            font.pixelSize: Theme.typeMicro
            font.weight: Font.Medium
            textFormat: Text.PlainText
        }

        Text {
            anchors.right: parent.right
            anchors.rightMargin: 16
            anchors.verticalCenter: parent.verticalCenter
            text: root.model !== null ? Localize.message(root.model.status) : ""
            color: root.mutedColor
            font.pixelSize: Theme.typeMicro
            textFormat: Text.PlainText
        }
    }

    Text {
        x: 24
        anchors.top: columnHeader.bottom
        anchors.topMargin: 24
        width: Math.min(parent.width - 48, 420)
        visible: root.model !== null && root.model.finished && root.model.loaded === 0
        text: root.model !== null && root.model.status !== ""
            ? Localize.message(root.model.status) : qsTr("没有匹配内容")
        color: Theme.inkSecondary
        font.pixelSize: Theme.typeBody
        textFormat: Text.PlainText
        wrapMode: Text.Wrap
        lineHeight: Theme.leadingBody
    }

    ListView {
        id: list
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: columnHeader.bottom
        anchors.bottom: parent.bottom
        model: root.model
        reuseItems: true
        cacheBuffer: 1200
        clip: true
        focus: true
        activeFocusOnTab: true
        boundsBehavior: Flickable.StopAtBounds
        currentIndex: -1

        Keys.onPressed: function (event) {
            if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter) {
                root.openCurrent()
                event.accepted = true
            }
        }

        delegate: DelegateChooser {
            id: resultChooser
            role: "isHeader"

            DelegateChoice {
                roleValue: true

                Item {
                    id: headerRow

                    required property int index
                    required property string fileName
                    required property string filePath
                    required property string relativePath
                    required property int matchCount

                    width: list.width
                    height: 30

                    /// A group header is a label over the hits, and the only
                    /// thing to press in it is 定位, which is its own button.
                    Accessible.role: Accessible.StaticText
                    Accessible.name: headerRow.relativePath || headerRow.fileName

                    Rectangle {
                        anchors.fill: parent
                        color: headerMouse.containsMouse ? Theme.hover : Theme.inset
                    }

                    Text {
                        x: 16
                        anchors.verticalCenter: parent.verticalCenter
                        width: Math.max(0, headerRow.width - 230)
                        text: headerRow.relativePath || headerRow.fileName
                        color: root.textColor
                        font.pixelSize: Theme.typeCaption
                        font.weight: Font.Medium
                        textFormat: Text.PlainText
                        elide: Text.ElideMiddle
                    }

                    Text {
                        anchors.right: revealButton.left
                        anchors.rightMargin: 12
                        anchors.verticalCenter: parent.verticalCenter
                        text: headerRow.matchCount + qsTr(" 处")
                        color: root.mutedColor
                        font.pixelSize: Theme.typeMicro
                        textFormat: Text.PlainText
                    }

                    Item {
                        id: revealButton
                        z: 2
                        anchors.right: parent.right
                        anchors.rightMargin: 10
                        anchors.verticalCenter: parent.verticalCenter
                        width: 34
                        height: Theme.controlXs

                        /// "定位" is drawn as text inside a strip; the strip is
                        /// the control, and it reveals the file in the listing.
                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("定位")
                        Accessible.onPressAction: Workspace.reveal(headerRow.filePath)

                        Text {
                            anchors.centerIn: parent
                            text: qsTr("定位")
                            color: root.mutedColor
                            font.pixelSize: Theme.typeMicro
                            textFormat: Text.PlainText
                        }

                        MouseArea {
                            anchors.fill: parent
                            cursorShape: Qt.PointingHandCursor
                            onClicked: Workspace.reveal(headerRow.filePath)
                        }
                    }

                    MouseArea {
                        id: headerMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        acceptedButtons: Qt.LeftButton
                        onClicked: {
                            list.forceActiveFocus()
                            list.currentIndex = headerRow.index
                            root.currentIndex = headerRow.index
                            root.previewRequested(headerRow.filePath)
                        }
                        onDoubleClicked: Workspace.openPath(headerRow.filePath)
                    }
                }
            }

            DelegateChoice {
                roleValue: false

                Item {
                    id: matchRow

                    required property int index
                    required property string fileName
                    required property string filePath
                    required property int lineNumber
                    required property string lineText
                    required property string lineHtml

                    readonly property bool selected: matchRow.index === list.currentIndex

                    width: list.width
                    height: 24

                    /// A hit is read as "file, line, text".
                    Accessible.role: Accessible.ListItem
                    Accessible.name: matchRow.fileName + " · " + qsTr("%n 行", "", matchRow.lineNumber)
                    Accessible.description: matchRow.lineText
                    Accessible.selectable: true
                    Accessible.selected: matchRow.selected
                    Accessible.onPressAction: {
                        list.forceActiveFocus()
                        list.currentIndex = matchRow.index
                        root.currentIndex = matchRow.index
                        root.previewRequested(matchRow.filePath)
                    }

                    Rectangle {
                        anchors.fill: parent
                        color: matchRow.selected
                            ? Theme.accentSoft
                            : (matchMouse.containsMouse ? Theme.hover : "transparent")
                    }

                    Rectangle {
                        anchors.left: parent.left
                        anchors.top: parent.top
                        anchors.bottom: parent.bottom
                        width: 3
                        color: Theme.accent
                        visible: matchRow.selected
                    }

                    Text {
                        anchors.left: parent.left
                        anchors.leftMargin: 16
                        anchors.verticalCenter: parent.verticalCenter
                        width: 42
                        horizontalAlignment: Text.AlignRight
                        text: matchRow.lineNumber
                        color: root.mutedColor
                        font.pixelSize: Theme.typeMicro
                        font.family: Theme.monoFamily
                        font.preferShaping: false
                        textFormat: Text.PlainText
                    }

                    Text {
                        anchors.left: parent.left
                        anchors.leftMargin: 66
                        anchors.right: parent.right
                        anchors.rightMargin: 16
                        anchors.verticalCenter: parent.verticalCenter
                        text: matchRow.lineHtml
                        color: root.textColor
                        font.pixelSize: Theme.typeCaption
                        font.family: Theme.monoFamily
                        textFormat: Text.StyledText
                        elide: Text.ElideRight
                        clip: true
                    }

                    MouseArea {
                        id: matchMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        acceptedButtons: Qt.LeftButton
                        onClicked: {
                            list.forceActiveFocus()
                            list.currentIndex = matchRow.index
                            root.currentIndex = matchRow.index
                            root.previewRequested(matchRow.filePath)
                        }
                        onDoubleClicked: Workspace.openPath(matchRow.filePath)
                    }
                }
            }
        }

        onCurrentIndexChanged: root.currentIndex = currentIndex
    }

    /// The result list is the only scroller under the fixed column header.
    ScrollBar {
        target: list
        anchors.right: parent.right
        anchors.rightMargin: 2
        anchors.top: columnHeader.bottom
        anchors.bottom: parent.bottom
    }
}
