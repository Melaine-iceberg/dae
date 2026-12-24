pragma ComponentBehavior: Bound
import QtQuick
import QtQml.Models

// Keyboard shortcuts page extracted from `SettingsPanel.qml`.
Item {
    id: shortcutsPage

    property var rows: []
    property var shortcutMap: ({})
    property string errorText: ""
    property var bindingForFn: null
    property var bindingTextFn: null

    signal captureRequested(string id, string label)
    signal resetAllRequested()
    signal resetOneRequested(string id)

    SettingsPageHeader {
        id: shortcutsHeader
        x: 24
        y: 20
        width: Math.min(Theme.readingMaxWidth, Math.max(320, shortcutsPage.width - 48))
        title: qsTr("快捷键")
        glyph: "list"

        M3Button {
            variant: "quiet"
            size: "md"
            label: qsTr("全部恢复默认")
            onClicked: shortcutsPage.resetAllRequested()
        }
    }

    Rectangle {
        id: shortcutErrorBanner
        x: 24
        y: shortcutsHeader.y + shortcutsHeader.height
        width: Math.min(Theme.readingMaxWidth, Math.max(320, shortcutsPage.width - 48))
        height: shortcutErrorLabel.implicitHeight + 16
        visible: shortcutsPage.errorText !== ""
        radius: Theme.radiusMd
        color: Theme.errorContainer

        Text {
            id: shortcutErrorLabel
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.leftMargin: 14
            anchors.rightMargin: 14
            anchors.verticalCenter: parent.verticalCenter
            text: shortcutsPage.errorText
            color: Theme.inkOnErrorContainer
            font.pixelSize: Theme.typeCaption
            wrapMode: Text.WordWrap
        }
    }

    ListView {
        id: shortcutList
        x: 24
        y: shortcutsPage.errorText !== ""
            ? shortcutErrorBanner.y + shortcutErrorBanner.height + 8
            : shortcutsHeader.y + shortcutsHeader.height
        width: Math.min(Theme.readingMaxWidth, Math.max(320, shortcutsPage.width - 48))
        height: Math.max(0, shortcutsPage.height - y - 16)
        spacing: 2
        clip: true
        reuseItems: true
        cacheBuffer: 320
        boundsBehavior: Flickable.StopAtBounds
        model: shortcutsPage.rows

        delegate: DelegateChooser {
            role: "header"

            DelegateChoice {
                roleValue: true

                Item {
                    id: headerRow

                    required property var modelData
                    width: shortcutList.width
                    height: 42

                    Text {
                        x: 16
                        anchors.bottom: parent.bottom
                        anchors.bottomMargin: 8
                        text: headerRow.modelData.title
                        color: Theme.readableInk(Theme.inset, Theme.accent)
                        font.pixelSize: Theme.typeRow
                        font.weight: Theme.weightEmphasis
                        textFormat: Text.PlainText
                        Accessible.role: Accessible.Heading
                        Accessible.name: text
                    }
                }
            }

            DelegateChoice {
                roleValue: false

                Item {
                    id: shortcutRow

                    required property var modelData
                    readonly property bool isFirst: shortcutRow.modelData.first === true
                    readonly property bool isLast: shortcutRow.modelData.last === true
                    readonly property real topCorner: isFirst
                        ? Theme.radiusSegOuter : Theme.radiusSegInner
                    readonly property real bottomCorner: isLast
                        ? Theme.radiusSegOuter : Theme.radiusSegInner
                    readonly property string binding: {
                        const map = shortcutsPage.shortcutMap
                        void map
                        return shortcutsPage.bindingForFn !== null
                            ? shortcutsPage.bindingForFn(shortcutRow.modelData.id) : ""
                    }

                    width: shortcutList.width
                    height: 50

                    Rectangle {
                        anchors.fill: parent
                        topLeftRadius: shortcutRow.topCorner
                        topRightRadius: shortcutRow.topCorner
                        bottomLeftRadius: shortcutRow.bottomCorner
                        bottomRightRadius: shortcutRow.bottomCorner
                        color: Theme.raised

                        Rectangle {
                            anchors.fill: parent
                            topLeftRadius: parent.topLeftRadius
                            topRightRadius: parent.topRightRadius
                            bottomLeftRadius: parent.bottomLeftRadius
                            bottomRightRadius: parent.bottomRightRadius
                            color: Theme.hover
                            opacity: rowMouse.containsMouse
                                || keyMouse.containsMouse ? 1 : 0
                            Accessible.ignored: true

                            Behavior on opacity {
                                enabled: Theme.motion
                                NumberAnimation {
                                    duration: Theme.motionFast
                                    easing.type: Theme.motionEaseEffects
                                }
                            }
                        }

                        Text {
                            x: 16
                            width: Math.max(80, bindingKey.x - 28)
                            anchors.verticalCenter: parent.verticalCenter
                            text: shortcutRow.modelData.label
                            color: Theme.ink
                            font.pixelSize: Theme.typeBody
                            textFormat: Text.PlainText
                            elide: Text.ElideRight
                        }

                        Rectangle {
                            id: bindingKey
                            anchors.right: resetKey.left
                            anchors.rightMargin: 8
                            anchors.verticalCenter: parent.verticalCenter
                            width: Math.min(180, Math.max(58, bindingLabel.implicitWidth + 24))
                            height: Theme.controlMd
                            radius: height / 2
                            color: keyMouse.containsMouse || bindingKey.activeFocus
                                ? Theme.secondaryContainer
                                : Theme.surfaceContainer
                            border.width: bindingKey.activeFocus ? 2
                                : (keyMouse.containsMouse ? 1 : 0)
                            border.color: Theme.accent
                            activeFocusOnTab: true
                            Accessible.role: Accessible.Button
                            Accessible.name: qsTr("设置快捷键：%1").arg(shortcutRow.modelData.label)
                            Accessible.onPressAction: shortcutsPage.captureRequested(
                                shortcutRow.modelData.id, shortcutRow.modelData.label)
                            Keys.onReturnPressed: shortcutsPage.captureRequested(
                                shortcutRow.modelData.id, shortcutRow.modelData.label)
                            Keys.onSpacePressed: shortcutsPage.captureRequested(
                                shortcutRow.modelData.id, shortcutRow.modelData.label)

                            Behavior on color {
                                enabled: Theme.motion
                                ColorAnimation {
                                    duration: Theme.motionFast
                                    easing.type: Theme.motionEaseEffects
                                }
                            }

                            Text {
                                id: bindingLabel
                                anchors.centerIn: parent
                                width: parent.width - 14
                                horizontalAlignment: Text.AlignHCenter
                                text: shortcutsPage.bindingTextFn !== null
                                    ? shortcutsPage.bindingTextFn(shortcutRow.binding)
                                    : shortcutRow.binding
                                color: shortcutRow.binding
                                    ? (keyMouse.containsMouse
                                       ? Theme.inkOnSecondaryContainer : Theme.ink)
                                    : Theme.inkOnSurfaceVariant
                                font.pixelSize: Theme.typeCaption
                                font.weight: shortcutRow.binding
                                    ? Theme.weightStrong : Font.Normal
                                font.family: Theme.monoFamily
                                textFormat: Text.PlainText
                                elide: Text.ElideRight
                            }

                            MouseArea {
                                id: keyMouse
                                Accessible.role: Accessible.Button
                                Accessible.name: qsTr("设置快捷键：%1").arg(shortcutRow.modelData.label)
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: shortcutsPage.captureRequested(
                                    shortcutRow.modelData.id, shortcutRow.modelData.label)
                            }
                        }

                        Rectangle {
                            id: resetKey
                            anchors.right: parent.right
                            anchors.rightMargin: 12
                            anchors.verticalCenter: parent.verticalCenter
                            width: 28
                            height: 28
                            radius: 14
                            color: shortcutResetMouse.containsMouse || resetKey.activeFocus
                                ? Theme.hover : "transparent"
                            border.width: resetKey.activeFocus ? 2 : 0
                            border.color: Theme.accent
                            activeFocusOnTab: true

                            Accessible.role: Accessible.Button
                            Accessible.name: qsTr("恢复默认快捷键")
                            Accessible.description: shortcutRow.modelData.label
                            Accessible.onPressAction: shortcutsPage.resetOneRequested(shortcutRow.modelData.id)
                            Keys.onReturnPressed: shortcutsPage.resetOneRequested(shortcutRow.modelData.id)
                            Keys.onSpacePressed: shortcutsPage.resetOneRequested(shortcutRow.modelData.id)

                            Glyph {
                                anchors.centerIn: parent
                                width: 14
                                height: 14
                                kind: "undo"
                                tint: shortcutResetMouse.containsMouse
                                    ? Theme.ink : Theme.inkOnSurfaceVariant
                            }

                            ToolTip {
                                text: qsTr("恢复默认快捷键")
                            }

                            MouseArea {
                                id: shortcutResetMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: shortcutsPage.resetOneRequested(shortcutRow.modelData.id)
                            }
                        }
                    }

                    MouseArea {
                        id: rowMouse
                        Accessible.ignored: true
                        z: -1
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: shortcutsPage.captureRequested(
                            shortcutRow.modelData.id, shortcutRow.modelData.label)
                    }
                }
            }
        }
    }

    ScrollBar {
        target: shortcutsPage.visible ? shortcutList : null
        anchors.right: parent.right
        anchors.rightMargin: 12
        y: shortcutList.y
        height: shortcutList.height
    }
}
