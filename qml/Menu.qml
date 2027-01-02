pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// One menu surface for the whole shell, presented in independent top-level OS
// popup windows so menus and submenus extend freely beyond the parent window
// and composite native behind-window blur (Acrylic on Windows, background
// effect on Wayland, vibrancy on macOS) with a pure opacity fade-in/out.
Item {
    id: root

    property var actions: []
    /// Horizontal action strip pinned above the rows (e.g. cut/copy/paste/rename/share/delete).
    property var quickActions: []
    /// Already-normalized rows. Empty means "derive from `actions`".
    property var rows: []
    /// §A4: a compact menu keeps the hairline between its groups; every other
    /// menu separates them with an 8 dp gap. Both lists below read it.
    property bool compact: false
    /// Optional M3 2026 Vibrant colour scheme forwarded to both `MenuList`s.
    property bool vibrant: false
    property real openX: 0
    property real openY: 0
    /// Anchored above the point rather than below it (toolbar menus).
    property bool above: false
    property bool dark: true
    /// Logical open state. Separated from `visible` so popup windows can fade
    /// out smoothly while immediately releasing focus and shortcuts.
    property bool shown: false
    /// A band pinned to the bottom of the panel. The item supplies its own
    /// `implicitHeight`; the panel reads it.
    property Component footer: null
    /// A band pinned to the top of the panel (e.g. FilterMenu's name field).
    property Component header: null

    property var submenuActions: []
    /// The row whose submenu is open, so `replaceActions` can refresh it.
    property int submenuIndex: -1
    property real submenuX: 0
    property real submenuY: 0
    property bool submenuOpen: false
    property bool submenuFocused: false

    property int quickIndex: -1
    property int quickHoverIndex: -1
    property real quickWidth: 0
    /// Set on first open so closed menus pay no popup/MenuList/Repeater cost.
    property bool everOpened: false

    property int openEpoch: 0
    property int submenuEpoch: 0
    property bool popupHadFocus: false
    property real dismissedFromOutsideAt: 0
    property real dismissedFromOutsideX: 0
    property real dismissedFromOutsideY: 0
    /// Optional button/control anchor rectangle (used by toolbar dropdowns so
    /// Wayland right-aligns via `xdg_positioner` instead of hardcoded widths).
    property bool hasAnchorRect: false
    property real anchorRectWidth: 1
    property real anchorRectHeight: 1
    property real anchorGap: 0
    property bool anchorRightAligned: false
    /// Qt 6.12+ Wayland positions menus through the xdg_popup positioner
    /// (`compositorPositioned`). These fields drive the fallback flip-on-clamp
    /// path for older Qt Wayland builds, where the positioner API is missing.
    property bool flipX: false
    property bool flipY: false
    property bool flipXTried: false
    property bool flipYTried: false
    property bool submenuFlipXTried: false
    property bool submenuFlipYTried: false
    property bool submenuFlipY: false
    property real submenuRowHeight: Theme.densityRow(Theme.rowDefault)
    property bool compositorPositioned: false
    property bool submenuLastFlip: false
    /// Submenu hover-intent & safe-triangle state (Chromium `MenuController`).
    property int pendingSubmenuIndex: -1
    property real safeOriginX: 0
    property real safeOriginY: 0
    property bool hasSafeOrigin: false
    property real lastPointerX: 0
    property real lastPointerY: 0
    property bool hasLastPointer: false
    property bool holdingSubmenuTriangle: false
    /// Focus target captured before the menu opens so Escape / outside click
    /// returns keyboard focus to the invoking control.
    property Item returnFocusItem: null
    property bool restoreFocusOnClose: true
    /// Anchor point in the host window's surface coordinates.
    property real hostX: 0
    property real hostY: 0
    property real hostW: 1
    property real hostH: 1
    /// Submenu anchor rectangle in the parent popup's surface coordinates.
    property real submenuAnchorX: 0
    property real submenuAnchorY: 0
    property real submenuAnchorWidth: 1
    property real submenuAnchorHeight: 1

    property int lockedFlipX: 0
    property int lockedFlipY: 0
    property bool suppressingFade: false
    property bool suppressingSubmenuFade: false
    property bool hostClosing: false
    property var anchorBounds: ({
        "gx": 0,
        "gy": 0,
        "sx": 0,
        "sy": 0,
        "sw": 1920,
        "sh": 1080
    })

    property var submenuBounds: ({
        "sx": 0,
        "sy": 0,
        "sw": 1920,
        "sh": 1080
    })

    property real menuOpacity: root.shown ? 1 : 0
    Behavior on menuOpacity {
        enabled: Theme.motion && !root.suppressingFade
        NumberAnimation { duration: root.menuFadeDuration; easing.type: Easing.OutCubic }
    }

    /// §B2: the panel's fade scales with how far it lands from the point it
    /// was asked for and with its own size — a menu that had to flip away
    /// from the pointer takes longer to arrive than one that opened under it.
    readonly property int menuFadeDuration: Theme.motionFor(
        Math.abs(popupWindow.desiredWindowX + popupWindow.shadowMargin
                 - root.anchorBounds.gx)
            + Math.abs(popupWindow.desiredWindowY + popupWindow.shadowMargin
                       - root.anchorBounds.gy),
        Math.max(popupWindow.panelWidth, popupWindow.panelHeight))

    property real submenuOpacity: (root.shown && root.submenuOpen) ? 1 : 0
    Behavior on submenuOpacity {
        enabled: Theme.motion && !root.suppressingSubmenuFade
        NumberAnimation {
            duration: root.submenuFadeDuration
            easing.type: Easing.OutCubic
        }
    }

    /// The anchor row's top in global coordinates, kept so the fade can be
    /// scaled by how far the panel actually lands from it (§4.2).
    property real submenuRowGlobalY: 0
    readonly property int submenuFadeDuration: Theme.motionFor(
        Math.abs(submenuWindow.desiredWindowY + submenuWindow.shadowMargin
                 - root.submenuRowGlobalY),
        submenuWindow.panelHeight)

    /// §A4: the submenu leaves its anchor row by 8 dp on the spatial fast
    /// spring. `submenuFor` parks the panel inside the parent and starts it;
    /// with motion off the panel starts in place.
    property real submenuSlide: 0
    SpringAnimation {
        id: submenuSlideSpring
        target: root
        property: "submenuSlide"
        from: -8
        to: 0
        spring: Theme.springSpatialFast
        damping: Theme.dampSpatialFast
        epsilon: 0.25
    }

    // qmllint disable incompatible-type
    readonly property Window hostWindow: root.Window.window
    // qmllint enable incompatible-type
    readonly property bool nativePopup: Shell.popupUsesNativePopup()
    readonly property real dpr: (popupWindow.screen !== null
        && popupWindow.screen.devicePixelRatio > 0)
        ? popupWindow.screen.devicePixelRatio : Screen.devicePixelRatio

    signal actionTriggered(string id)
    signal rowTriggered(int index)

    visible: false
    Accessible.ignored: true

    readonly property var entries: (root.everOpened || popupWindow.visible)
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

    onDarkChanged: {
        if (root.everOpened) {
            popupWindow.syncNativeBackdrop()
            submenuWindow.syncNativeBackdrop()
        }
    }

    Connections {
        target: Theme
        function onGlassEnabledChanged(): void {
            if (root.everOpened) {
                popupWindow.syncNativeBackdrop()
                submenuWindow.syncNativeBackdrop()
            }
        }
    }

    Connections {
        target: Qt.application
        function onStateChanged(): void {
            // qmllint disable missing-property
            if (root.shown && Qt.application.state !== Qt.ApplicationActive)
                root.close()
            // qmllint enable missing-property
        }
    }

    Connections {
        target: root.hostWindow
        function onXChanged(): void { if (root.shown) root.close() }
        function onYChanged(): void { if (root.shown) root.close() }
        function onWidthChanged(): void { if (root.shown) root.close() }
        function onHeightChanged(): void { if (root.shown) root.close() }
        function onVisibilityChanged(): void {
            if (root.hostWindow === null)
                return
            if (root.hostWindow.visible) {
                root.hostClosing = false
                return
            }
            if (root.shown && (root.hostWindow.visibility === Window.Minimized
                    || root.hostWindow.visibility === Window.Hidden)) {
                root.close()
            }
        }
        function onClosing(): void {
            root.hostClosing = true
            root.cancelSubmenuTimers()
            root.suppressingSubmenuFade = true
            root.submenuOpen = false
            root.suppressingSubmenuFade = false
            root.submenuFocused = false
            root.suppressingFade = true
            root.shown = false
            root.suppressingFade = false
        }
    }

    function hostToken(): string {
        return root.hostWindow !== null ? root.hostWindow.objectName : ""
    }

    function shouldSuppressToggleReopen(x: real, y: real): bool {
        if (!root.shown
            && root.dismissedFromOutsideAt > 0
            && (Date.now() - root.dismissedFromOutsideAt) < 350
            && Math.abs(x - root.dismissedFromOutsideX) < 4
            && Math.abs(y - root.dismissedFromOutsideY) < 4) {
            root.dismissedFromOutsideAt = 0
            return true
        }
        return false
    }

    function updateAnchorBounds(): void {
        const winPt = root.mapToItem(null, root.openX, root.openY)
        root.hostX = winPt.x
        root.hostY = winPt.y
        root.hostW = root.hasAnchorRect ? Math.max(1, root.anchorRectWidth) : 1
        root.hostH = root.hasAnchorRect ? Math.max(1, root.anchorRectHeight) : 1
        const raw = Shell.popupAnchorBounds(root.hostToken(), winPt.x, winPt.y)
        try {
            root.anchorBounds = JSON.parse(raw)
        } catch (err) {
            root.anchorBounds = {
                "gx": winPt.x,
                "gy": winPt.y,
                "sx": 0,
                "sy": 0,
                "sw": 1920,
                "sh": 1080
            }
        }
    }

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

    Timer {
        id: submenuIntentTimer
        interval: 280
        repeat: false
        onTriggered: {
            root.holdingSubmenuTriangle = false
            const idx = root.pendingSubmenuIndex
            root.pendingSubmenuIndex = -1
            if (!root.shown || idx < 0 || popupContentLoader.item === null)
                return
            // qmllint disable missing-property
            popupContentLoader.item.setCurrentRow(idx)
            // qmllint enable missing-property
            root.quickIndex = -1
            root.quickHoverIndex = -1
            root.submenuFor(idx)
        }
    }

    Timer {
        id: submenuOpenTimer
        interval: 90
        repeat: false
        onTriggered: {
            const idx = root.pendingSubmenuIndex
            root.pendingSubmenuIndex = -1
            if (!root.shown || idx < 0)
                return
            root.submenuFor(idx)
        }
    }

    function cancelSubmenuTimers(): void {
        submenuIntentTimer.stop()
        submenuOpenTimer.stop()
        root.pendingSubmenuIndex = -1
        root.holdingSubmenuTriangle = false
    }

    function pointInTriangle(px: real, py: real,
                             ax: real, ay: real,
                             bx: real, by: real,
                             cx: real, cy: real): bool {
        const d1 = (px - bx) * (ay - by) - (ax - bx) * (py - by)
        const d2 = (px - cx) * (by - cy) - (bx - cx) * (py - cy)
        const d3 = (px - ax) * (cy - ay) - (cx - ax) * (py - ay)
        const hasNeg = (d1 < 0) || (d2 < 0) || (d3 < 0)
        const hasPos = (d1 > 0) || (d2 > 0) || (d3 > 0)
        return !(hasNeg && hasPos)
    }

    function isInsideSubmenuSafeTriangle(sceneX: real, sceneY: real): bool {
        if (!root.submenuOpen || !submenuWindow.visible || !root.hasSafeOrigin)
            return false
        const onLeft = root.nativePopup
            ? submenuWindow.x < popupWindow.x
            : root.submenuLastFlip
        const movingToward = root.hasLastPointer
            ? (onLeft ? sceneX < root.lastPointerX : sceneX > root.lastPointerX)
            : (onLeft ? sceneX < root.safeOriginX : sceneX > root.safeOriginX)
        if (!movingToward && !root.holdingSubmenuTriangle)
            return false
        const targetX = onLeft
            ? popupWindow.shadowMargin + 4
            : popupWindow.shadowMargin + popupWindow.panelWidth - 4
        // `QWaylandWindow::setGeometryFromApplyConfigure` adds the parent's
        // window position to the compositor-configured popup offset, so
        // subtract `popupWindow.y` to stay in `popupWindow` surface space.
        const subLocalTop = root.nativePopup
            ? (submenuWindow.y - popupWindow.y + submenuWindow.shadowMargin)
            : root.submenuAnchorY
        const subTop = subLocalTop - 8
        const subBottom = subLocalTop + submenuWindow.panelHeight + 8
        return root.pointInTriangle(
            sceneX, sceneY,
            root.safeOriginX, root.safeOriginY,
            targetX, subTop,
            targetX, subBottom)
    }

    function shouldDeferRowHover(nextIndex: int, sceneX: real, sceneY: real): bool {
        if (!root.submenuOpen || root.submenuIndex < 0 || nextIndex === root.submenuIndex)
            return false
        if (root.isInsideSubmenuSafeTriangle(sceneX, sceneY)) {
            root.holdingSubmenuTriangle = true
            root.pendingSubmenuIndex = nextIndex
            submenuOpenTimer.stop()
            submenuIntentTimer.restart()
            return true
        }
        return false
    }

    function handlePointerTracked(sceneX: real, sceneY: real): void {
        root.lastPointerX = sceneX
        root.lastPointerY = sceneY
        root.hasLastPointer = true
        if (!root.holdingSubmenuTriangle) {
            root.safeOriginX = sceneX
            root.safeOriginY = sceneY
            root.hasSafeOrigin = true
        }
    }

    function handlePointerMoved(index: int, sceneX: real, sceneY: real): void {
        root.lastPointerX = sceneX
        root.lastPointerY = sceneY
        root.hasLastPointer = true
        root.safeOriginX = sceneX
        root.safeOriginY = sceneY
        root.hasSafeOrigin = true
        root.cancelSubmenuTimers()
        root.quickIndex = -1
        root.quickHoverIndex = -1
        const entry = root.actions[index]
        const hasSubmenu = entry !== undefined && entry !== null
            && entry.submenu !== undefined && entry.submenu !== null
        if (hasSubmenu && !root.submenuOpen) {
            root.pendingSubmenuIndex = index
            submenuOpenTimer.restart()
        } else {
            root.submenuFor(index)
        }
    }

    function prepareForOpen(): void {
        root.cancelSubmenuTimers()
        root.submenuIndex = -1
        root.submenuFocused = false
        root.suppressingSubmenuFade = true
        root.submenuOpen = false
        root.suppressingSubmenuFade = false
        if (root.shown || (!root.nativePopup && popupWindow.visible)) {
            root.suppressingFade = true
            root.shown = false
            root.suppressingFade = false
        }
    }

    function show(): void {
        root.cancelSubmenuTimers()
        root.openEpoch += 1
        root.popupHadFocus = false
        root.dismissedFromOutsideAt = 0
        root.hasSafeOrigin = false
        root.hasLastPointer = false
        root.returnFocusItem = root.hostWindow !== null
            ? root.hostWindow.activeFocusItem : null
        root.restoreFocusOnClose = true
        root.flipX = false
        root.flipY = false
        root.flipXTried = false
        root.flipYTried = false
        root.lockedFlipX = 0
        root.lockedFlipY = 0
        root.submenuFlipXTried = false
        root.submenuFlipYTried = false
        root.submenuFlipY = false
        root.compositorPositioned = false
        root.submenuFocused = false
        root.submenuEpoch += 1
        root.submenuIndex = -1
        root.submenuOpen = false
        root.submenuActions = []
        root.quickIndex = -1
        root.quickHoverIndex = -1
        root.updateAnchorBounds()
        root.everOpened = true
        if (popupContentLoader.item !== null) {
            // qmllint disable missing-property
            popupContentLoader.item.resetScroll()
            // qmllint enable missing-property
        }
        popupWindow.lastPlacementKey = ""
        popupWindow.ensureAttached()
        popupWindow.syncNativeBackdrop()
        popupWindow.applyWindowPosition(false)
        root.shown = true
        Qt.callLater(root.activateAndFocus, root.openEpoch)
    }

    function activateAndFocus(expectedEpoch: int): void {
        if (!root.shown || expectedEpoch !== root.openEpoch)
            return
        // On Wayland, `xdg_popup.grab` already routes keyboard input to the
        // popup; `raise()`/`requestActivate()` only sends a redundant
        // `xdg_activation_v1` token roundtrip for a non-toplevel surface.
        if (!root.nativePopup) {
            popupWindow.raise()
            popupWindow.requestActivate()
        }
        root.focusRows()
    }

    function deactivateCheck(expectedEpoch: int): void {
        if (!root.shown || expectedEpoch !== root.openEpoch || !root.popupHadFocus)
            return
        if (popupWindow.active)
            return
        if (submenuWindow.visible && submenuWindow.active)
            return
        root.dismissedFromOutsideAt = Date.now()
        root.dismissedFromOutsideX = root.openX
        root.dismissedFromOutsideY = root.openY
        root.close()
    }

    function openAt(x: real, y: real, items: var, quickItems: var, compact: bool): void {
        if (root.shouldSuppressToggleReopen(x, y))
            return
        root.prepareForOpen()
        root.hasAnchorRect = false
        root.anchorRightAligned = false
        root.anchorGap = 0
        root.actions = items || []
        root.quickActions = quickItems || []
        root.compact = compact === true
        root.openX = x
        root.openY = y
        root.above = false
        root.show()
    }

    function openAtRect(x: real, y: real, w: real, h: real, gap: real,
                        rightAlign: bool, items: var, quickItems: var,
                        compact: bool): void {
        if (root.shouldSuppressToggleReopen(x, y))
            return
        root.prepareForOpen()
        root.hasAnchorRect = true
        root.anchorRectWidth = Math.max(1, w)
        root.anchorRectHeight = Math.max(1, h)
        root.anchorGap = Math.max(0, gap)
        root.anchorRightAligned = rightAlign === true
        root.actions = items || []
        root.quickActions = quickItems || []
        root.compact = compact === true
        root.openX = x
        root.openY = y
        root.above = false
        root.show()
    }

    function openAtAboveRect(x: real, y: real, w: real, h: real, gap: real,
                             rightAlign: bool, items: var, quickItems: var,
                             compact: bool): void {
        if (root.shouldSuppressToggleReopen(x, y))
            return
        root.prepareForOpen()
        root.hasAnchorRect = true
        root.anchorRectWidth = Math.max(1, w)
        root.anchorRectHeight = Math.max(1, h)
        root.anchorGap = Math.max(0, gap)
        root.anchorRightAligned = rightAlign === true
        root.actions = items || []
        root.quickActions = quickItems || []
        root.compact = compact === true
        root.openX = x
        root.openY = y
        root.above = true
        root.show()
    }

    function openAbove(x: real, y: real): void {
        if (root.shouldSuppressToggleReopen(x, y))
            return
        root.prepareForOpen()
        root.hasAnchorRect = false
        root.anchorRightAligned = false
        root.anchorGap = 0
        root.quickActions = []
        root.openX = x
        root.openY = y
        root.above = true
        root.show()
    }

    function openAboveRect(x: real, y: real, w: real, h: real, gap: real,
                           rightAlign: bool): void {
        if (root.shouldSuppressToggleReopen(x, y))
            return
        root.prepareForOpen()
        root.hasAnchorRect = true
        root.anchorRectWidth = Math.max(1, w)
        root.anchorRectHeight = Math.max(1, h)
        root.anchorGap = Math.max(0, gap)
        root.anchorRightAligned = rightAlign === true
        root.quickActions = []
        root.openX = x
        root.openY = y
        root.above = true
        root.show()
    }

    function openBelow(x: real, y: real): void {
        if (root.shouldSuppressToggleReopen(x, y))
            return
        root.prepareForOpen()
        root.hasAnchorRect = false
        root.anchorRightAligned = false
        root.anchorGap = 0
        root.quickActions = []
        root.openX = x
        root.openY = y
        root.above = false
        root.show()
    }

    function openBelowRect(x: real, y: real, w: real, h: real, gap: real,
                           rightAlign: bool): void {
        if (root.shouldSuppressToggleReopen(x, y))
            return
        root.prepareForOpen()
        root.hasAnchorRect = true
        root.anchorRectWidth = Math.max(1, w)
        root.anchorRectHeight = Math.max(1, h)
        root.anchorGap = Math.max(0, gap)
        root.anchorRightAligned = rightAlign === true
        root.quickActions = []
        root.openX = x
        root.openY = y
        root.above = false
        root.show()
    }

    function close(): void {
        root.cancelSubmenuTimers()
        root.shown = false
        root.submenuOpen = false
        root.submenuFocused = false
    }

    /// Hands the keyboard to the rows, the way `show()` does. The header band
    /// calls it to give the arrow keys back to the menu.
    function focusRows(): void {
        if (!root.shown || popupContentLoader.item === null)
            return
        if (root.submenuFocused)
            return
        // Preserve header focus (e.g. FilterMenu's nameInput) when already active.
        // qmllint disable missing-property
        if (popupContentLoader.item.headerHasFocus())
            return
        if (root.entries.length > 0)
            popupContentLoader.item.takeFocus()
        else if (root.quickActions.length > 0)
            popupContentLoader.item.focusQuick(0)
        // qmllint enable missing-property
    }

    /// Swaps the rows without moving the panel: the installed apps' commands
    /// arrive asynchronously, and the menu they belong to is already open.
    /// An open submenu is a snapshot of its parent row, so it is re-read from
    /// the new rows too — the answer may be what it was waiting for.
    function replaceActions(items: var, quickItems: var): void {
        root.actions = items
        if (quickItems !== undefined)
            root.quickActions = quickItems
        if (root.submenuIndex >= 0 && root.submenuOpen)
            root.submenuFor(root.submenuIndex)
    }

    function closeSubmenu(): void {
        root.cancelSubmenuTimers()
        const wasFocused = root.submenuFocused
        root.submenuIndex = -1
        root.submenuOpen = false
        root.submenuFocused = false
        if (wasFocused && root.shown && root.quickIndex < 0 && root.quickHoverIndex < 0
            && popupContentLoader.item !== null) {
            // qmllint disable missing-property
            popupContentLoader.item.resumeRowFocus()
            // qmllint enable missing-property
        }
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

    /// Anchors the submenu to a row's right edge in global screen space,
    /// flipping to the left when approaching the monitor's right edge.
    function submenuFor(index: int): void {
        const entry = root.actions[index]
        if (entry === undefined || entry.submenu === undefined || entry.submenu === null) {
            root.closeSubmenu()
            return
        }
        if (popupContentLoader.item === null)
            return
        // qmllint disable missing-property
        const row = popupContentLoader.item.rowItemAt(index)
        // qmllint enable missing-property
        if (row === null)
            return
        const pt = row.mapToItem(null, 0, 0)
        const parentMargin = popupWindow.shadowMargin
        const parentBottom = parentMargin + popupWindow.panelHeight
        const rowTop = Math.max(parentMargin, Math.min(pt.y, parentBottom - 1))
        // Inset the anchor by 4 px from the parent plate edges so the submenu
        // keeps its slight overlap on both the right and flipped-left sides.
        root.submenuAnchorX = parentMargin + 4
        root.submenuAnchorY = rowTop
        root.submenuAnchorWidth = Math.max(1, popupWindow.panelWidth - 8)
        root.submenuAnchorHeight = Math.max(1,
            Math.min(row.height, parentBottom - rowTop))
        const raw = Shell.popupAnchorBounds(popupWindow.token, pt.x, pt.y)
        let bounds = {
            "gx": popupWindow.x + pt.x,
            "gy": popupWindow.y + pt.y,
            "sx": root.anchorBounds.sx,
            "sy": root.anchorBounds.sy,
            "sw": root.anchorBounds.sw,
            "sh": root.anchorBounds.sh
        }
        try {
            bounds = JSON.parse(raw)
        } catch (err) {}
        // qmllint disable missing-property
        const nextNormalized = root.normalized(entry.submenu)
        const submenuWidth = popupContentLoader.item.widthFor(nextNormalized)
        const submenuHeight = Math.min(
            popupContentLoader.item.heightFor(nextNormalized, root.compact) + 8,
            Math.max(80, bounds.sh - 16))
        // qmllint enable missing-property
        const parentLeft = popupWindow.x + popupWindow.shadowMargin
        const parentRight = parentLeft + popupWindow.panelWidth
        // On Wayland the screen rectangle from popupAnchorBounds shares the
        // parent-local coordinate space; let the compositor answer first and
        // flip in the configure handler if it clamps the submenu.
        const flip = !root.nativePopup
            && parentRight + submenuWidth > bounds.sx + bounds.sw - 8
        root.submenuLastFlip = flip
        root.submenuX = flip ? parentLeft - submenuWidth + 4 : parentRight - 4
        root.submenuY = bounds.gy - 5
        root.submenuRowHeight = row.height
        root.submenuFlipXTried = false
        root.submenuFlipYTried = false
        root.submenuFlipY = false
        const wasOpen = root.submenuOpen && submenuWindow.visible
        const prevRow = root.submenuIndex
        submenuWindow.ensureAttached()
        submenuWindow.syncNativeBackdrop()
        root.submenuEpoch += 1
        // Always unmap when switching rows so the new submenu maps once at its
        // final anchor and size instead of jumping across rows via reposition.
        if (wasOpen && prevRow !== index) {
            if (root.nativePopup) {
                root.submenuOpen = false
            } else {
                root.suppressingSubmenuFade = true
                root.submenuOpen = false
                root.suppressingSubmenuFade = false
            }
        }
        root.submenuBounds = bounds
        root.submenuIndex = index
        root.submenuActions = entry.submenu
        root.submenuFocused = false
        root.submenuRowGlobalY = bounds.gy
        const liveResize = wasOpen && prevRow === index
        if (!liveResize)
            submenuWindow.lastPlacementKey = ""
        // Configure the positioner before the popup surface is mapped; Qt
        // reads the extended window type when creating the xdg_popup.
        submenuWindow.applyWindowPosition(liveResize)
        // On Wayland the compositor decides whether the submenu flips left, so
        // guessing `flip = false` slides flipped submenus from the wrong side.
        if (Theme.motion && !root.nativePopup && !liveResize) {
            submenuSlideSpring.from = flip ? 8 : -8
            submenuSlideSpring.restart()
        } else if (!liveResize) {
            submenuSlideSpring.stop()
            root.submenuSlide = 0
        }
        root.submenuOpen = true
    }

    function enterSubmenuKeyboard(): void {
        if (!root.submenuOpen || root.submenuActions.length === 0)
            return
        root.submenuFocused = true
        if (submenuContentLoader.item !== null) {
            // qmllint disable missing-property
            submenuContentLoader.item.takeFocus()
            // qmllint enable missing-property
        }
        if (popupContentLoader.item !== null) {
            // qmllint disable missing-property
            popupContentLoader.item.focusSubmenuProxy()
            // qmllint enable missing-property
        }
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
            root.dismissedFromOutsideAt = 0
            root.restoreFocusOnClose = false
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
            root.dismissedFromOutsideAt = 0
            root.restoreFocusOnClose = false
            root.close()
            root.actionTriggered(id)
        }
    }

    function triggerSubmenuIndex(index: int): void {
        const entry = root.submenuActions[index]
        if (entry === undefined)
            return
        const id = entry.id
        root.dismissedFromOutsideAt = 0
        root.restoreFocusOnClose = false
        root.close()
        root.actionTriggered(id)
    }

    Window {
        id: popupWindow

        property string token: Shell.newToken()
        property bool attached: false
        property string attachedOwner: ""
        property bool nativeBlur: false
        property int chromeMode: 0
        property int outsideDismissButton: 1
        property string lastPlacementKey: ""
        /// QML-composited glass (chrome mode 1) owns its own shadow; native
        /// chrome modes (Windows DWM) already draw one. The margin also keeps
        /// the Wayland blur region inside the visible plate.
        readonly property int shadowMargin: chromeMode === 1 ? Theme.shadowMargin : 0
        readonly property int popupShadowMargin: shadowMargin
        /// Rounded plate radius for the Wayland blur region; a square blur
        /// region shows through the corner cut-outs outside the rounded plate.
        readonly property int popupBlurRadius: chromeMode === 1 ? Theme.radiusLg : 0
        readonly property real panelWidth: popupContentLoader.item !== null
            // qmllint disable missing-property
            ? Math.max(80, Math.round(popupContentLoader.item.desiredWidth))
            // qmllint enable missing-property
            : 220
        readonly property real panelHeight: popupContentLoader.item !== null
            // qmllint disable missing-property
            ? Math.max(32, Math.round(popupContentLoader.item.desiredHeight))
            // qmllint enable missing-property
            : 120
        readonly property int desiredFullWidth: Math.round(panelWidth) + shadowMargin * 2
        readonly property int desiredFullHeight: Math.round(panelHeight) + shadowMargin * 2
        readonly property real desiredWindowX: {
            const margin = shadowMargin
            if (root.nativePopup) {
                const base = root.hasAnchorRect && root.anchorRightAligned
                    ? root.anchorBounds.gx + root.hostW - panelWidth
                    : root.anchorBounds.gx
                const panelLeft = root.flipX
                    ? root.anchorBounds.gx - panelWidth
                    : base
                return Math.round(panelLeft - margin)
            }
            const sx = root.anchorBounds.sx
            const sw = root.anchorBounds.sw
            const gx = root.anchorBounds.gx
            let targetLeft
            if (root.hasAnchorRect) {
                const prefLeft = root.anchorRightAligned
                    ? gx + root.hostW - panelWidth
                    : gx
                const altLeft = root.anchorRightAligned
                    ? gx
                    : gx + root.hostW - panelWidth
                targetLeft = root.lockedFlipX < 0 ? altLeft : prefLeft
            } else {
                targetLeft = root.lockedFlipX < 0 ? gx - panelWidth : gx
            }
            const panelLeft = Math.max(sx + 8, Math.min(targetLeft, sx + sw - panelWidth - 8))
            return Math.round(panelLeft - margin)
        }
        readonly property real desiredWindowY: {
            const margin = shadowMargin
            const gy = root.anchorBounds.gy
            const anchorBottom = root.hasAnchorRect
                ? gy + root.hostH + root.anchorGap
                : gy
            if (root.nativePopup) {
                let panelTop
                if (!root.above)
                    panelTop = root.flipY ? gy - root.anchorGap - panelHeight : anchorBottom
                else
                    panelTop = root.flipY ? anchorBottom : gy - panelHeight - 6
                return Math.round(panelTop - margin)
            }
            const sy = root.anchorBounds.sy
            const sh = root.anchorBounds.sh
            const aboveTop = root.hasAnchorRect
                ? gy - root.anchorGap - panelHeight
                : (root.above ? gy - panelHeight - 6 : gy - panelHeight)
            const targetTop = root.lockedFlipY < 0 ? aboveTop : anchorBottom
            const panelTop = Math.max(sy + 8, Math.min(targetTop, sy + sh - panelHeight - 8))
            return Math.round(panelTop - margin)
        }

        function ensureAttached(): void {
            const owner = root.hostToken()
            if (attached && attachedOwner === owner)
                return
            if (Shell.attachPopup(popupWindow.token, owner)) {
                attached = true
                attachedOwner = owner
                chromeMode = Shell.popupChromeMode(popupWindow.token)
            }
        }

        function syncNativeBackdrop(): void {
            if (!attached)
                ensureAttached()
            nativeBlur = Shell.applyPopupBackdrop(
                popupWindow.token, Theme.glassEnabled, root.dark)
            chromeMode = Shell.popupChromeMode(popupWindow.token)
        }

        objectName: token
        transientParent: root.hostWindow
        flags: root.nativePopup
            ? (Qt.Popup | Qt.FramelessWindowHint)
            : (Qt.Tool | Qt.FramelessWindowHint | Qt.NoDropShadowWindowHint)
        visible: root.everOpened && !root.hostClosing
            && (root.nativePopup ? root.shown : (root.shown || root.menuOpacity > 0.001))
        opacity: root.nativePopup ? 1 : root.menuOpacity
        color: (!nativeBlur && chromeMode === 0) ? Theme.raised : "transparent"

        width: 220
        height: 120

        /// Chrome anchors a menu below the point and flips it above when the
        /// monitor work area would clip it: the panel extends freely beyond the
        /// shell window while never overlapping the taskbar or screen edge.
        /// On Wayland Qt's xdg_popup positioner owns the popup geometry, so
        /// menus flip and slide in the compositor. Older Qt Wayland builds
        /// fall back to placing the window manually and reacting to configure.
        x: 0
        y: 0

        function updateFallbackFlip(liveResize: bool): void {
            const sx = root.anchorBounds.sx
            const sy = root.anchorBounds.sy
            const sw = root.anchorBounds.sw
            const sh = root.anchorBounds.sh
            const gx = root.anchorBounds.gx
            const gy = root.anchorBounds.gy
            const pw = popupWindow.panelWidth
            const ph = popupWindow.panelHeight
            if (!liveResize || root.lockedFlipX === 0) {
                if (root.hasAnchorRect) {
                    if (root.anchorRightAligned) {
                        root.lockedFlipX = (gx + root.hostW - pw < sx + 8 && gx + pw <= sx + sw - 8)
                            ? -1 : 1
                    } else {
                        root.lockedFlipX = (gx + pw > sx + sw - 8 && gx + root.hostW - pw >= sx + 8)
                            ? -1 : 1
                    }
                } else {
                    root.lockedFlipX = (gx + pw > sx + sw - 8 && gx - pw >= sx + 8)
                        ? -1 : 1
                }
            }
            if (!liveResize || root.lockedFlipY === 0) {
                const belowTop = root.hasAnchorRect ? gy + root.hostH + root.anchorGap : gy
                const aboveTop = root.hasAnchorRect
                    ? gy - root.anchorGap - ph
                    : (root.above ? gy - ph - 6 : gy - ph)
                if (!root.above) {
                    root.lockedFlipY = (belowTop + ph > sy + sh - 8 && aboveTop >= sy + 8)
                        ? -1 : 1
                } else {
                    root.lockedFlipY = (aboveTop < sy + 8 && belowTop + ph <= sy + sh - 8)
                        ? 1 : -1
                }
            }
        }

        function applyWindowPosition(liveResize: bool): void {
            if (root.nativePopup) {
                const margin = popupWindow.shadowMargin
                // QWaylandWindow::WindowType::Menu = 3, Qt::Edges bitmask
                // (Top=1, Left=2, Right=4, Bottom=8), constraint_adjustment
                // (slide_x|slide_y = 3 while resizing in place, all = 15 on open).
                const windowRole = 3
                const anchorEdges = root.hasAnchorRect
                    ? (root.above
                        ? (root.anchorRightAligned ? 5 : 3)
                        : (root.anchorRightAligned ? 12 : 10))
                    : 3
                const gravityEdges = root.hasAnchorRect
                    ? (root.above
                        ? (root.anchorRightAligned ? 3 : 5)
                        : (root.anchorRightAligned ? 10 : 12))
                    : (root.above ? 5 : 12)
                const constraints = liveResize ? 3 : 15
                const anchorX = Math.max(0, root.hostX)
                const anchorY = Math.max(0, root.hostY)
                const anchorW = root.hasAnchorRect ? Math.max(1, root.hostW) : 1
                const anchorH = root.hasAnchorRect ? Math.max(1, root.hostH) : 1
                const offsetX = 0
                const offsetY = root.hasAnchorRect
                    ? (root.above ? -Math.round(root.anchorGap) : Math.round(root.anchorGap))
                    : (root.above ? -6 : 0)
                const fullW = popupWindow.desiredFullWidth
                const fullH = popupWindow.desiredFullHeight
                const key = windowRole + ":" + anchorEdges + ":" + gravityEdges
                    + ":" + constraints + ":" + Math.round(anchorX) + ":" + Math.round(anchorY)
                    + ":" + Math.round(anchorW) + ":" + Math.round(anchorH)
                    + ":" + offsetX + ":" + offsetY
                    + ":" + fullW + ":" + fullH + ":" + margin
                if (popupWindow.lastPlacementKey === key)
                    return
                if (Shell.setPopupAnchor(
                        popupWindow.token,
                        windowRole,
                        anchorEdges,
                        gravityEdges,
                        constraints,
                        anchorX,
                        anchorY,
                        anchorW,
                        anchorH,
                        offsetX,
                        offsetY,
                        fullW,
                        fullH,
                        margin)) {
                    popupWindow.lastPlacementKey = key
                    root.compositorPositioned = true
                    return
                }
                root.compositorPositioned = false
            }
            popupWindow.updateFallbackFlip(liveResize)
            width = popupWindow.desiredFullWidth
            height = popupWindow.desiredFullHeight
            x = desiredWindowX
            y = desiredWindowY
        }

        function syncLiveSize(): void {
            if (root.shown)
                popupWindow.applyWindowPosition(true)
        }

        /// Qt Wayland reports an intermediate configure while a previous
        /// xdg_popup.reposition round-trip is still in flight. Wait until the
        /// geometry has been quiet for a frame before treating a mismatch as
        /// a compositor clamp and flipping.
        function checkPlacement(): void {
            if (!root.nativePopup || root.compositorPositioned || !root.shown || !visible)
                return
            let reposition = false
            if (!root.flipXTried && Math.round(x) !== Math.round(desiredWindowX)
                    && x < desiredWindowX) {
                root.flipXTried = true
                root.flipX = true
                reposition = true
            }
            if (!root.flipYTried && Math.round(y) !== Math.round(desiredWindowY)) {
                root.flipYTried = true
                const effectiveAbove = root.above !== root.flipY
                if (!effectiveAbove && y < desiredWindowY) {
                    root.flipY = true
                    reposition = true
                } else if (effectiveAbove && y > desiredWindowY) {
                    root.flipY = true
                    reposition = true
                }
            }
            if (reposition)
                applyWindowPosition(false)
        }

        Timer {
            id: popupSettleTimer
            interval: 40
            repeat: false
            onTriggered: popupWindow.checkPlacement()
        }

        onDesiredFullWidthChanged: if (root.shown) Qt.callLater(popupWindow.syncLiveSize)
        onDesiredFullHeightChanged: if (root.shown) Qt.callLater(popupWindow.syncLiveSize)

        onXChanged: {
            if (root.nativePopup && !root.compositorPositioned && root.shown && visible)
                popupSettleTimer.restart()
        }
        onYChanged: {
            if (root.nativePopup && !root.compositorPositioned && root.shown && visible)
                popupSettleTimer.restart()
        }

        onActiveChanged: {
            if (active) {
                root.popupHadFocus = true
            } else if (root.shown && root.popupHadFocus) {
                Qt.callLater(root.deactivateCheck, root.openEpoch)
            }
        }

        onVisibleChanged: {
            if (visible) {
                ensureAttached()
                syncNativeBackdrop()
            } else {
                lastPlacementKey = ""
                root.cancelSubmenuTimers()
                if (root.nativePopup && root.shown)
                    root.shown = false
                if (!root.shown) {
                    const restoreItem = root.restoreFocusOnClose ? root.returnFocusItem : null
                    root.returnFocusItem = null
                    const expectedEpoch = root.openEpoch
                    // Defer clearing models until after `setVisible(false)`
                    // destroys the `xdg_popup`; clearing synchronously shrinks
                    // the window while the popup is still alive and emits a
                    // storm of `xdg_popup.reposition` requests.
                    Qt.callLater(function () {
                        if (root.shown || root.openEpoch !== expectedEpoch)
                            return
                        root.actions = []
                        root.quickActions = []
                        root.submenuIndex = -1
                        root.submenuOpen = false
                        root.submenuFocused = false
                        root.submenuActions = []
                        if (restoreItem !== null && restoreItem.visible && restoreItem.enabled)
                            restoreItem.forceActiveFocus()
                    })
                }
            }
        }

        onClosing: function (close) {
            if (root.hostClosing) {
                close.accepted = true
                return
            }
            close.accepted = false
            if (root.shown) {
                if (popupWindow.outsideDismissButton !== 2) {
                    root.dismissedFromOutsideAt = Date.now()
                    root.dismissedFromOutsideX = root.openX
                    root.dismissedFromOutsideY = root.openY
                }
                popupWindow.outsideDismissButton = 1
                root.close()
            }
        }

        Loader {
            id: popupContentLoader
            anchors.fill: parent
            anchors.margins: popupWindow.shadowMargin
            active: root.everOpened
            sourceComponent: popupContentComponent
        }

        Component {
            id: popupContentComponent

            FocusScope {
                id: menuContent
                anchors.fill: parent
                opacity: root.nativePopup ? root.menuOpacity : 1
                Accessible.role: Accessible.PopupMenu
                Accessible.ignored: !root.shown

                readonly property int footerHeight: footerLoader.implicitHeight
                readonly property int headerHeight: headerLoader.implicitHeight
                readonly property int quickHeight: quickBar.height
                readonly property real desiredWidth: Math.min(
                    Math.max(80, root.anchorBounds.sw - 16),
                    Math.max(list.naturalWidth, root.quickWidth,
                             footerLoader.implicitWidth))
                readonly property real desiredHeight: Math.min(
                    list.naturalHeight + panel.topPadding + panel.bottomPadding
                        + menuContent.footerHeight + menuContent.headerHeight,
                    Math.min(560, Math.max(120, root.anchorBounds.sh - 16)))

                function resetScroll(): void {
                    list.currentIndex = -1
                    list.hoverIndex = -1
                    list.resetScroll()
                }
                function headerHasFocus(): bool {
                    // qmllint disable missing-property
                    return headerLoader.item !== null && headerLoader.item.activeFocus
                    // qmllint enable missing-property
                }
                function takeFocus(): void {
                    list.takeFocus()
                }
                function resumeRowFocus(): void {
                    if (list.currentIndex >= 0)
                        list.forceActiveFocus()
                    else
                        root.focusRows()
                }
                function focusQuick(index: int): void {
                    if (root.quickActions.length === 0)
                        return
                    root.quickHoverIndex = -1
                    root.quickIndex = Math.max(0, Math.min(root.quickActions.length - 1, index))
                    quickBar.forceActiveFocus()
                }
                function focusSubmenuProxy(): void {
                    submenuKeyProxy.forceActiveFocus()
                }
                function rowItemAt(index: int): Item {
                    return list.rowItemAt(index)
                }
                function widthFor(items: var): real {
                    return list.widthFor(items)
                }
                function heightFor(items: var, compactMode: bool): real {
                    return list.heightFor(items, compactMode)
                }
                function setCurrentRow(idx: int): void {
                    list.hoverIndex = idx
                    list.currentIndex = idx
                }

                /// → hands keyboard navigation into an open submenu while keeping
                /// OS focus on `popupWindow`, avoiding cross-window focus flicker.
                Keys.onRightPressed: function (event) {
                    if (root.submenuOpen && root.submenuActions.length > 0) {
                        root.enterSubmenuKeyboard()
                        event.accepted = true
                    }
                }

                Item {
                    id: submenuKeyProxy
                    focus: root.submenuFocused
                    Accessible.ignored: true

                    Keys.onUpPressed: function (event) {
                        if (submenuContentLoader.item !== null) {
                            // qmllint disable missing-property
                            submenuContentLoader.item.moveSelection(-1)
                            // qmllint enable missing-property
                        }
                        event.accepted = true
                    }
                    Keys.onDownPressed: function (event) {
                        if (submenuContentLoader.item !== null) {
                            // qmllint disable missing-property
                            submenuContentLoader.item.moveSelection(1)
                            // qmllint enable missing-property
                        }
                        event.accepted = true
                    }
                    Keys.onLeftPressed: function (event) {
                        root.closeSubmenu()
                        event.accepted = true
                    }
                    Keys.onEscapePressed: function (event) {
                        root.closeSubmenu()
                        event.accepted = true
                    }
                    Keys.onPressed: function (event) {
                        if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter
                            || event.key === Qt.Key_Space) {
                            if (submenuContentLoader.item !== null) {
                                // qmllint disable missing-property
                                submenuContentLoader.item.activateCurrent()
                                // qmllint enable missing-property
                            }
                            event.accepted = true
                        }
                    }
                }

                Shadow {
                    target: panel
                    visible: popupWindow.shadowMargin > 0
                }

                Rectangle {
                    id: panel

                    readonly property int topPadding: root.quickActions.length > 0 ? menuContent.quickHeight : 4
                    readonly property int bottomPadding: (root.quickActions.length > 0 && root.entries.length === 0) ? 0 : 4

                    anchors.fill: parent
                    radius: popupWindow.chromeMode === 1 ? Theme.radiusLg : 0
                    color: popupWindow.nativeBlur
                        ? (popupWindow.chromeMode === 2 ? "transparent" : Theme.glassTint)
                        : Theme.raised
                    border.width: popupWindow.chromeMode === 2 ? 0 : 1
                    border.color: popupWindow.chromeMode === 2 ? "transparent" : Theme.overlayLine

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
                        height: root.quickActions.length > 0 ? (4 + 50 + (root.entries.length > 0 ? 9 : 4)) : 0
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
                                if (root.submenuOpen)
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
                                        Accessible.ignored: true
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
                        Accessible.ignored: !root.shown
                        menuShown: root.shown
                        hasHeaderBand: root.quickActions.length > 0
                        compact: root.compact
                        vibrant: root.vibrant
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: parent.top
                        anchors.topMargin: panel.topPadding + menuContent.headerHeight
                        anchors.bottom: parent.bottom
                        anchors.bottomMargin: panel.bottomPadding + menuContent.footerHeight
                        maxHeight: height
                        items: root.entries
                        hoverGuard: root.shouldDeferRowHover

                        onTriggered: function (index) { root.triggerIndex(index) }
                        onMoved: function (index) {
                            root.cancelSubmenuTimers()
                            root.quickIndex = -1
                            root.quickHoverIndex = -1
                            root.submenuFor(index)
                        }
                        onPointerMoved: function (index, sceneX, sceneY) {
                            root.handlePointerMoved(index, sceneX, sceneY)
                        }
                        onPointerTracked: function (sceneX, sceneY) {
                            root.handlePointerTracked(sceneX, sceneY)
                        }
                        onBoundaryReached: function (direction) {
                            list.currentIndex = -1
                            list.hoverIndex = -1
                            root.closeSubmenu()
                            menuContent.focusQuick(direction < 0 ? root.quickActions.length - 1 : 0)
                        }
                        onEscapeRequested: {
                            if (root.submenuOpen)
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
            }
        }
    }

    Window {
        id: submenuWindow

        property string token: Shell.newToken()
        property bool attached: false
        property string attachedOwner: ""
        property bool nativeBlur: false
        property int chromeMode: 0
        property int outsideDismissButton: 1
        property string lastPlacementKey: ""
        readonly property int shadowMargin: chromeMode === 1 ? Theme.shadowMargin : 0
        readonly property int popupShadowMargin: shadowMargin
        readonly property int popupBlurRadius: chromeMode === 1 ? Theme.radiusLg : 0
        readonly property real panelWidth: submenuContentLoader.item !== null
            // qmllint disable missing-property
            ? Math.max(80, Math.round(submenuContentLoader.item.desiredWidth))
            // qmllint enable missing-property
            : 180
        readonly property real panelHeight: submenuContentLoader.item !== null
            // qmllint disable missing-property
            ? Math.max(32, Math.round(submenuContentLoader.item.desiredHeight))
            // qmllint enable missing-property
            : 120
        readonly property int desiredFullWidth: Math.round(panelWidth) + shadowMargin * 2
        readonly property int desiredFullHeight: Math.round(panelHeight) + shadowMargin * 2
        readonly property real desiredWindowX: {
            const margin = shadowMargin
            if (root.nativePopup)
                return Math.round(root.submenuX - margin)
            return Math.round(Math.max(
                root.submenuBounds.sx + 8,
                Math.min(root.submenuX,
                         root.submenuBounds.sx + root.submenuBounds.sw - panelWidth - 8)) - margin)
        }
        readonly property real desiredWindowY: {
            const margin = shadowMargin
            if (root.nativePopup) {
                const panelTop = root.submenuFlipY
                    ? root.submenuY + 5 + root.submenuRowHeight - panelHeight
                    : root.submenuY
                return Math.round(panelTop - margin)
            }
            return Math.round(Math.max(
                root.submenuBounds.sy + 8,
                Math.min(root.submenuY,
                         root.submenuBounds.sy + root.submenuBounds.sh - panelHeight - 8)) - margin)
        }

        function ensureAttached(): void {
            const owner = popupWindow.token
            if (attached && attachedOwner === owner)
                return
            if (Shell.attachPopup(submenuWindow.token, owner)) {
                attached = true
                attachedOwner = owner
                chromeMode = Shell.popupChromeMode(submenuWindow.token)
            }
        }

        function syncNativeBackdrop(): void {
            if (!attached)
                ensureAttached()
            nativeBlur = Shell.applyPopupBackdrop(
                submenuWindow.token, Theme.glassEnabled, root.dark)
            chromeMode = Shell.popupChromeMode(submenuWindow.token)
        }

        objectName: token
        transientParent: popupWindow
        flags: root.nativePopup
            ? (Qt.Popup | Qt.FramelessWindowHint)
            : (Qt.Tool | Qt.FramelessWindowHint | Qt.NoDropShadowWindowHint | Qt.WindowDoesNotAcceptFocus)
        visible: root.everOpened && !root.hostClosing
            && (root.nativePopup
                ? (root.shown && root.submenuOpen)
                : ((root.shown && root.submenuOpen) || root.submenuOpacity > 0.001))
        opacity: root.nativePopup ? 1 : root.submenuOpacity
        color: (!nativeBlur && chromeMode === 0) ? Theme.raised : "transparent"

        width: 180
        height: 120

        x: 0
        y: 0

        function applyWindowPosition(liveResize: bool): void {
            if (root.nativePopup) {
                const margin = submenuWindow.shadowMargin
                const fullW = submenuWindow.desiredFullWidth
                const fullH = submenuWindow.desiredFullHeight
                // SubMenu = 4, anchor = Top|Right (5), gravity = Bottom|Right (12),
                // offset = (0, -5) to align the first row with its parent row
                // (inverted to +5 on flip_y), constraints = 3 in-place / 15 on open.
                const constraints = liveResize ? 3 : 15
                const key = "4:5:12:" + constraints + ":" + Math.round(root.submenuAnchorX)
                    + ":" + Math.round(root.submenuAnchorY)
                    + ":" + Math.round(root.submenuAnchorWidth)
                    + ":" + Math.round(root.submenuAnchorHeight)
                    + ":0:-5:" + fullW + ":" + fullH + ":" + margin
                if (submenuWindow.lastPlacementKey === key)
                    return
                if (Shell.setPopupAnchor(
                        submenuWindow.token,
                        4,
                        5,
                        12,
                        constraints,
                        root.submenuAnchorX,
                        root.submenuAnchorY,
                        root.submenuAnchorWidth,
                        root.submenuAnchorHeight,
                        0,
                        -5,
                        fullW,
                        fullH,
                        margin)) {
                    submenuWindow.lastPlacementKey = key
                    root.compositorPositioned = true
                    return
                }
                root.compositorPositioned = false
            }
            width = submenuWindow.desiredFullWidth
            height = submenuWindow.desiredFullHeight
            x = desiredWindowX
            y = desiredWindowY
        }

        function syncLiveSize(): void {
            if (root.submenuOpen)
                submenuWindow.applyWindowPosition(true)
        }

        function checkPlacement(): void {
            if (!root.nativePopup || root.compositorPositioned || !root.submenuOpen || !visible)
                return
            let reposition = false
            if (!root.submenuFlipXTried
                    && Math.round(x) !== Math.round(desiredWindowX)
                    && x < desiredWindowX) {
                root.submenuFlipXTried = true
                // Same tile clamp as the root menu: anchor the submenu to the
                // left side of its parent instead of the window edge.
                const parentLeft = popupWindow.x + popupWindow.shadowMargin
                root.submenuX = parentLeft - panelWidth + 4
                reposition = true
            }
            if (!root.submenuFlipYTried
                    && Math.round(y) !== Math.round(desiredWindowY)
                    && y < desiredWindowY) {
                root.submenuFlipYTried = true
                root.submenuFlipY = true
                reposition = true
            }
            if (reposition)
                applyWindowPosition(false)
        }

        Timer {
            id: submenuSettleTimer
            interval: 40
            repeat: false
            onTriggered: submenuWindow.checkPlacement()
        }

        onDesiredFullWidthChanged: if (root.submenuOpen) Qt.callLater(submenuWindow.syncLiveSize)
        onDesiredFullHeightChanged: if (root.submenuOpen) Qt.callLater(submenuWindow.syncLiveSize)

        onXChanged: {
            if (root.nativePopup && !root.compositorPositioned && root.submenuOpen && visible)
                submenuSettleTimer.restart()
        }

        onYChanged: {
            if (root.nativePopup && !root.compositorPositioned && root.submenuOpen && visible)
                submenuSettleTimer.restart()
        }
        onActiveChanged: {
            if (!active && root.shown && root.popupHadFocus)
                Qt.callLater(root.deactivateCheck, root.openEpoch)
        }

        onVisibleChanged: {
            if (visible) {
                ensureAttached()
                syncNativeBackdrop()
            } else {
                lastPlacementKey = ""
                if (root.nativePopup && root.submenuOpen)
                    root.submenuOpen = false
                if (!root.submenuOpen) {
                    const expectedSubEpoch = root.submenuEpoch
                    Qt.callLater(function () {
                        if (root.submenuOpen || root.submenuEpoch !== expectedSubEpoch)
                            return
                        root.submenuActions = []
                    })
                }
            }
        }

        onClosing: function (close) {
            if (root.hostClosing) {
                close.accepted = true
                return
            }
            close.accepted = false
            root.closeSubmenu()
        }

        Loader {
            id: submenuContentLoader
            anchors.fill: parent
            anchors.margins: submenuWindow.shadowMargin
            active: root.everOpened && root.submenuActions.length > 0
            sourceComponent: submenuComponent
        }

        Component {
            id: submenuComponent

            Item {
                id: submenuContent
                anchors.fill: parent
                opacity: root.nativePopup ? root.submenuOpacity : 1
                // §A4: the panel arrives 8 dp inside its parent and springs
                // out to its place, so it reads as coming out of the row
                // rather than appearing beside it.
                transform: Translate { x: root.submenuSlide }

                readonly property real desiredWidth: Math.min(
                    Math.max(80, root.submenuBounds.sw - 16),
                    submenuList.naturalWidth)
                readonly property real desiredHeight: Math.min(
                    submenuList.naturalHeight + 8,
                    Math.max(80, root.submenuBounds.sh - 16))

                function takeFocus(): void {
                    submenuList.currentIndex = submenuList.firstSelectable()
                    submenuList.hoverIndex = -1
                }

                function moveSelection(delta: int): void {
                    const entries = submenuList.items || []
                    if (entries.length === 0)
                        return
                    const count = entries.length
                    let idx = submenuList.currentIndex
                    for (let step = 0; step < count; step += 1) {
                        idx = idx < 0
                            ? (delta > 0 ? 0 : count - 1)
                            : (idx + delta + count) % count
                        const item = entries[idx]
                        if (item && item.kind !== "separator"
                            && item.kind !== "header" && !item.disabled) {
                            submenuList.currentIndex = idx
                            submenuList.hoverIndex = -1
                            return
                        }
                    }
                }

                function activateCurrent(): void {
                    if (submenuList.currentIndex >= 0
                        && submenuList.currentIndex < root.submenuActions.length) {
                        root.triggerSubmenuIndex(submenuList.currentIndex)
                    }
                }

                Shadow {
                    target: submenuPanel
                    visible: submenuWindow.shadowMargin > 0
                }

                Rectangle {
                    id: submenuPanel
                    Accessible.role: Accessible.PopupMenu
                    Accessible.ignored: !submenuWindow.visible || !root.submenuOpen

                    anchors.fill: parent
                    radius: submenuWindow.chromeMode === 1 ? Theme.radiusLg : 0
                    color: submenuWindow.nativeBlur
                        ? (submenuWindow.chromeMode === 2 ? "transparent" : Theme.glassTint)
                        : Theme.raised
                    border.width: submenuWindow.chromeMode === 2 ? 0 : 1
                    border.color: submenuWindow.chromeMode === 2 ? "transparent" : Theme.overlayLine

                    HoverHandler {
                        onHoveredChanged: {
                            if (hovered)
                                root.cancelSubmenuTimers()
                        }
                    }

                    MenuList {
                        id: submenuList
                        Accessible.ignored: !root.shown || !root.submenuOpen
                            || root.submenuActions.length === 0
                        menuShown: root.shown && root.submenuOpen
                        compact: root.compact
                        vibrant: root.vibrant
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
