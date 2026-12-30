pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// The outcome line: one snackbar per finished operation, stacked at the bottom
// centre of the content area.
//
// The snackbar matches the active theme's floating plate (`Theme.raised` /
// `Theme.glassTint` with `Theme.ink` text and `Theme.accent` undo action).
// Hosted in non-activating OS BackdropWindows where positioned overlays are
// supported (Windows/macOS/X11) so blur matches menus and dialogs, with a
// matching inline fallback on Wayland.
Item {
    id: root

    property bool dark: Theme.dark
    /// §7.5: 4.5 s, and 8 s for an undo offer — that one asks for a decision,
    /// so it gets long enough to read and act.
    readonly property int dwell: 4500
    readonly property int dwellUndoable: 8000
    /// Three is what the bottom band can hold without covering the listing.
    readonly property int maxVisible: 3
    readonly property bool useWindowOverlay: Shell.supportsPositionedOverlays()
    // qmllint disable incompatible-type
    readonly property Window hostWindow: root.Window.window
    // qmllint enable incompatible-type

    signal undoRequested()

    visible: messages.count > 0
    z: 900
    width: Math.max(1, column.implicitWidth)
    height: Math.max(1, column.implicitHeight)

    ListModel { id: messages }
    property int nextId: 1

    /// `show(message, isError, canUndo)` is the shell's only call. A fourth
    /// bubble retires the oldest rather than growing the stack.
    function show(message, isError, canUndo) {
        if (messages.count >= root.maxVisible)
            messages.remove(0)
        messages.append({
            uid: root.nextId,
            message: message,
            isError: isError === true,
            undoable: canUndo === true
        })
        root.nextId += 1
    }

    function dismiss(uid: int): void {
        for (let index = 0; index < messages.count; index += 1) {
            if (messages.get(index).uid === uid) {
                messages.remove(index)
                return
            }
        }
    }

    /// Drops every bubble at once. The shell does not use it today; it exists
    /// because a window closing with a toast up should not leave a timer
    /// writing into a dead model.
    function dismissAll(): void {
        messages.clear()
    }

    Column {
        id: column

        anchors.horizontalCenter: parent.horizontalCenter
        spacing: 6

        Repeater {
            model: messages

            delegate: Item {
                id: slot

                required property int index
                required property int uid
                required property string message
                required property bool isError
                required property bool undoable

                property real pillX: 0
                property real pillY: 0
                /// Pause auto-dismiss while the pointer hovers the snackbar so
                /// the user never loses an Undo offer while reaching for it.
                property bool hovered: false
                /// M3 Expressive spatial spring entrance.
                property real entrance: Theme.motion ? 0 : 1
                Behavior on entrance {
                    enabled: Theme.motion
                    SpringAnimation {
                        spring: Theme.springSpatialFast
                        damping: Theme.dampSpatialFast
                        epsilon: 0.01
                    }
                }
                readonly property int maxPillWidth: 440
                readonly property int pillHeight: 40
                readonly property int horizontalPadding: 12
                readonly property int itemSpacing: 8
                readonly property int iconSize: 14
                readonly property int closeSize: Theme.controlXs
                readonly property int undoHorizontalPadding: 16
                readonly property int undoWidth: slot.undoable
                    ? Math.ceil(undoMeasure.implicitWidth) + slot.undoHorizontalPadding
                    : 0
                readonly property int fixedRowWidth: slot.iconSize
                    + slot.itemSpacing
                    + (slot.undoable ? slot.undoWidth + slot.itemSpacing : 0)
                    + slot.itemSpacing
                    + slot.closeSize
                readonly property int maxLabelWidth: Math.min(320,
                    slot.maxPillWidth - slot.horizontalPadding * 2 - slot.fixedRowWidth)
                readonly property int labelWidth: Math.min(slot.maxLabelWidth,
                    Math.ceil(messageMeasure.implicitWidth))
                readonly property int pillWidth: Math.min(slot.maxPillWidth,
                    slot.horizontalPadding * 2 + slot.fixedRowWidth + slot.labelWidth)

                x: Math.round((column.width - width) / 2)
                width: slot.pillWidth
                height: slot.pillHeight
                implicitWidth: slot.pillWidth
                implicitHeight: slot.pillHeight

                function syncWindowPos(): void {
                    if (!root.useWindowOverlay || root.hostWindow === null)
                        return
                    const winPt = slot.mapToItem(null, 0, 0)
                    const bounds = toastWindow.anchorBounds(winPt.x, winPt.y)
                    slot.pillX = Math.round(Math.max(bounds.sx + 8,
                        Math.min(bounds.gx, bounds.sx + bounds.sw - slot.pillWidth - 8)))
                    slot.pillY = Math.round(Math.max(bounds.sy + 8,
                        Math.min(bounds.gy, bounds.sy + bounds.sh - slot.pillHeight - 8)))
                }

                Component.onCompleted: {
                    slot.syncWindowPos()
                    Qt.callLater(slot.syncWindowPos)
                    slot.entrance = 1
                }
                onXChanged: slot.syncWindowPos()
                onYChanged: slot.syncWindowPos()
                onWidthChanged: slot.syncWindowPos()
                onPillWidthChanged: slot.syncWindowPos()

                Connections {
                    target: root.hostWindow
                    function onXChanged(): void { slot.syncWindowPos() }
                    function onYChanged(): void { slot.syncWindowPos() }
                    function onWidthChanged(): void { slot.syncWindowPos() }
                    function onHeightChanged(): void { slot.syncWindowPos() }
                }

                Connections {
                    target: root
                    function onXChanged(): void { slot.syncWindowPos() }
                    function onYChanged(): void { slot.syncWindowPos() }
                }

                Timer {
                    interval: slot.undoable ? root.dwellUndoable : root.dwell
                    running: !slot.hovered
                    repeat: false
                    onTriggered: root.dismiss(slot.uid)
                }

                // Offscreen text probes so `slot.pillWidth` settles synchronously
                // before the OS window mounts. Never bind against a child's
                // `visible` inside a hidden parent, because QML inherits `false`.
                Text {
                    id: messageMeasure
                    visible: false
                    text: slot.message
                    font.family: Theme.uiFamily
                    font.pixelSize: Theme.typeCaption
                    textFormat: Text.PlainText
                }

                Text {
                    id: undoMeasure
                    visible: false
                    text: qsTr("撤销")
                    font.family: Theme.uiFamily
                    font.pixelSize: Theme.typeCaption
                    font.weight: Theme.weightStrong
                    textFormat: Text.PlainText
                }

                Component {
                    id: pillContentComponent

                    Row {
                        id: row
                        height: Theme.controlSm
                        spacing: slot.itemSpacing

                        Glyph {
                            id: icon
                            anchors.verticalCenter: parent.verticalCenter
                            width: slot.iconSize
                            height: slot.iconSize
                            kind: slot.isError ? "close" : "check"
                            tint: slot.isError ? Theme.inverseError : Theme.inverseSuccess
                        }

                        Text {
                            id: label
                            anchors.verticalCenter: parent.verticalCenter
                            width: slot.labelWidth
                            height: Theme.controlSm
                            verticalAlignment: Text.AlignVCenter
                            text: slot.message
                            color: Theme.inverseOnSurface
                            font.family: Theme.uiFamily
                            font.pixelSize: Theme.typeCaption
                            textFormat: Text.PlainText
                            elide: Text.ElideRight
                            Accessible.role: Accessible.StaticText
                            Accessible.name: text
                        }

                        Rectangle {
                            id: undoBtn
                            visible: slot.undoable
                            anchors.verticalCenter: parent.verticalCenter
                            width: slot.undoWidth
                            height: Theme.controlSm
                            radius: undoMouse.pressed ? Theme.radiusButtonPress : height / 2
                            color: undoMouse.pressed
                                ? Qt.rgba(Theme.inversePrimary.r, Theme.inversePrimary.g, Theme.inversePrimary.b, 0.22)
                                : (undoMouse.containsMouse
                                    ? Qt.rgba(Theme.inversePrimary.r, Theme.inversePrimary.g, Theme.inversePrimary.b, 0.14)
                                    : "transparent")

                            Behavior on color {
                                enabled: Theme.motion
                                ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                            }
                            Behavior on radius {
                                enabled: Theme.motion
                                SpringAnimation { spring: Theme.springSpatialFast; damping: Theme.dampSpatialFast; epsilon: 0.25 }
                            }

                            InkRipple {
                                id: undoRipple
                                radius: undoBtn.radius
                                color: Theme.inverseRipple
                            }

                            border.width: undoBtn.activeFocus ? 2 : 0
                            border.color: Theme.inversePrimary
                            activeFocusOnTab: true
                            Keys.onReturnPressed: {
                                root.dismiss(slot.uid)
                                root.undoRequested()
                            }
                            Keys.onSpacePressed: {
                                root.dismiss(slot.uid)
                                root.undoRequested()
                            }

                            Accessible.role: Accessible.Button
                            Accessible.name: qsTr("撤销")
                            Accessible.onPressAction: {
                                root.dismiss(slot.uid)
                                root.undoRequested()
                            }

                            Text {
                                id: undoLabel
                                anchors.fill: parent
                                horizontalAlignment: Text.AlignHCenter
                                verticalAlignment: Text.AlignVCenter
                                text: qsTr("撤销")
                                color: Theme.inversePrimary
                                font.family: Theme.uiFamily
                                font.pixelSize: Theme.typeCaption
                                font.weight: Theme.weightStrong
                                textFormat: Text.PlainText
                            }

                            MouseArea {
                                id: undoMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onPressed: function (mouse) { undoRipple.burst(mouse.x, mouse.y) }
                                onReleased: undoRipple.release()
                                onCanceled: undoRipple.release()
                                onClicked: {
                                    // Undo first, then close: the toast must not
                                    // outlive the action it is offering to reverse.
                                    root.dismiss(slot.uid)
                                    root.undoRequested()
                                }
                            }
                        }

                        Item {
                            id: closeToastBtn
                            width: slot.closeSize
                            height: Theme.controlXs
                            anchors.verticalCenter: parent.verticalCenter
                            activeFocusOnTab: true
                            Keys.onReturnPressed: root.dismiss(slot.uid)
                            Keys.onSpacePressed: root.dismiss(slot.uid)

                            Accessible.role: Accessible.Button
                            Accessible.name: qsTr("关闭提示")
                            Accessible.onPressAction: root.dismiss(slot.uid)

                            Rectangle {
                                anchors.fill: parent
                                radius: Theme.radiusFull
                                color: closeMouse.containsMouse ? Theme.inverseHover : "transparent"
                                border.width: closeToastBtn.activeFocus ? 2 : 0
                                border.color: Theme.inversePrimary
                            }

                            Glyph {
                                anchors.centerIn: parent
                                width: 10
                                height: 10
                                kind: "close"
                                tint: Theme.inverseOnSurface
                                opacity: closeMouse.containsMouse ? 1 : 0.72
                            }

                            MouseArea {
                                id: closeMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: root.dismiss(slot.uid)
                            }
                        }
                    }
                }

                BackdropWindow {
                    id: toastWindow

                    hostWindow: root.hostWindow
                    darkTheme: root.dark
                    tone: 1
                    cornerRadius: Theme.radiusLg
                    nonActivating: true
                    dismissOnHostInput: false

                    visible: root.useWindowOverlay && root.visible
                        && (root.hostWindow === null || root.hostWindow.visible)
                    x: Math.round(slot.pillX)
                    y: Math.round(slot.pillY + (1 - slot.entrance) * 12)
                    width: slot.pillWidth
                    height: slot.pillHeight

                    onVisibleChanged: {
                        if (visible)
                            slot.syncWindowPos()
                    }

                    Rectangle {
                        anchors.fill: parent
                        radius: toastWindow.plateRadius
                        color: toastWindow.plateColor
                        border.width: toastWindow.plateBorderWidth
                        border.color: toastWindow.plateBorderColor

                        HoverHandler {
                            onHoveredChanged: slot.hovered = hovered
                        }

                        Loader {
                            anchors.verticalCenter: parent.verticalCenter
                            anchors.left: parent.left
                            anchors.leftMargin: slot.horizontalPadding
                            anchors.right: parent.right
                            anchors.rightMargin: slot.horizontalPadding
                            active: toastWindow.visible
                            sourceComponent: pillContentComponent
                        }
                    }
                }

                // Inline fallback only when positioned OS overlays are unsupported (Wayland).
                Rectangle {
                    id: inlineBubble
                    visible: !root.useWindowOverlay
                    anchors.horizontalCenter: parent.horizontalCenter
                    y: Math.round((1 - slot.entrance) * 12)
                    width: slot.pillWidth
                    height: slot.pillHeight
                    radius: Theme.radiusLg
                    color: Theme.inverseSurface
                    border.width: 1
                    border.color: Theme.dark ? Qt.rgba(0, 0, 0, 0.12) : Qt.rgba(1, 1, 1, 0.12)

                    HoverHandler {
                        onHoveredChanged: slot.hovered = hovered
                    }

                    Loader {
                        anchors.verticalCenter: parent.verticalCenter
                        anchors.left: parent.left
                        anchors.leftMargin: slot.horizontalPadding
                        anchors.right: parent.right
                        anchors.rightMargin: slot.horizontalPadding
                        active: !root.useWindowOverlay
                        sourceComponent: pillContentComponent
                    }
                }
            }
        }
    }
}
