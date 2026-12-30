pragma ComponentBehavior: Bound
import QtQuick

// The rows of a menu.
//
// The shell has four menus — the row/empty/sidebar context menu, the view
// menu, the filter menu and the nav bar's two overflow menus — and they had
// three separate copies of this list, drifted to 27 px rows with a 10 px group
// label, and not one of them could be driven from the keyboard: opening a menu
// and pressing ↓ did nothing.
//
// The list takes normalized entries so each caller keeps its own vocabulary:
//
//     { kind: "item" | "header" | "separator",
//       label, glyph, image, checked, danger, disabled, shortcut, submenu }
//
// `image` is a real file icon (an installed application's), `glyph` is one of
// `Glyph`'s kinds. A row shows one or the other in a 16 px gutter; a checked
// row shows the tick there instead, because a menu that stacks a tick and an
// icon in the same slot has to choose one.
FocusScope {
    id: root

    property var items: []
    property int currentIndex: -1
    property real dpr: Screen.devicePixelRatio
    property bool menuShown: true
    property bool hasHeaderBand: false
    /// §A4: a menu's groups are separated by an 8 dp gap. A compact menu keeps
    /// the hairline instead: its rows are few and its groups two rows apart,
    /// so a gap alone reads as nothing there.
    property bool compact: false
    /// M3 2026 optional Vibrant menu style: elevated `surfaceContainer` group
    /// plates with `tertiaryContainer` / `inkOnTertiaryContainer` selection.
    property bool vibrant: false
    property real minWidth: 212
    property real maxWidth: 340

    signal triggered(int index)
    /// The highlighted row changed, by hover or by key. A host with submenus
    /// opens or closes them here, which is why arrowing down a list behaves
    /// like moving the pointer down it.
    signal moved(int index)
    /// Emitted when pointer hover changes rows, carrying the pointer position
    /// in the host window's surface coordinates so hosts can apply submenu
    /// hover-intent / safe-triangle protection.
    signal pointerMoved(int index, real sceneX, real sceneY)
    /// Emitted when the pointer moves inside the currently highlighted row.
    signal pointerTracked(real sceneX, real sceneY)
    /// Optional callback `(nextIndex, sceneX, sceneY) -> bool` returning true
    /// when a submenu safe triangle should temporarily hold the current row.
    property var hoverGuard: null
    /// Escape with no submenu open, or with one: the host knows which.
    signal escapeRequested()
    /// Emitted when Up from the first row or Down from the last row hits a
    /// menu header band (e.g. the horizontal quick-action strip).
    signal boundaryReached(int direction)

    /// M3 Expressive menu rows are one density step above the old 28: 32 dp
    /// gives the 14 px label and the 12 dp selection block room to breathe,
    /// and the density preference scales that (§B3).
    readonly property int rowHeight: Theme.densityRow(Theme.rowDefault)

    /// Whether these rows draw in the gutter at all — an icon, a mark, or a
    /// tick. The whole list shares the answer: labelling each row from its own
    /// contents indents the one ticked entry 22 px past its neighbours, and a
    /// column that breaks for the selected row reads as a fault rather than as
    /// a mark. `widthFor` needs the same answer before any row exists, which is
    /// why this is a question about the entries rather than about the rows.
    function gutterFor(entries: var): bool {
        const rows = entries || []
        for (let index = 0; index < rows.length; index += 1) {
            const entry = rows[index]
            if (entry === undefined || entry === null)
                continue
            if (entry.kind === "separator" || entry.kind === "header")
                continue
            if (entry.image || entry.glyph || entry.checked === true
                    || entry.checkable === true)
                return true
        }
        return false
    }

    readonly property bool gutter: root.gutterFor(root.items)

    /// The width these rows want: the widest one is gutter + label + chord +
    /// chevron, plus the panel's 4 px padding on both sides. Clamped to the
    /// 212–286 range the design uses — below it a two-word menu looks like a
    /// stamp, above it a long entry turns the menu into a banner and pushes
    /// the pointer away from the list it belongs to.
    function widthFor(entries: var): real {
        const rows = entries || []
        const indent = root.gutterFor(rows) ? 34 : 12
        let widest = 0
        for (let index = 0; index < rows.length; index += 1) {
            const entry = rows[index]
            if (entry === undefined || entry === null)
                continue
            if (entry.kind === "separator")
                continue
            labelMeasure.text = entry.label || ""
            if (entry.kind === "header") {
                widest = Math.max(widest,
                    (entry.image ? 28 : 8) + labelMeasure.implicitWidth + 8)
                continue
            }
            let need = indent
            need += labelMeasure.implicitWidth + 12
            if (entry.shortcut) {
                chordMeasure.text = entry.shortcut
                need += chordMeasure.implicitWidth + 12
            }
            if (entry.submenu !== undefined && entry.submenu !== null)
                need += 18
            widest = Math.max(widest, need)
        }
        return Math.max(root.minWidth, Math.min(root.maxWidth, widest + 8))
    }

    /// Two hidden `Text`s used only to measure: setting `.text` and reading
    /// `.implicitWidth` is synchronous, so this stays a pure question — no
    /// rows have to exist before a host can size the panel that will hold
    /// them.
    Text {
        id: labelMeasure
        visible: false
        font.pixelSize: Theme.typeRow
        textFormat: Text.PlainText
    }

    Text {
        id: chordMeasure
        visible: false
        font.family: Theme.monoFamily
        font.pixelSize: Theme.typeMicro
        font.preferShaping: false
        textFormat: Text.PlainText
    }

    /// Measured on every change of `items` instead of in a binding: the
    /// measurement writes into two hidden `Text`s, and a binding that reads
    /// their implicit widths while writing their text is a loop — Qt reports
    /// it and then drops the binding, leaving the panel at a stale width.
    /// Pure height calculation matching each delegate's height formula so
    /// hosts know the exact popup height before `Repeater` builds delegates.
    function heightFor(entries: var, compactMode: bool): real {
        const rows = entries || []
        const sepH = compactMode ? 9 : Theme.space100
        let total = 0
        for (let index = 0; index < rows.length; index += 1) {
            const entry = rows[index]
            if (entry === undefined || entry === null)
                continue
            if (entry.kind === "separator")
                total += sepH
            else if (entry.kind === "header")
                total += 28
            else
                total += root.rowHeight
        }
        return total
    }

    property real naturalWidth: 240
    property real naturalHeight: 0
    onItemsChanged: {
        root.recomputeWidth()
        root.recomputeHeight()
    }
    onCompactChanged: root.recomputeHeight()
    onRowHeightChanged: root.recomputeHeight()
    Component.onCompleted: {
        root.recomputeWidth()
        root.recomputeHeight()
    }

    function recomputeWidth(): void {
        root.naturalWidth = root.widthFor(root.items)
    }

    function recomputeHeight(): void {
        root.naturalHeight = root.heightFor(root.items, root.compact)
    }

    /// A menu with twenty rows is taller than a window, and that is the normal
    /// case for the view menu rather than the exception. The panel asks for the
    /// height it can actually get, and the rows scroll inside it — clipped rows
    /// with no way to reach them would make the bottom half of every long menu
    /// unreachable from the keyboard and the pointer alike.
    property real maxHeight: Number.POSITIVE_INFINITY

    /// True for a moment after the list scrolls. Scrolling moves the rows under
    /// a stationary pointer, which fires the same position events real motion
    /// does; without this the highlight would jump back to whatever row slid
    /// under the cursor and the arrow keys would appear to do nothing.
    property bool scrollGuard: false

    /// The row the pointer is on, which is not always the highlighted row: the
    /// arrow keys can move the highlight away from a pointer that has stopped
    /// moving, and two filled rows would read as two selections.
    property int hoverIndex: -1

    /// What the rows want, before any clamp: the host sizes its panel from
    /// this, so the bindings never chase the panel's own height.
    readonly property real contentHeight: column.implicitHeight

    implicitHeight: Math.min(root.contentHeight, root.maxHeight)
    implicitWidth: root.naturalWidth

    function isSelectable(index: int): bool {
        const entry = root.items[index]
        if (entry === undefined || entry === null)
            return false
        if (entry.kind === "header" || entry.kind === "separator")
            return false
        return entry.disabled !== true && entry.enabled !== false
    }

    function firstSelectable(): int {
        for (let index = 0; index < root.items.length; index += 1) {
            if (root.isSelectable(index))
                return index
        }
        return -1
    }

    function lastSelectable(): int {
        for (let index = root.items.length - 1; index >= 0; index -= 1) {
            if (root.isSelectable(index))
                return index
        }
        return -1
    }

    function moveCurrent(delta: int): void {
        if (root.items.length === 0)
            return
        if (root.hasHeaderBand) {
            const first = root.firstSelectable()
            const last = root.lastSelectable()
            if ((delta < 0 && (root.currentIndex === first || root.currentIndex < 0))
                    || (delta > 0 && root.currentIndex === last)) {
                root.boundaryReached(delta)
                return
            }
        }
        let index = root.currentIndex
        for (let step = 0; step < root.items.length; step += 1) {
            index = (index + delta + root.items.length) % root.items.length
            if (root.isSelectable(index)) {
                root.hoverIndex = -1
                root.currentIndex = index
                root.moved(index)
                root.revealCurrent()
                return
            }
        }
    }

    function activateCurrent(): void {
        if (root.isSelectable(root.currentIndex))
            root.triggered(root.currentIndex)
    }

    /// The delegate for a row, so a host can anchor a submenu to it. Rows are
    /// not a uniform height (a separator is 9, a group label 22), so the index
    /// cannot be multiplied by a constant.
    function rowItemAt(index: int): Item {
        return rowRepeater.itemAt(index)
    }

    /// Called by the host right after it becomes visible, or when the pointer
    /// leaves a submenu. Focus lands on the first row that can be run, not on
    /// the panel, so Enter works immediately; an already-valid highlight is
    /// kept, because hovering a row must not send the highlight back to the
    /// top of the list.
    function takeFocus(): void {
        root.forceActiveFocus()
        if (!root.isSelectable(root.currentIndex))
            root.currentIndex = root.firstSelectable()
        root.revealCurrent()
    }

    function takeFocusLast(): void {
        root.forceActiveFocus()
        const last = root.lastSelectable()
        if (last >= 0)
            root.currentIndex = last
        root.revealCurrent()
    }

    /// Back to the first row. The panels are reused between openings, so
    /// without this a menu opened near the window's bottom edge would start
    /// scrolled to wherever the last one left off.
    function resetScroll(): void {
        flick.contentY = 0
    }

    /// Scrolls the highlighted row into view. Only the keyboard needs this:
    /// a row reached by the pointer is already on screen. A zero height means
    /// the panel has not been laid out yet, and scrolling then would leave the
    /// list one row off before it ever appeared.
    function revealCurrent(): void {
        if (flick.height <= 0)
            return
        const row = rowRepeater.itemAt(root.currentIndex)
        if (row === null)
            return
        if (row.y < flick.contentY)
            flick.contentY = row.y
        else if (row.y + row.height > flick.contentY + flick.height)
            flick.contentY = row.y + row.height - flick.height
    }

    focus: true

    /// The panel is announced as a menu, so the rows below are read as its
    /// items rather than as loose text on the window.
    Accessible.role: Accessible.PopupMenu
    Accessible.name: qsTr("菜单")

    Keys.onUpPressed: function (event) {
        root.moveCurrent(-1)
        event.accepted = true
    }
    Keys.onDownPressed: function (event) {
        root.moveCurrent(1)
        event.accepted = true
    }
    Keys.onPressed: function (event) {
        if (event.key === Qt.Key_Home) {
            root.hoverIndex = -1
            root.currentIndex = root.firstSelectable()
            root.moved(root.currentIndex)
            root.revealCurrent()
            event.accepted = true
        } else if (event.key === Qt.Key_End) {
            root.hoverIndex = -1
            for (let index = root.items.length - 1; index >= 0; index -= 1) {
                if (root.isSelectable(index)) {
                    root.currentIndex = index
                    root.moved(index)
                    root.revealCurrent()
                    break
                }
            }
            event.accepted = true
        } else if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter
                   || event.key === Qt.Key_Space) {
            root.activateCurrent()
            event.accepted = true
        } else if (event.key === Qt.Key_Escape) {
            root.escapeRequested()
            event.accepted = true
        }
    }

    Timer {
        id: scrollGuardTimer
        interval: 140
        onTriggered: root.scrollGuard = false
    }

    Flickable {
        id: flick

        anchors.fill: parent
        contentWidth: width
        contentHeight: column.implicitHeight
        boundsBehavior: Flickable.StopAtBounds
        clip: true
        enabled: root.menuShown
        interactive: root.menuShown && root.contentHeight > root.height

        onContentYChanged: {
            root.scrollGuard = true
            root.hoverIndex = -1
            scrollGuardTimer.restart()
        }

        ScrollBar {
            target: flick
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.bottom: parent.bottom
            anchors.rightMargin: 2
        }

        Column {
            id: column

            width: flick.width

            Repeater {
                id: rowRepeater

                model: root.items

                delegate: Item {
                    id: entry

                    required property int index
                    required property var modelData

                    readonly property bool separator: modelData.kind === "separator"
                    readonly property bool header: modelData.kind === "header"
                    readonly property bool selectable: root.isSelectable(entry.index)
                    /// Greyed out: the verb cannot be run on this selection.
                    /// The label and the mark have to agree, or a menu reads as
                    /// half available.
                    readonly property bool barred: modelData.disabled === true
                        || modelData.enabled === false
                    readonly property bool current: root.currentIndex === entry.index
                    readonly property bool hasImage: !separator && !header
                        && !!modelData.image
                    readonly property bool hasGlyph: !separator && !header
                        && !!modelData.glyph && !modelData.checked && !hasImage
                    readonly property bool hasCheck: !separator && !header
                        && modelData.checked === true && !hasImage
                    readonly property bool isGroupFirst: !separator
                        && (entry.index === 0
                            || (root.items[entry.index - 1] !== undefined
                                && root.items[entry.index - 1] !== null
                                && root.items[entry.index - 1].kind === "separator"))
                    readonly property bool isGroupLast: !separator
                        && (entry.index === root.items.length - 1
                            || (root.items[entry.index + 1] !== undefined
                                && root.items[entry.index + 1] !== null
                                && root.items[entry.index + 1].kind === "separator"))
                    readonly property color checkedBg: root.vibrant
                        ? Theme.tertiaryContainer : Theme.secondaryContainer
                    readonly property color checkedInk: root.vibrant
                        ? Theme.inkOnTertiaryContainer : Theme.inkOnSecondaryContainer
                    readonly property color focusRingColor: root.vibrant
                        ? Theme.tertiary : Theme.accent

                    width: column.width
                    height: separator ? (root.compact ? 9 : Theme.space100)
                        : (header ? 28 : root.rowHeight)

                    // The row is the accessible element, not the label inside
                    // it: a screen reader has to be able to say which verb is
                    // highlighted, which one is ticked and which one is barred,
                    // and only the row knows all three. A separator is a
                    // drawing, not a thing to read.
                    //
                    // `enabled` is the "unavailable" state Qt exposes to
                    // assistive technology, and it is also what stops a pointer
                    // from arming a row it cannot run — the two agree because
                    // they are one property.
                    enabled: entry.header || entry.separator || entry.selectable
                    Accessible.ignored: entry.separator
                    Accessible.role: entry.header ? Accessible.StaticText
                                                  : Accessible.MenuItem
                    Accessible.name: entry.modelData.label || ""
                    Accessible.selectable: entry.selectable
                    Accessible.selected: entry.current
                    Accessible.checkable: entry.modelData.checkable === true
                    Accessible.checked: entry.modelData.checked === true
                    Accessible.onPressAction: {
                        if (entry.selectable)
                            root.triggered(entry.index)
                    }

                    // The rule that splits groups in a compact menu: 1 px of
                    // hairline with 4 px of air on each side, inset from the
                    // panel's own padding. Every other menu leaves the row
                    // empty, and the 8 dp of air is the group boundary.
                    Rectangle {
                        visible: entry.separator && root.compact
                        anchors.verticalCenter: parent.verticalCenter
                        x: 8
                        width: Math.max(0, parent.width - 16)
                        height: Theme.ruleWidth(root.dpr)
                        color: Theme.hairline
                    }

                    // M3 Expressive grouped container plate for non-compact menus.
                    Rectangle {
                        id: groupPlate
                        visible: !root.compact && !entry.separator
                        anchors.fill: parent
                        anchors.leftMargin: 4
                        anchors.rightMargin: 4
                        topLeftRadius: entry.isGroupFirst ? Theme.radiusSegOuter : 0
                        topRightRadius: topLeftRadius
                        bottomLeftRadius: entry.isGroupLast ? Theme.radiusSegOuter : 0
                        bottomRightRadius: bottomLeftRadius
                        color: root.vibrant ? Theme.surfaceContainer : Theme.surfaceContainerLow
                        Accessible.ignored: true
                    }

                    // A group label. The application groups in the shell-command
                    // submenu carry the app's own icon, so the slot is not always
                    // empty even at 11 px.
                    Item {
                        visible: entry.header
                        anchors.fill: parent
                        anchors.leftMargin: 4
                        anchors.rightMargin: 4

                        Image {
                            visible: entry.header && !!entry.modelData.image
                            x: 8
                            width: 14
                            height: 14
                            anchors.verticalCenter: parent.verticalCenter
                            source: entry.modelData.image || ""
                            fillMode: Image.PreserveAspectFit
                            asynchronous: true
                            cache: true
                        }

                        Text {
                            x: entry.modelData.image ? 28 : 8
                            width: parent.width - x - 8
                            anchors.verticalCenter: parent.verticalCenter
                            text: entry.modelData.label || ""
                            color: Theme.inkTertiary
                            font.pixelSize: Theme.typeCaption
                            font.weight: Theme.weightStrong
                            textFormat: Text.PlainText
                            elide: Text.ElideRight
                        }
                    }

                    Rectangle {
                        id: menuRowPlate
                        visible: entry.selectable
                        anchors.fill: parent
                        anchors.leftMargin: root.compact ? 4 : 8
                        anchors.rightMargin: root.compact ? 4 : 8
                        anchors.topMargin: 1
                        anchors.bottomMargin: 1
                        radius: Theme.radiusMd
                        color: entry.hasCheck ? entry.checkedBg
                            : (entry.current
                                ? (root.vibrant ? Theme.tertiaryContainer : Theme.selection)
                                : (root.hoverIndex === entry.index ? Theme.hover
                                                                  : "transparent"))
                        border.width: (entry.hasCheck && entry.current && root.hoverIndex !== entry.index) ? 1 : 0
                        border.color: entry.focusRingColor
                        Behavior on color {
                            enabled: Theme.motion
                            ColorAnimation {
                                duration: Theme.motionFast
                                easing.type: Theme.motionEaseEffects
                            }
                        }

                        InkRipple {
                            id: menuRowRipple
                            radius: Theme.radiusMd
                        }
                    }

                    Image {
                        visible: entry.hasImage
                        x: 12
                        width: 16
                        height: 16
                        anchors.verticalCenter: parent.verticalCenter
                        source: entry.hasImage ? (entry.modelData.image || "") : ""
                        fillMode: Image.PreserveAspectFit
                        asynchronous: true
                        cache: true
                    }

                    Glyph {
                        visible: entry.hasGlyph
                        x: 12
                        width: 14
                        height: 14
                        anchors.verticalCenter: parent.verticalCenter
                        kind: entry.modelData.glyph || ""
                        dpr: root.dpr
                        tint: entry.modelData.danger === true ? Theme.danger
                            : (entry.barred ? Theme.inkTertiary : Theme.inkSecondary)
                    }

                    Glyph {
                        visible: entry.hasCheck
                        x: 12
                        width: 14
                        height: 14
                        anchors.verticalCenter: parent.verticalCenter
                        kind: "check"
                        dpr: root.dpr
                        tint: entry.barred ? Theme.inkTertiary : entry.checkedInk
                    }

                    Text {
                        visible: !entry.separator && !entry.header
                        anchors.left: parent.left
                        anchors.leftMargin: root.gutter ? 34 : 12
                        anchors.right: chord.visible ? chord.left
                            : (submenuMark.visible ? submenuMark.left : parent.right)
                        anchors.rightMargin: (chord.visible || submenuMark.visible) ? 6 : 12
                        anchors.verticalCenter: parent.verticalCenter
                        text: entry.modelData.label || ""
                        color: {
                            if (entry.barred)
                                return Theme.inkTertiary
                            if (entry.modelData.danger === true)
                                return Theme.danger
                            if (entry.hasCheck)
                                return entry.checkedInk
                            return entry.current
                                ? (root.vibrant ? Theme.inkOnTertiaryContainer : Theme.selectionInk)
                                : Theme.ink
                        }
                        font.pixelSize: Theme.typeRow
                        // Pointer hover also sets `currentIndex`, but it must
                        // not change the label weight; only keyboard selection
                        // or checked state carries the emphasis.
                        font.weight: (entry.current && root.hoverIndex !== entry.index)
                            ? Theme.weightEmphasis
                            : (entry.hasCheck ? Theme.weightStrong : Font.Normal)
                        textFormat: Text.PlainText
                        elide: Text.ElideRight
                    }

                    Text {
                        id: chord

                        visible: !entry.separator && !entry.header
                            && !!entry.modelData.shortcut
                        anchors.right: submenuMark.visible ? submenuMark.left
                                                           : parent.right
                        anchors.rightMargin: submenuMark.visible ? 6 : 12
                        anchors.verticalCenter: parent.verticalCenter
                        text: entry.modelData.shortcut || ""
                        color: Theme.inkTertiary
                        font.family: Theme.monoFamily
                        font.pixelSize: Theme.typeMicro
                        font.preferShaping: false
                        textFormat: Text.PlainText
                    }

                    Glyph {
                        id: submenuMark

                        visible: !entry.separator && !entry.header
                            && entry.modelData.submenu !== undefined
                            && entry.modelData.submenu !== null
                        anchors.right: parent.right
                        anchors.rightMargin: 10
                        anchors.verticalCenter: parent.verticalCenter
                        width: 12
                        height: 12
                        kind: "chevron"
                        dpr: root.dpr
                        tint: Theme.inkSecondary
                    }

                    MouseArea {
                        id: hover

                        anchors.fill: parent
                        enabled: root.menuShown && entry.selectable
                        hoverEnabled: true
                        cursorShape: entry.selectable ? Qt.PointingHandCursor
                                                      : Qt.ArrowCursor

                        // Motion, not entry: a row sliding under a
                        // stationary pointer — because the keyboard scrolled
                        // the list — must not steal the highlight back from
                        // the row the reader is steering with the arrow keys.
                        onPositionChanged: function (mouse) {
                            if (root.scrollGuard)
                                return
                            const pt = hover.mapToItem(null, mouse.x, mouse.y)
                            // A move inside the row already highlighted is not a
                            // new row; still report the coordinate so the host's
                            // submenu safe triangle tracks the latest point.
                            if (root.currentIndex === entry.index) {
                                root.pointerTracked(pt.x, pt.y)
                                return
                            }
                            if (typeof root.hoverGuard === "function"
                                    && root.hoverGuard(entry.index, pt.x, pt.y)) {
                                root.pointerTracked(pt.x, pt.y)
                                return
                            }
                            root.hoverIndex = entry.index
                            root.currentIndex = entry.index
                            root.pointerMoved(entry.index, pt.x, pt.y)
                        }

                        onPressed: function (mouse) {
                            const pt = menuRowPlate.mapFromItem(hover, mouse.x, mouse.y)
                            menuRowRipple.burst(pt.x, pt.y)
                        }
                        onReleased: menuRowRipple.release()
                        onCanceled: menuRowRipple.release()
                        onClicked: root.triggered(entry.index)
                    }
                }
            }
        }
    }
}
