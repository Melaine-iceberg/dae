pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// Collapsible staging basket ("暂存篮") docked in the sidebar. Accepts drops
// from any directory or external app, lets the user drag collected paths back
// out natively, and triggers one-click copy/move/compress/bulk-rename into the
// active folder.
Item {
    id: shelf

    property string activeDirectory: ""
    property bool remoteActive: false
    property real dpr: Screen.devicePixelRatio

    readonly property var items: {
        try {
            const parsed = JSON.parse(ShelfStore.itemsJson)
            return Array.isArray(parsed) ? parsed : []
        } catch (error) {
            return []
        }
    }
    readonly property int itemCount: ShelfStore.count
    readonly property bool hasContent: ShelfStore.panelOpen || shelf.itemCount > 0
    readonly property bool expanded: ShelfStore.panelOpen
    readonly property bool canActOnTarget: !shelf.remoteActive
        && shelf.activeDirectory !== "" && shelf.itemCount > 0

    signal copyHereRequested(var paths)
    signal moveHereRequested(var paths)
    signal compressRequested(var paths)
    signal bulkRenameRequested(var paths)

    /// §6.2: the row's context menu. It carries the remove action, so the
    /// mark that used to need a hover has an entrance a pointer reaches
    /// without one.
    Menu {
        id: shelfMenu
        anchors.fill: parent
        dark: Theme.dark
        property int removeIndex: -1
        onActionTriggered: function (id) {
            if (id === "remove" && shelfMenu.removeIndex >= 0)
                ShelfStore.removeAt(shelfMenu.removeIndex)
        }
    }

    visible: shelf.hasContent
    height: visible ? (shelf.expanded
        ? 36 + (shelf.itemCount > 0 ? Math.min(shelfList.contentHeight, 152) + 34 : 52)
        : 36) : 0

    Rectangle {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.leftMargin: 8
        anchors.rightMargin: 8
        anchors.top: parent.top
        height: Theme.ruleWidth(shelf.dpr)
        color: Theme.hairline
    }

    Rectangle {
        anchors.fill: parent
        anchors.margins: 4
        radius: Theme.radiusMd
        color: shelfDropArea.containsDrag ? Theme.accentSoft : "transparent"
        border.width: shelfDropArea.containsDrag ? 1 : 0
        border.color: Theme.accent
        Accessible.ignored: true
    }

    DropArea {
        id: shelfDropArea
        anchors.fill: parent
        keys: ["text/uri-list"]

        onEntered: function (drag) {
            const paths = Workspace.localDropPaths(drag.urls)
            if (paths.length === 0)
                drag.accepted = false
            else
                drag.accept(Qt.CopyAction)
        }
        onDropped: function (drop) {
            const paths = Workspace.localDropPaths(drop.urls)
            if (paths.length === 0) {
                drop.accepted = false
                return
            }
            drop.accept(Qt.CopyAction)
            ShelfStore.addPaths(paths)
        }
    }

    Item {
        id: headerBar
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        height: 36

        Rectangle {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.leftMargin: 8
            anchors.rightMargin: 8
            anchors.top: parent.top
            anchors.topMargin: 4
            anchors.bottom: parent.bottom
            radius: Theme.radiusSm
            color: headerMouse.containsMouse ? Theme.hover : "transparent"
            Accessible.ignored: true

            Behavior on color {
                enabled: Theme.motion
                ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
            }
        }

        Item {
            anchors.fill: parent
            Accessible.role: Accessible.Button
            Accessible.name: shelf.itemCount > 0
                ? qsTr("暂存篮，已收录 %n 项", "", shelf.itemCount)
                : qsTr("暂存篮")
            Accessible.onPressAction: ShelfStore.togglePanel()

            Glyph {
                x: 14
                anchors.verticalCenter: parent.verticalCenter
                width: 12
                height: 12
                kind: "chevron"
                rotation: shelf.expanded ? 90 : 0
                dpr: shelf.dpr
                tint: headerMouse.containsMouse ? Theme.inkSecondary : Theme.inkTertiary

                Behavior on rotation {
                    enabled: Theme.motion
                    SpringAnimation {
                        spring: Theme.springSpatialFast
                        damping: Theme.dampSpatialFast
                        epsilon: 0.5
                    }
                }
            }

            Text {
                x: 32
                anchors.verticalCenter: parent.verticalCenter
                text: qsTr("暂存篮")
                color: Theme.inkSecondary
                font.pixelSize: Theme.typeMicro
                font.weight: Theme.weightEmphasis
                textFormat: Text.PlainText
            }

            Text {
                anchors.verticalCenter: parent.verticalCenter
                anchors.right: clearBtn.visible ? clearBtn.left : parent.right
                anchors.rightMargin: clearBtn.visible ? 6 : 14
                text: ShelfStore.summaryText !== "" ? ShelfStore.summaryText : qsTr("空")
                color: Theme.inkTertiary
                font.pixelSize: Theme.typeMicro
                font.features: { "tnum": 1 }
                textFormat: Text.PlainText
            }

            MouseArea {
                id: headerMouse
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                Accessible.ignored: true
                onClicked: ShelfStore.togglePanel()
            }

            Item {
                id: clearBtn
                anchors.right: parent.right
                anchors.rightMargin: 12
                anchors.verticalCenter: parent.verticalCenter
                width: 20
                height: 20
                visible: shelf.itemCount > 0

                Accessible.role: Accessible.Button
                Accessible.name: qsTr("清空暂存篮")
                Accessible.onPressAction: ShelfStore.clear()

                Rectangle {
                    anchors.fill: parent
                    radius: width / 2
                    color: clearBtnMouse.containsMouse ? Theme.hover : "transparent"
                    Behavior on color {
                        enabled: Theme.motion
                        ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                    }
                }

                Glyph {
                    anchors.centerIn: parent
                    width: 11
                    height: 11
                    kind: "close"
                    dpr: shelf.dpr
                    tint: clearBtnMouse.containsMouse ? Theme.ink : Theme.inkTertiary
                }

                ToolTip { text: qsTr("清空暂存篮") }

                MouseArea {
                    id: clearBtnMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    Accessible.ignored: true
                    onClicked: ShelfStore.clear()
                }
            }
        }
    }

    Text {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: headerBar.bottom
        anchors.topMargin: 8
        anchors.leftMargin: 16
        anchors.rightMargin: 16
        visible: shelf.expanded && shelf.itemCount === 0
        text: qsTr("暂无暂存项目")
        color: Theme.inkTertiary
        font.pixelSize: Theme.typeMicro
        wrapMode: Text.Wrap
        textFormat: Text.PlainText
    }

    ListView {
        id: shelfList
        visible: shelf.expanded && shelf.itemCount > 0
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: headerBar.bottom
        height: visible ? Math.min(contentHeight, 152) : 0
        clip: true
        reuseItems: true
        boundsBehavior: Flickable.StopAtBounds
        model: shelf.items

        delegate: Item {
            id: shelfRow
            required property int index
            required property var modelData

            width: ListView.view.width
            height: 28

            property bool draggingOut: false
            property real pressX: 0
            property real pressY: 0

            /// §6.2: a shelf row is a tab stop, so the remove mark is reachable
            /// without a pointer over it; Delete removes the focused row.
            activeFocusOnTab: true
            Keys.onDeletePressed: ShelfStore.removeAt(shelfRow.index)

            Rectangle {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.leftMargin: 8
                anchors.rightMargin: 8
                anchors.top: parent.top
                anchors.bottom: parent.bottom
                radius: Theme.radiusSm
                color: shelfRowMouse.containsMouse ? Theme.hover : "transparent"
            }

            FileIcon {
                id: shelfIcon
                anchors.left: parent.left
                anchors.leftMargin: 16
                anchors.verticalCenter: parent.verticalCenter
                width: 14
                height: 14
                edge: 14
                dpr: shelf.dpr
                category: shelfRow.modelData.isDir
                    ? "folder" : (shelfRow.modelData.category || "file")
                path: shelfRow.modelData.path
                tint: shelfRow.modelData.exists
                    ? Theme.fileColor(shelfIcon.category) : Theme.danger
                outline: shelfRow.modelData.exists ? Theme.inkTertiary : Theme.danger
            }

            Text {
                anchors.left: shelfIcon.right
                anchors.leftMargin: 8
                anchors.right: removeShelfRow.left
                anchors.rightMargin: 4
                anchors.verticalCenter: parent.verticalCenter
                text: shelfRow.modelData.name + (shelfRow.modelData.parent !== "" ? " · " + shelfRow.modelData.parent : "")
                color: shelfRow.modelData.exists ? Theme.ink : Theme.inkTertiary
                font.pixelSize: Theme.typeMicro
                elide: Text.ElideMiddle
                textFormat: Text.PlainText
            }

            MouseArea {
                id: shelfRowMouse
                anchors.fill: parent
                anchors.rightMargin: 24
                hoverEnabled: true
                cursorShape: Qt.OpenHandCursor
                acceptedButtons: Qt.LeftButton | Qt.RightButton
                Accessible.role: Accessible.ListItem
                Accessible.name: qsTr("暂存项 %1").arg(shelfRow.modelData.name)
                onPressed: function (mouse) {
                    shelfRow.pressX = mouse.x
                    shelfRow.pressY = mouse.y
                    shelfRow.draggingOut = false
                }
                onPositionChanged: function (mouse) {
                    if (!(mouse.buttons & Qt.LeftButton) || shelfRow.draggingOut)
                        return
                    const dx = mouse.x - shelfRow.pressX
                    const dy = mouse.y - shelfRow.pressY
                    if (dx * dx + dy * dy < 36)
                        return
                    shelfRow.draggingOut = true
                    const paths = ShelfStore.allPaths()
                    if (paths.length > 0) {
                        Workspace.startDragOut(
                            paths, "any", String(Theme.accent), paths.length,
                            qsTr("从暂存篮拖出 %n 项", "", paths.length),
                            String(Theme.ink), String(Theme.canvas))
                    }
                }
                onReleased: shelfRow.draggingOut = false
                /// §6.2: the same remove action the hover mark carries.
                onClicked: function (mouse) {
                    if (mouse.button !== Qt.RightButton)
                        return
                    shelfMenu.removeIndex = shelfRow.index
                    const point = shelfRowMouse.mapToItem(shelfMenu, mouse.x, mouse.y)
                    shelfMenu.openAt(point.x, point.y, [
                        { id: "remove", label: qsTr("从暂存篮移除"), glyph: "close" }
                    ])
                }
            }

            Item {
                id: removeShelfRow
                anchors.right: parent.right
                anchors.rightMargin: 12
                anchors.verticalCenter: parent.verticalCenter
                width: 18
                height: 18
                /// Hover, the pointer over the mark itself, or keyboard focus on
                /// the row — never hover alone.
                visible: shelfRowMouse.containsMouse || removeShelfMouse.containsMouse
                    || shelfRow.activeFocus

                Accessible.role: Accessible.Button
                Accessible.name: qsTr("从暂存篮移除 %1").arg(shelfRow.modelData.name)
                Accessible.onPressAction: ShelfStore.removeAt(shelfRow.index)

                Rectangle {
                    anchors.fill: parent
                    radius: width / 2
                    color: removeShelfMouse.containsMouse ? Theme.hover : "transparent"
                    Behavior on color {
                        enabled: Theme.motion
                        ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                    }
                }

                Glyph {
                    anchors.centerIn: parent
                    width: 9
                    height: 9
                    kind: "close"
                    dpr: shelf.dpr
                    tint: removeShelfMouse.containsMouse ? Theme.ink : Theme.inkTertiary
                }

                ToolTip { text: qsTr("移除") }

                MouseArea {
                    id: removeShelfMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    Accessible.ignored: true
                    onClicked: ShelfStore.removeAt(shelfRow.index)
                }
            }
        }
    }

    ScrollBar {
        target: shelfList.visible ? shelfList : null
        anchors.right: parent.right
        anchors.rightMargin: 2
        y: shelfList.y
    }

    Row {
        visible: shelf.expanded && shelf.itemCount > 0
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.leftMargin: 10
        anchors.rightMargin: 10
        anchors.bottom: parent.bottom
        anchors.bottomMargin: 6
        height: 24
        spacing: 4

        component ShelfBtn: Item {
            id: btn
            property string label: ""
            property bool actionEnabled: true
            signal clicked()

            readonly property bool pressed: btnMouse.pressed && btn.actionEnabled

            width: (parent.width - 12) / 4
            height: 24
            opacity: btn.actionEnabled ? 1 : 0.38

            activeFocusOnTab: btn.actionEnabled || btn.activeFocus
            Keys.onReturnPressed: if (btn.actionEnabled) { btnRipple.pulse(); btn.clicked() }
            Keys.onSpacePressed: if (btn.actionEnabled) { btnRipple.pulse(); btn.clicked() }

            Accessible.role: Accessible.Button
            Accessible.name: btn.label
            Accessible.onPressAction: { if (btn.actionEnabled) btn.clicked() }

            Rectangle {
                id: btnPlate
                anchors.fill: parent
                radius: btn.pressed ? Theme.radiusButtonPress : height / 2
                color: btn.pressed ? Theme.accentSoftStrong
                    : (btnMouse.containsMouse && btn.actionEnabled
                        ? Theme.accentSoft : Theme.secondaryContainer)
                border.width: btn.activeFocus ? 2 : 0
                border.color: Theme.accent

                Behavior on color {
                    enabled: Theme.motion
                    ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                }
                Behavior on radius {
                    enabled: Theme.motion
                    SpringAnimation { spring: Theme.springSpatialFast; damping: Theme.dampSpatialFast; epsilon: 0.25 }
                }

                InkRipple { id: btnRipple; radius: btnPlate.radius }
            }

            Text {
                anchors.centerIn: parent
                width: parent.width - 6
                horizontalAlignment: Text.AlignHCenter
                text: btn.label
                color: Theme.inkOnSecondaryContainer
                font.pixelSize: Theme.typeMicro
                font.weight: Theme.weightStrong
                elide: Text.ElideRight
                textFormat: Text.PlainText
            }

            MouseArea {
                id: btnMouse
                anchors.fill: parent
                hoverEnabled: true
                enabled: btn.actionEnabled
                cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                Accessible.ignored: true
                onPressed: function (mouse) { if (btn.actionEnabled) btnRipple.burst(mouse.x, mouse.y) }
                onReleased: btnRipple.release()
                onCanceled: btnRipple.release()
                onClicked: btn.clicked()
            }
        }

        ShelfBtn {
            label: qsTr("复制至此")
            actionEnabled: shelf.canActOnTarget
            onClicked: shelf.copyHereRequested(ShelfStore.allPaths())
        }
        ShelfBtn {
            label: qsTr("移动至此")
            actionEnabled: shelf.canActOnTarget
            onClicked: shelf.moveHereRequested(ShelfStore.allPaths())
        }
        ShelfBtn {
            label: qsTr("压缩")
            actionEnabled: shelf.canActOnTarget
            onClicked: shelf.compressRequested(ShelfStore.allPaths())
        }
        ShelfBtn {
            label: qsTr("重命名")
            actionEnabled: shelf.itemCount > 0
            onClicked: shelf.bulkRenameRequested(ShelfStore.allPaths())
        }
    }
}
