pragma ComponentBehavior: Bound
import QtQuick

// One menu surface for the whole shell.
//
// The context menu, the view menu and the filter menu used to be three copies
// of the same overlay — three panel radii, three row heights and two border
// colours. This file owns the one desktop definition: a
// `surfaceContainerHigh` rounded plate (12 dp) with no stroke, 32 dp rows,
// one shadow and one level of submenu. `MenuList` paints the rows.
//
// A caller fills it one of two ways:
//
//   `actions` — raw entries with ids and submenus. The panel normalizes them
//               and re-emits `actionTriggered(id)`.
//   `rows`    — rows a caller has already normalized against its own
//               vocabulary (the view and filter menus). The panel re-emits
//               `rowTriggered(index)` so the caller can keep that vocabulary.
//
// What every opening also needs, and this file answers:
//
//   - the panel stays inside the window on both axes;
//   - an optional horizontal quick-action strip (`quickActions`) pins above the
//     rows for high-frequency verbs (cut, copy, paste, rename, share, delete);
//   - one `footer` band can be pinned under the rows (the icon-size slider,
//     the clear-filter row) without scrolling with them;
//   - Escape closes the submenu first and the menu second;
//   - the panel fades smoothly in and out without sliding vertically.
Item {
    id: root

    property var actions: []
    /// Horizontal action strip pinned above the rows (e.g. cut/copy/paste/rename/share/delete).
    property var quickActions: []
    /// Already-normalized rows. Empty means "derive from `actions`".
    property var rows: []
    property real openX: 0
    property real openY: 0
    /// Anchored above the point rather than below it (toolbar menus).
    property bool above: false
    property bool dark: true
    /// Logical open state. Separated from `visible` so the panel can fade out
    /// smoothly while immediately releasing focus, shortcuts, and pointer capture.
    property bool shown: false
    /// A band pinned to the bottom of the panel. The item supplies its own
    /// `implicitHeight`; the panel reads it.
    property Component footer: null

    /// A band pinned to the top of the panel. The filter menu's name box
    /// lives there: typing is not a row that can be chosen, and the rows
    /// scroll under it the way they do over the footer.
    property Component header: null

    property var submenuActions: []
    /// The row whose submenu is open, so `replaceActions` can refresh it.
    property int submenuIndex: -1
    property real submenuX: 0
    property real submenuY: 0

    property int quickIndex: -1
    property int quickHoverIndex: -1
    property real quickWidth: 0
    readonly property real dpr: Screen.devicePixelRatio

    signal actionTriggered(string id)
    signal rowTriggered(int index)

    visible: root.shown || root.opacity > 0.001
    opacity: root.shown ? 1 : 0
    Behavior on opacity {
        enabled: Theme.motion
        NumberAnimation { duration: Theme.motionOverlay; easing.type: Easing.OutCubic }
    }
    focus: root.shown
    z: 1000
    /// A closed or fading-out menu keeps its delegates (so the next open is
    /// instant), and hidden QQuickItems are still walked by AT-SPI unless the
    /// subtree is ignored. Without this a screen reader keeps finding the
    /// previous menu's rows after the menu has gone.
    Accessible.ignored: !root.shown

    /// Set on first open so closed menus pay no Shadow/Glass/MenuList/Repeater cost.
    property bool everOpened: false

    readonly property var entries: (root.everOpened || root.visible)
        ? (root.rows.length > 0 ? root.rows : root.normalized(root.actions))
        : []

    Text {
        id: quickLabelMeasure
        visible: false
        font.pixelSize: Theme.typeCaption
        textFormat: Text.PlainText
    }

    onQuickActionsChanged: root.recomputeQuickWidth()
    Component.onCompleted: root.recomputeQuickWidth()

    function widthForQuick(items: var): real {
        const list = items || []
        if (list.length === 0)
            return 0
        let cellMax = 60
        for (let index = 0; index < list.length; index += 1) {
            const entry = list[index]
            if (entry === undefined || entry === null)
                continue
            quickLabelMeasure.text = entry.label || ""
            cellMax = Math.max(cellMax, quickLabelMeasure.implicitWidth + 16)
        }
        const dividers = Math.max(0, list.length - 1) * 5
        return Math.max(336, Math.min(400, list.length * cellMax + dividers + 8))
    }

    function recomputeQuickWidth(): void {
        root.quickWidth = root.widthForQuick(root.quickActions)
    }

    function show(): void {
        root.everOpened = true
        root.closeSubmenu()
        root.quickIndex = -1
        root.quickHoverIndex = -1
        if (contentLoader.item !== null) {
            // qmllint disable missing-property
            contentLoader.item.resetScroll()
            // qmllint enable missing-property
        }
        root.shown = true
        // Deferred: the click that opened the menu is still being delivered to
        // the view underneath, and that view asks for focus on its way out.
        // Taking it now would be undone a moment later, leaving a menu that
        // answers the pointer but not the keyboard.
        Qt.callLater(root.focusRows)
    }

    function openAt(x: real, y: real, items: var, quickItems: var): void {
        root.actions = items || []
        root.quickActions = quickItems || []
        root.openX = x
        root.openY = y
        root.above = false
        root.show()
    }

    function openAbove(x: real, y: real): void {
        root.quickActions = []
        root.openX = x
        root.openY = y
        root.above = true
        root.show()
    }

    function close(): void {
        root.shown = false
    }

    /// Hands the keyboard to the rows, the way `show()` does. The header band
    /// calls it to give the arrow keys back to the menu.
    function focusRows(): void {
        if (!root.shown || contentLoader.item === null)
            return
        if (root.entries.length > 0) {
            // qmllint disable missing-property
            contentLoader.item.takeFocus()
            // qmllint enable missing-property
        } else if (root.quickActions.length > 0) {
            // qmllint disable missing-property
            contentLoader.item.focusQuick(0)
            // qmllint enable missing-property
        }
    }

    /// Swaps the rows without moving the panel: the installed apps' commands
    /// arrive asynchronously, and the menu they belong to is already open.
    /// An open submenu is a snapshot of its parent row, so it is re-read from
    /// the new rows too — the answer may be what it was waiting for.
    function replaceActions(items: var, quickItems: var): void {
        root.actions = items
        if (quickItems !== undefined)
            root.quickActions = quickItems
        // Re-anchored, not just refilled: the fresh rows may be wider, and the
        // flip decision was made for the old ones.
        if (root.submenuIndex >= 0)
            root.submenuFor(root.submenuIndex)
    }

    function closeSubmenu(): void {
        const wasOpen = root.submenuIndex >= 0 || root.submenuActions.length > 0
        root.submenuIndex = -1
        root.submenuActions = []
        if (wasOpen && root.shown && root.quickIndex < 0 && root.quickHoverIndex < 0)
            root.focusRows()
    }

    /// Normalizes a caller's entries — `{ id, label, glyph, icon, checked,
    /// danger, enabled, submenu, separator, header, shortcut }` — into the
    /// shape `MenuList` paints. The index is preserved, so a triggered row maps
    /// back to the caller's array without a second lookup table.
    function normalized(source: var): var {
        const entries = source || []
        const mapped = []
        for (let index = 0; index < entries.length; index += 1) {
            const entry = entries[index]
            mapped.push({
                kind: entry.separator === true ? "separator"
                    : (entry.header === true ? "header" : "item"),
                label: entry.label || "",
                glyph: entry.glyph || "",
                image: entry.icon || "",
                checked: entry.checked === true,
                // A caller that never says `checked` is offering an action, not
                // a switch; carrying the distinction lets the row be announced
                // as checkable only when it really is.
                checkable: entry.checked !== undefined,
                danger: entry.danger === true,
                disabled: entry.enabled === false,
                shortcut: entry.shortcut || "",
                submenu: entry.submenu
            })
        }
        return mapped
    }

    /// Anchors the submenu to a row's right edge, flipping to the left when the
    /// window edge would clip it.
    function submenuFor(index: int): void {
        const entry = root.actions[index]
        if (entry === undefined || entry.submenu === undefined || entry.submenu === null) {
            root.closeSubmenu()
            return
        }
        if (contentLoader.item === null)
            return
        // qmllint disable missing-property
        const row = contentLoader.item.rowItemAt(index)
        // qmllint enable missing-property
        if (row === null)
            return
        const point = row.mapToItem(root, 0, 0)
        const right = point.x + row.width
        // Measured before the submenu exists, so the flip decision does not
        // depend on a panel that has not been laid out yet.
        // qmllint disable missing-property
        const submenuWidth = contentLoader.item.widthFor(root.normalized(entry.submenu))
        // qmllint enable missing-property
        const flip = right + submenuWidth > root.width - 8
        root.submenuX = flip ? point.x - submenuWidth + 4 : right - 4
        root.submenuY = point.y - 5
        root.submenuIndex = index
        root.submenuActions = entry.submenu
    }

    function triggerIndex(index: int): void {
        // `entries` is the painted shape and deliberately drops `id`; the
        // raw source is what knows the verb. A row-based caller has no ids at
        // all, which is how it keeps its own vocabulary.
        const source = root.rows.length > 0 ? root.rows[index] : root.actions[index]
        if (source === undefined || source === null)
            return
        if (source.submenu !== undefined && source.submenu !== null) {
            root.submenuFor(index)
            return
        }
        if (source.id !== undefined && source.id !== null) {
            const id = source.id
            root.close()
            root.actionTriggered(id)
            return
        }
        root.rowTriggered(index)
    }

    function triggerQuickIndex(index: int): void {
        const entry = root.quickActions[index]
        if (entry === undefined || entry === null)
            return
        if (entry.id !== undefined && entry.id !== null) {
            const id = entry.id
            root.close()
            root.actionTriggered(id)
        }
    }

    function triggerSubmenuIndex(index: int): void {
        const entry = root.submenuActions[index]
        if (entry === undefined)
            return
        const id = entry.id
        root.close()
        root.actionTriggered(id)
    }

    /// → hands the keyboard to an open submenu, ← (or Escape there) hands it
    /// back. Without this, a submenu would be reachable by pointer only.
    Keys.onRightPressed: {
        if (root.submenuActions.length > 0 && contentLoader.item !== null) {
            // qmllint disable missing-property
            contentLoader.item.takeSubmenuFocus()
            // qmllint enable missing-property
        }
    }

    onVisibleChanged: {
        if (visible) {
            root.everOpened = true
        } else if (!root.shown) {
            root.actions = []
            root.quickActions = []
            root.closeSubmenu()
        }
    }

    Loader {
        id: contentLoader
        anchors.fill: parent
        active: root.everOpened
        sourceComponent: menuContentComponent
    }

    Component {
        id: menuContentComponent

        Item {
            id: menuContent
            anchors.fill: parent

            readonly property int footerHeight: footerLoader.implicitHeight
            readonly property int headerHeight: headerLoader.implicitHeight
            readonly property int quickHeight: quickBar.height

            function resetScroll() {
                list.currentIndex = -1
                list.hoverIndex = -1
                list.resetScroll()
            }
            function takeFocus() {
                list.takeFocus()
            }
            function focusQuick(index) {
                if (root.quickActions.length === 0)
                    return
                root.quickHoverIndex = -1
                root.quickIndex = Math.max(0, Math.min(root.quickActions.length - 1, index))
                quickBar.forceActiveFocus()
            }
            function takeSubmenuFocus() {
                if (submenuLoader.item !== null) {
                    // qmllint disable missing-property
                    submenuLoader.item.takeFocus()
                    // qmllint enable missing-property
                }
            }
            function rowItemAt(index) {
                return list.rowItemAt(index)
            }
            function widthFor(items) {
                return list.widthFor(items)
            }

            MouseArea {
                Accessible.ignored: true
                anchors.fill: parent
                enabled: root.shown
                acceptedButtons: Qt.LeftButton | Qt.RightButton | Qt.MiddleButton
                onClicked: root.close()
                onWheel: root.close()
            }

            Shadow {
                target: panel
            }

            Rectangle {
                id: panel

                readonly property int topPadding: quickBar.visible ? menuContent.quickHeight : 4
                readonly property int bottomPadding: (quickBar.visible && root.entries.length === 0) ? 0 : 4

                width: Math.min(Math.max(80, root.width - 16),
                                Math.max(list.naturalWidth, root.quickWidth))
                height: Math.min(list.contentHeight + topPadding + bottomPadding
                                 + menuContent.footerHeight + menuContent.headerHeight,
                                 Math.min(560, root.height - 16))
                x: Math.max(8, Math.min(root.openX, root.width - width - 8))
                /// Chrome anchors a menu below the point and flips it above when
                /// it would not fit: the panel's bottom edge lands on the anchor
                /// instead of the panel being clamped against the window edge,
                /// which would otherwise cover the row that was right-clicked.
                y: root.above
                    ? Math.max(8, Math.min(root.openY - height - 6,
                                           root.height - height - 8))
                    : (root.openY + height > root.height - 8
                        && root.openY - height > 8
                        ? root.openY - height
                        : Math.max(8, Math.min(root.openY,
                                               root.height - height - 8)))
                radius: Theme.radiusLg
                color: "transparent"
                border.width: 1
                border.color: Theme.overlayLine

                Glass { plate: panel; radius: Theme.radiusLg }

                MouseArea {
                    Accessible.ignored: true
                    anchors.fill: parent
                    enabled: root.shown
                    onWheel: {}
                }

                Loader {
                    id: headerLoader
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.top: parent.top
                    sourceComponent: root.header
                }

                FocusScope {
                    id: quickBar

                    visible: root.quickActions.length > 0
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.top: parent.top
                    anchors.topMargin: menuContent.headerHeight
                    height: visible ? (4 + 50 + (root.entries.length > 0 ? 9 : 4)) : 0
                    Accessible.ignored: !visible || !root.shown

                    Keys.onLeftPressed: function (event) {
                        if (root.quickActions.length === 0)
                            return
                        const count = root.quickActions.length
                        root.quickHoverIndex = -1
                        root.quickIndex = (root.quickIndex - 1 + count) % count
                        event.accepted = true
                    }
                    Keys.onRightPressed: function (event) {
                        if (root.quickActions.length === 0)
                            return
                        const count = root.quickActions.length
                        root.quickHoverIndex = -1
                        root.quickIndex = (root.quickIndex + 1) % count
                        event.accepted = true
                    }
                    Keys.onDownPressed: function (event) {
                        if (list.firstSelectable() >= 0) {
                            root.quickIndex = -1
                            root.quickHoverIndex = -1
                            list.takeFocus()
                        }
                        event.accepted = true
                    }
                    Keys.onUpPressed: function (event) {
                        if (list.lastSelectable() >= 0) {
                            root.quickIndex = -1
                            root.quickHoverIndex = -1
                            list.takeFocusLast()
                        }
                        event.accepted = true
                    }
                    Keys.onPressed: function (event) {
                        if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter) {
                            if (root.quickIndex >= 0 && root.quickIndex < root.quickActions.length)
                                root.triggerQuickIndex(root.quickIndex)
                            event.accepted = true
                        } else if (event.key === Qt.Key_Escape) {
                            if (root.submenuActions.length > 0)
                                root.closeSubmenu()
                            else
                                root.close()
                            event.accepted = true
                        }
                    }

                    Row {
                        id: quickRow
                        x: 4
                        y: 4
                        width: Math.max(0, parent.width - 8)
                        height: 50

                        Repeater {
                            model: root.quickActions

                            delegate: Item {
                                id: quickBtn

                                required property int index
                                required property var modelData

                                readonly property bool current: root.quickIndex === quickBtn.index
                                readonly property bool hovered: root.quickHoverIndex === quickBtn.index
                                readonly property bool danger: quickBtn.modelData.danger === true
                                readonly property string tipText: {
                                    const base = quickBtn.modelData.tooltip || quickBtn.modelData.label || ""
                                    const shortcut = quickBtn.modelData.shortcut || ""
                                    if (shortcut !== "")
                                        return base + " (" + shortcut + ")"
                                    return quickBtn.modelData.tooltip || ""
                                }

                                width: root.quickActions.length > 0
                                    ? quickRow.width / root.quickActions.length : 0
                                height: quickRow.height

                                enabled: root.shown
                                Accessible.role: Accessible.MenuItem
                                Accessible.name: quickBtn.modelData.tooltip
                                    || quickBtn.modelData.label || ""
                                Accessible.selectable: true
                                Accessible.selected: quickBtn.current
                                Accessible.onPressAction: {
                                    quickTip.hide()
                                    root.triggerQuickIndex(quickBtn.index)
                                }

                                Rectangle {
                                    visible: quickBtn.index > 0
                                    x: 0
                                    anchors.verticalCenter: parent.verticalCenter
                                    width: Theme.ruleWidth(root.dpr)
                                    height: 24
                                    color: Theme.hairline
                                    Accessible.ignored: true
                                }

                                Rectangle {
                                    id: quickPlate
                                    anchors.fill: parent
                                    anchors.leftMargin: quickBtn.index > 0 ? 3 : 0
                                    anchors.rightMargin: quickBtn.index < root.quickActions.length - 1 ? 3 : 0
                                    radius: Theme.radiusMd
                                    color: quickBtn.current ? Theme.selection
                                        : (quickBtn.hovered ? Theme.hover : "transparent")

                                    Behavior on color {
                                        enabled: Theme.motion
                                        ColorAnimation {
                                            duration: Theme.motionFast
                                            easing.type: Theme.motionEaseEffects
                                        }
                                    }

                                    InkRipple {
                                        id: quickRipple
                                        radius: Theme.radiusMd
                                    }

                                    Column {
                                        anchors.centerIn: parent
                                        width: Math.max(0, quickPlate.width - 6)
                                        spacing: 3

                                        Glyph {
                                            anchors.horizontalCenter: parent.horizontalCenter
                                            width: 16
                                            height: 16
                                            kind: quickBtn.modelData.glyph || ""
                                            dpr: root.dpr
                                            tint: quickBtn.danger ? Theme.danger
                                                : (quickBtn.current ? Theme.selectionInk : Theme.inkSecondary)
                                        }

                                        Text {
                                            anchors.horizontalCenter: parent.horizontalCenter
                                            width: parent.width
                                            horizontalAlignment: Text.AlignHCenter
                                            text: quickBtn.modelData.label || ""
                                            color: quickBtn.danger ? Theme.danger
                                                : (quickBtn.current ? Theme.selectionInk : Theme.ink)
                                            font.pixelSize: Theme.typeCaption
                                            font.weight: quickBtn.current ? Theme.weightEmphasis : Font.Normal
                                            textFormat: Text.PlainText
                                            elide: Text.ElideRight
                                        }
                                    }
                                }

                                ToolTip {
                                    id: quickTip
                                    target: root.shown && quickBtn.tipText !== "" ? quickBtn : null
                                    text: quickBtn.tipText
                                }

                                Connections {
                                    target: root
                                    function onShownChanged() {
                                        if (!root.shown)
                                            quickTip.hide()
                                    }
                                }

                                MouseArea {
                                    id: quickMouse
                                    anchors.fill: parent
                                    enabled: root.shown
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    onEntered: {
                                        root.quickHoverIndex = quickBtn.index
                                        root.quickIndex = -1
                                        list.currentIndex = -1
                                        list.hoverIndex = -1
                                        root.closeSubmenu()
                                    }
                                    onExited: {
                                        if (root.quickHoverIndex === quickBtn.index)
                                            root.quickHoverIndex = -1
                                    }
                                    onPressed: function (mouse) {
                                        const pt = quickPlate.mapFromItem(quickMouse, mouse.x, mouse.y)
                                        quickRipple.burst(pt.x, pt.y)
                                    }
                                    onReleased: quickRipple.release()
                                    onCanceled: quickRipple.release()
                                    onClicked: {
                                        quickTip.hide()
                                        root.triggerQuickIndex(quickBtn.index)
                                    }
                                }
                            }
                        }
                    }

                    Rectangle {
                        visible: root.entries.length > 0
                        x: 8
                        y: 4 + 50 + 4
                        width: Math.max(0, parent.width - 16)
                        height: Theme.ruleWidth(root.dpr)
                        color: Theme.hairline
                        Accessible.ignored: true
                    }
                }

                MenuList {
                    id: list
                    /// `Accessible.ignored` on the host does not necessarily
                    /// prune child nodes from Qt's cache; the row list is the
                    /// node AT-SPI actually walks, so it carries the state too.
                    Accessible.ignored: !root.shown
                    menuShown: root.shown
                    hasHeaderBand: root.quickActions.length > 0
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.top: parent.top
                    anchors.topMargin: panel.topPadding + menuContent.headerHeight
                    anchors.bottom: parent.bottom
                    anchors.bottomMargin: panel.bottomPadding + menuContent.footerHeight
                    maxHeight: height
                    items: root.entries

                    onTriggered: function (index) { root.triggerIndex(index) }
                    onMoved: function (index) {
                        root.quickIndex = -1
                        root.quickHoverIndex = -1
                        root.submenuFor(index)
                    }
                    onBoundaryReached: function (direction) {
                        list.currentIndex = -1
                        list.hoverIndex = -1
                        root.closeSubmenu()
                        menuContent.focusQuick(direction < 0 ? root.quickActions.length - 1 : 0)
                    }
                    onEscapeRequested: {
                        if (root.submenuActions.length > 0)
                            root.closeSubmenu()
                        else
                            root.close()
                    }
                }

                Loader {
                    id: footerLoader
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.bottom: parent.bottom
                    sourceComponent: root.footer
                }
            }

            Loader {
                id: submenuLoader
                anchors.fill: parent
                active: root.submenuActions.length > 0
                sourceComponent: submenuComponent
            }

            Component {
                id: submenuComponent

                Item {
                    anchors.fill: parent

                    function takeFocus() {
                        submenuList.takeFocus()
                    }

                    Shadow {
                        target: submenuPanel
                    }

                    Rectangle {
                        id: submenuPanel
                        visible: root.submenuActions.length > 0
                        Accessible.ignored: !submenuPanel.visible
                        width: submenuList.naturalWidth
                        height: Math.min(submenuList.contentHeight + 8, root.height - 16)
                        x: Math.max(8, Math.min(root.submenuX, root.width - width - 8))
                        y: Math.max(8, Math.min(root.submenuY, root.height - height - 8))
                        radius: Theme.radiusLg
                        color: "transparent"
                        border.width: 1
                        border.color: Theme.overlayLine

                        Glass { plate: submenuPanel; radius: Theme.radiusLg }

                        MouseArea {
                            Accessible.ignored: true
                            anchors.fill: parent
                            enabled: root.shown
                            onWheel: {}
                        }

                        MenuList {
                            id: submenuList
                            Accessible.ignored: !root.shown
                                || root.submenuActions.length === 0
                            menuShown: root.shown
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.top: parent.top
                            anchors.topMargin: 4
                            anchors.bottom: parent.bottom
                            anchors.bottomMargin: 4
                            maxHeight: height
                            items: root.normalized(root.submenuActions)

                            onTriggered: function (index) { root.triggerSubmenuIndex(index) }
                            onEscapeRequested: root.closeSubmenu()
                        }
                    }
                }
            }
        }
    }
}
