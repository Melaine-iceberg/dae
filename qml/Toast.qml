pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// The outcome line: one M3 snackbar per finished operation, stacked at the
// bottom centre of the content area.
//
// The snackbar uses inverse dark acrylic (`inverseSurface` with
// `inverseOnSurface` text), rounded corners, and a pill undo action in
// `inversePrimary`. Hosted in non-activating OS BackdropWindows where positioned
// overlays are supported (Windows/macOS/X11) so blur matches menus and dialogs,
// with a matching inverse fallback on Wayland.
Item {
    id: root

    property bool dark: true
    /// §7.5: 4.5 s, and 8 s for an undo offer — that one asks for a decision,
    /// so it gets long enough to read and act.
    readonly property int dwell: 4500
    readonly property int dwellUndoable: 8000
    /// Three is what the bottom band can hold without covering the listing.
    readonly property int maxVisible: 3
    readonly property bool useWindowOverlay: Shell.supportsPositionedOverlays()
    readonly property Window hostWindow: root.Window.window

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
                readonly property int pillWidth: Math.min(440,
                    Math.ceil(pillMeasure.implicitWidth + 24))
                readonly property int pillHeight: 40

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
                    running: true
                    repeat: false
                    onTriggered: root.dismiss(slot.uid)
                }

                // Offscreen row width mirror so `slot.implicitWidth` settles
                // synchronously before the OS window mounts.
                Row {
                    id: pillMeasure
                    visible: false
                    spacing: 8
                    Item { width: 14; height: 14 }
                    Text {
                        width: Math.min(320, implicitWidth)
                        text: slot.message
                        font.pixelSize: Theme.typeCaption
                    }
                    Text {
                        visible: slot.undoable
                        text: qsTr("撤销")
                        font.pixelSize: Theme.typeCaption
                        font.weight: Theme.weightStrong
                        width: visible ? implicitWidth + 20 : 0
                    }
                    Item { width: 20; height: Theme.controlXs }
                }

                Component {
                    id: pillContentComponent

                    Row {
                        id: row
                        spacing: 8

                        Glyph {
                            id: icon
                            anchors.verticalCenter: parent.verticalCenter
                            width: 14
                            height: 14
                            kind: slot.isError ? "close" : "check"
                            tint: slot.isError ? Theme.errorContainer
                                               : Theme.inversePrimary
                        }

                        Text {
                            id: label
                            anchors.verticalCenter: parent.verticalCenter
                            width: Math.min(320, implicitWidth)
                            text: slot.message
                            color: Theme.inverseOnSurface
                            font.pixelSize: Theme.typeCaption
                            elide: Text.ElideRight
                            Accessible.role: Accessible.StaticText
                            Accessible.name: text
                        }

                        Rectangle {
                            visible: slot.undoable
                            width: visible ? undoLabel.implicitWidth + 20 : 0
                            height: Theme.controlSm
                            radius: Theme.radiusSm
                            color: undoMouse.containsMouse
                                ? Qt.rgba(Theme.inverseOnSurface.r,
                                          Theme.inverseOnSurface.g,
                                          Theme.inverseOnSurface.b, 0.10)
                                : "transparent"

                            Accessible.role: Accessible.Button
                            Accessible.name: qsTr("撤销")
                            Accessible.onPressAction: {
                                root.dismiss(slot.uid)
                                root.undoRequested()
                            }

                            Text {
                                id: undoLabel
                                anchors.centerIn: parent
                                text: qsTr("撤销")
                                color: Theme.inversePrimary
                                font.pixelSize: Theme.typeCaption
                                font.weight: Theme.weightStrong
                            }

                            MouseArea {
                                id: undoMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: {
                                    // Undo first, then close: the toast must not
                                    // outlive the action it is offering to reverse.
                                    root.dismiss(slot.uid)
                                    root.undoRequested()
                                }
                            }
                        }

                        Item {
                            width: 20
                            height: Theme.controlXs
                            anchors.verticalCenter: parent.verticalCenter

                            Accessible.role: Accessible.Button
                            Accessible.name: qsTr("关闭提示")
                            Accessible.onPressAction: root.dismiss(slot.uid)

                            Rectangle {
                                anchors.fill: parent
                                radius: Theme.radiusFull
                                color: closeMouse.containsMouse
                                    ? Qt.rgba(Theme.inverseOnSurface.r,
                                              Theme.inverseOnSurface.g,
                                              Theme.inverseOnSurface.b, 0.10)
                                    : "transparent"
                            }

                            Glyph {
                                anchors.centerIn: parent
                                width: 10
                                height: 10
                                kind: "close"
                                tint: closeMouse.containsMouse
                                    ? Theme.inverseOnSurface
                                    : Qt.rgba(Theme.inverseOnSurface.r,
                                              Theme.inverseOnSurface.g,
                                              Theme.inverseOnSurface.b, 0.7)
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
                    cornerRadius: Theme.radiusMd
                    nonActivating: true
                    dismissOnHostInput: false

                    visible: root.useWindowOverlay && root.visible
                        && (root.hostWindow === null || root.hostWindow.visible)
                    x: Math.round(slot.pillX)
                    y: Math.round(slot.pillY)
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

                        Loader {
                            anchors.verticalCenter: parent.verticalCenter
                            anchors.left: parent.left
                            anchors.leftMargin: 12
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
                    width: slot.pillWidth
                    height: slot.pillHeight
                    radius: Theme.radiusMd
                    color: Theme.inverseSurface
                    border.width: 1
                    border.color: root.dark ? Qt.rgba(0, 0, 0, 0.12) : Qt.rgba(1, 1, 1, 0.12)

                    Loader {
                        anchors.verticalCenter: parent.verticalCenter
                        anchors.left: parent.left
                        anchors.leftMargin: 12
                        active: !root.useWindowOverlay
                        sourceComponent: pillContentComponent
                    }
                }
            }
        }
    }
}
