pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Window

// The one-line label shown when the pointer rests on a control.
//
// §7.5: 12 px, `raised`, `md` corners, the one shadow, 500 ms delay, text
// only. Tooltips explain, they never carry actions — anything that needs a
// click is a menu item or a button with a label.
//
// Declare it *inside* the item it describes; the HoverHandler attaches to
// that item through `target`, which defaults to `parent`. The plate itself
// is loaded lazily on first reveal and reparented to the window's content item
// so a tooltip inside a toolbar is not clipped, and hidden tooltips pay zero
// Shadow/BorderImage items.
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

    width: 0
    height: 0
    z: 1100

    /// The plate lives outside this item while it is visible (see `reveal`),
    /// so it would otherwise outlive a toolbar slot that is rebuilt. Hand it
    /// back to the Loader, which owns and destroys it; `Item.destroy()` is
    /// only for objects built with `Qt.createComponent`.
    Component.onDestruction: {
        const plate = plateLoader.item as Item
        if (plate !== null && plate.parent !== root && plate.parent !== plateLoader) {
            plate.visible = false
            plate.parent = plateLoader
        }
    }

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

    function scheduleFor(targetItem, tipText) {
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

    function hide() {
        wait.stop()
        root.sharedTarget = null
        root.sharedText = ""
        root.shown = false
    }

    function reveal() {
        const activeTarget = root.sharedTarget !== null ? root.sharedTarget : root.target
        const activeText = root.sharedTarget !== null ? root.sharedText : root.text
        if (activeText === "" || activeTarget === null)
            return
        if (root.sharedTarget === null && !hover.hovered)
            return
        root.plateLoaded = true
        const plate = plateLoader.item as Item
        if (plate === null)
            return
        const window = root.Window.window
        plate.parent = window !== null ? window.contentItem : root
        // qmllint disable missing-property
        plate.showFor(activeTarget, activeText)
        // qmllint enable missing-property
    }

    Loader {
        id: plateLoader
        active: root.plateLoaded
        sourceComponent: plateComponent
    }

    Component {
        id: plateComponent

        /// Shadow and plate move together, so they share one wrapper. Built
        /// lazily on first reveal so hidden tooltips carry no BorderImage.
        Item {
            id: plate

            visible: root.shown
            width: 0
            height: 0

            function showFor(anchor, tipText) {
                label.text = tipText
                plate.width = Math.min(360, label.implicitWidth + 16)
                plate.height = 24
                plate.place(anchor)
                root.shown = true
            }

            Shadow {
                target: bubble
            }

            Rectangle {
                id: bubble

                width: plate ? plate.width : 0
                height: plate ? plate.height : 0
                radius: Theme.radiusMd
                color: "transparent"
                border.width: 0

                /// The frost is the expensive half of a tooltip: two scene grabs
                /// and two blur passes, resident even while the plate is hidden.
                Loader {
                    anchors.fill: parent
                    active: plate.visible
                    sourceComponent: Glass { plate: bubble; radius: Theme.radiusMd }
                }
            }

            Text {
                id: label

                anchors.centerIn: parent
                text: ""
                color: Theme.ink
                font.pixelSize: Theme.typeCaption
                Accessible.role: Accessible.StaticText
                Accessible.name: text
            }

            /// Above the target by default; below it when the window's top edge
            /// would cut the label off. Both axes are clamped, so a control at the
            /// window's corner still gets a readable tooltip.
            function place(anchor) {
                if (anchor === null || plate.parent === null)
                    return
                const point = anchor.mapToItem(plate.parent, 0, 0)
                const gap = 6
                let x = point.x + (anchor.width - plate.width) / 2
                let y = point.y - plate.height - gap
                if (y < 8)
                    y = point.y + anchor.height + gap
                x = Math.max(8, Math.min(x, plate.parent.width - plate.width - 8))
                y = Math.max(8, Math.min(y, plate.parent.height - plate.height - 8))
                plate.x = Math.round(x)
                plate.y = Math.round(y)
            }
        }
    }
}
