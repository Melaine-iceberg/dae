pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// The one-line label shown when the pointer rests on a control.
//
// §7.5: 12 px, `raised`, `md` corners, native OS shadow and behind-window blur,
// 500 ms delay, text only. Tooltips explain, they never carry actions —
// anything that needs a click is a menu item or a button with a label.
//
// Declare it *inside* the item it describes; the HoverHandler attaches to
// that item through `target`, which defaults to `parent`. Hosted lazily inside a
// click-through top-level BackdropWindow so tooltips inside small menus or near
// window edges are never clipped and match every other frosted surface.
Item {
    id: root

    /// The item this label describes. A declaration inside that item is the
    /// normal way to set it, so the default is its own parent.
    property Item target: parent
    property string text: ""
    /// §7.5: half a second — long enough that crossing a toolbar does not
    /// spray labels, short enough that resting on a glyph still explains it.
    property int delay: 500
    /// Shared mode: when set by `scheduleFor`, overrides `target` / `text`
    /// without creating a ToolTip item per row or grid tile.
    property Item sharedTarget: null
    property string sharedText: ""
    property bool plateLoaded: false
    property bool shown: false
    property bool hostClosing: false

    width: 0
    height: 0
    z: 1100

    HoverHandler {
        id: hover
        parent: root.target
        enabled: root.target !== null
        onHoveredChanged: {
            if (hovered)
                wait.restart()
            else
                root.hide()
        }
    }

    Timer {
        id: wait
        interval: root.delay
        onTriggered: root.reveal()
    }

    Connections {
        target: root.Window.window
        function onVisibleChanged(): void {
            if (root.Window.window === null)
                return
            if (root.Window.window.visible)
                root.hostClosing = false
            else
                root.hide()
        }
        function onClosing(): void {
            root.hostClosing = true
            root.hide()
        }
    }

    function scheduleFor(targetItem: Item, tipText: string): void {
        if (!targetItem || !tipText || tipText === "") {
            hide()
            return
        }
        if (root.sharedTarget === targetItem && root.sharedText === tipText
                && (wait.running || root.shown))
            return
        hide()
        root.sharedTarget = targetItem
        root.sharedText = tipText
        wait.restart()
    }

    function hide(): void {
        wait.stop()
        root.sharedTarget = null
        root.sharedText = ""
        root.shown = false
    }

    function reveal(): void {
        const activeTarget = root.sharedTarget !== null ? root.sharedTarget : root.target
        const activeText = root.sharedTarget !== null ? root.sharedText : root.text
        if (activeText === "" || activeTarget === null)
            return
        if (root.hostClosing || root.Window.window === null || !root.Window.window.visible)
            return
        if (root.sharedTarget === null && !hover.hovered)
            return
        root.plateLoaded = true
        if (plateLoader.item === null)
            return
        // qmllint disable missing-property
        plateLoader.item.showFor(activeTarget, activeText)
        // qmllint enable missing-property
    }

    Loader {
        id: plateLoader
        active: root.plateLoaded
        sourceComponent: plateComponent
    }

    Component {
        id: plateComponent

        Item {
            id: plate

            property real tipX: 0
            property real tipY: 0
            property real tipWidth: 80
            readonly property real tipHeight: 24

            function showFor(anchor: Item, tipText: string): void {
                if (anchor === null)
                    return
                label.text = tipText
                plate.tipWidth = Math.min(360, Math.max(32, Math.ceil(label.implicitWidth + 16)))
                const host = root.Window.window
                if (host === null)
                    return
                const winPt = anchor.mapToItem(null, 0, 0)
                const gap = 6
                tipWindow.ensureAttached()
                tipWindow.syncBackdrop()
                if (tipWindow.useNativePopup) {
                    // The compositor only sees screen edges, not the client's
                    // tab bar; place tooltips below controls near the top edge
                    // so they never cover tabs or window buttons.
                    const preferBelow = (winPt.y - gap - plate.tipHeight) < Theme.shellTitle
                    const edge = preferBelow ? tipWindow.edgeBottom : tipWindow.edgeTop
                    tipWindow.placeAnchor(
                        tipWindow.roleToolTip,
                        edge,
                        edge,
                        tipWindow.constraintSlideFlipAll,
                        Math.max(0, winPt.x),
                        Math.max(0, winPt.y),
                        Math.max(1, anchor.width),
                        Math.max(1, anchor.height),
                        0,
                        preferBelow ? gap : -gap,
                        Math.max(32, Math.round(plate.tipWidth)),
                        plate.tipHeight,
                        0)
                } else {
                    const bounds = tipWindow.anchorBounds(winPt.x, winPt.y)
                    let gx = bounds.gx + (anchor.width - plate.tipWidth) / 2
                    let gy = bounds.gy - plate.tipHeight - gap
                    if (gy < bounds.sy + 8)
                        gy = bounds.gy + anchor.height + gap
                    gx = Math.max(bounds.sx + 8,
                                  Math.min(gx, bounds.sx + bounds.sw - plate.tipWidth - 8))
                    gy = Math.max(bounds.sy + 8,
                                  Math.min(gy, bounds.sy + bounds.sh - plate.tipHeight - 8))
                    plate.tipX = Math.round(gx)
                    plate.tipY = Math.round(gy)
                }
                root.shown = true
            }

            BackdropWindow {
                id: tipWindow

                // qmllint disable incompatible-type
                hostWindow: root.Window.window
                // qmllint enable incompatible-type
                darkTheme: Theme.dark
                tone: 1
                cornerRadius: Theme.radiusMd
                nonActivating: true
                clickThrough: true
                dismissOnHostInput: false

                visible: root.shown && !root.hostClosing
                    && (tipWindow.hostWindow === null || tipWindow.hostWindow.visible)
                x: tipWindow.useNativePopup ? 0 : Math.round(plate.tipX)
                y: tipWindow.useNativePopup ? 0 : Math.round(plate.tipY)
                width: Math.max(32, Math.round(plate.tipWidth))
                height: plate.tipHeight

                Rectangle {
                    id: bubble
                    anchors.fill: parent
                    radius: tipWindow.plateRadius
                    color: tipWindow.plateColor
                    border.width: tipWindow.plateBorderWidth
                    border.color: tipWindow.plateBorderColor

                    Text {
                        id: label
                        anchors.centerIn: parent
                        width: Math.min(parent.width - 16, implicitWidth)
                        text: ""
                        color: Theme.inverseOnSurface
                        font.pixelSize: Theme.typeCaption
                        elide: Text.ElideRight
                        Accessible.role: Accessible.StaticText
                        Accessible.name: text
                    }
                }
            }
        }
    }
}
