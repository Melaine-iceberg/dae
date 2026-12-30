pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import "Localize.js" as Localize

// Miller columns: the tab's directory on the left, the selected folder's
// children one column to the right, and so on.
//
// The first column is the tab's own listing, so switching between list and
// column mode keeps the same rows, selection and stream. Every deeper column
// owns a `DirectoryListModel`; drilling replaces the chain from the clicked
// depth, which is what makes clicking an earlier column truncate the trail.
//
// The row grammar is the detail list's, narrowed: 32 px rows on the canvas,
// the same signalSoft track for selection, a `fill` plate for the folder whose
// children are open, and the chevron the prototype draws for drillable rows.
Item {
    id: root

    property var tab: null
    /// True while a floating contextual selection bar hovers over the bottom
    /// of the listing; every column reserves matching scroll clearance.
    property bool floatingBarActive: false
    property string dropTargetPath: ""
    property string dropBlockedPath: ""
    /// The shell's shared key handler. Navigation keys stay with the column
    /// (they mean drill and pop here); commands use the same bindings as the
    /// list and grid instead of a second, smaller shortcut set.
    property var keyHandler: null
    property real dpr: Screen.devicePixelRatio
    /// Inline rename state owned by `FileList`.
    property string renamePath: ""
    property string renameOriginalName: ""
    property string renameExtension: ""
    property bool renameIsDir: false
    property string renameError: ""

    /// Directories opened by each column, left to right: `chain[0]` is the
    /// folder the first column drilled into. The number of columns is
    /// `chain.length + 1`.
    property list<string> chain: []
    readonly property list<string> emptyList: []

    /// The column with the keyboard and the current command target. Miller
    /// columns keep selection in every column; this index says which one the
    /// footer and the keyboard mean when a path could be ambiguous.
    property int activePaneIndex: 0

    signal activateRequested(string path, bool isDir)
    signal upRequested()
    signal contextRequested(string path, bool isDir, real x, real y)
    signal emptyContextRequested(real x, real y)
    signal selectionChanged()
    signal dragOutRequested(var paths, string mode)
    signal inlineRenameRequested(string path)
    signal renameDraftEdited(string text)
    signal renameCommitRequested()
    signal renameCancelRequested()

    readonly property string density: ExplorerPrefs.density
    readonly property int rowHeight: density === "compact" ? Theme.rowCompact
        : density === "spacious" ? Theme.rowSpacious : Theme.rowDefault
    readonly property int headerHeight: Theme.rowCompact
    readonly property int columnWidth: 260

    Connections {
        target: root.tab !== null ? root.tab.listing : null
        function onPathChanged() {
            root.chain = []
            root.activePaneIndex = 0
        }
    }

    onChainChanged: {
        if (root.renamePath !== "")
            root.renameCancelRequested()
        Qt.callLater(function () {
            root.focusActivePane()
        })
    }

    function paneAt(index: int): ColumnPane {
        if (index < 0 || index >= panes.count)
            return null
        return panes.itemAt(index) as ColumnPane
    }

    function clampedActivePane(): int {
        return Math.max(0, Math.min(panes.count - 1, root.activePaneIndex))
    }

    function activePane(): ColumnPane {
        return root.paneAt(root.clampedActivePane())
    }

    function scrollActiveIntoView(): void {
        const index = root.clampedActivePane()
        const left = index * root.columnWidth
        if (left < flick.contentX)
            flick.contentX = left
        else if (left + root.columnWidth > flick.contentX + flick.width)
            flick.contentX = left + root.columnWidth - flick.width
    }

    function focusActivePane(): void {
        const pane = root.activePane()
        if (pane !== null)
            pane.takeFocus()
        root.scrollActiveIntoView()
    }

    function currentModel(): DirectoryListModel {
        const pane = root.activePane()
        return pane !== null ? pane.listing : null
    }

    function currentIndex(): int {
        const pane = root.activePane()
        return pane !== null ? pane.currentIndex() : -1
    }

    function currentPath(): string {
        const pane = root.activePane()
        return pane !== null ? pane.currentPath() : ""
    }

    function pathAtIndex(index: int): string {
        const pane = root.activePane()
        return pane !== null ? pane.listing.pathAt(index) : ""
    }

    function activateIndex(index: int): void {
        const pane = root.activePane()
        if (pane === null)
            return
        const path = pane.listing.pathAt(index)
        if (path !== "")
            root.activateRequested(path, pane.listing.isDirectoryAt(index))
    }

    function activatePath(path: string): void {
        const pane = root.paneForPath(path)
        if (pane === null) {
            Workspace.openPath(path)
            return
        }
        const index = pane.listing.indexOfPath(path)
        root.activateRequested(path, pane.listing.isDirectoryAt(index))
    }

    /// The pane that owns `path`, searched from the deepest column outward.
    /// A selected path is unique to one directory listing, so the first hit is
    /// also its parent model.
    function dropDirectoryAt(x: real, y: real): string {
        const contentX = flick.contentX + x
        const colIndex = Math.floor(contentX / root.columnWidth)
        if (colIndex >= 0 && colIndex < panes.count) {
            const pane = panes.itemAt(colIndex) as ColumnPane
            if (pane !== null)
                return pane.dropDirectoryAt(contentX - colIndex * root.columnWidth, y)
        }
        return root.tab !== null && root.tab.listing !== null ? root.tab.listing.path : ""
    }

    function dropPathAt(x: real, y: real): string {
        const contentX = flick.contentX + x
        const colIndex = Math.floor(contentX / root.columnWidth)
        if (colIndex >= 0 && colIndex < panes.count) {
            const pane = panes.itemAt(colIndex) as ColumnPane
            if (pane !== null)
                return pane.dropPathAt(contentX - colIndex * root.columnWidth, y)
        }
        return ""
    }

    function paneForPath(path: string): ColumnPane {
        if (path === "")
            return null
        for (let index = panes.count - 1; index >= 0; index -= 1) {
            const pane = panes.itemAt(index) as ColumnPane
            if (pane !== null && pane.listing.indexOfPath(path) >= 0)
                return pane
        }
        return null
    }

    function modelForPath(path: string): DirectoryListModel {
        const pane = root.paneForPath(path)
        if (pane !== null)
            return pane.listing
        const active = root.activePane()
        return active !== null ? active.listing : null
    }

    function prepareInlineRename(path: string): bool {
        const pane = root.paneForPath(path)
        if (pane === null)
            return false
        root.activePaneIndex = pane.depth
        root.scrollActiveIntoView()
        return pane.prepareInlineRename(path)
    }

    function drill(path: string, depth: int): void {
        if (path === "")
            return
        const next = []
        const limit = Math.min(depth, root.chain.length)
        for (let index = 0; index < limit; index += 1)
            next.push(root.chain[index])
        next.push(path)
        root.chain = next
        root.activePaneIndex = next.length
    }

    function pop(depth: int): void {
        if (depth <= 0)
            return
        const next = []
        const limit = Math.min(depth - 1, root.chain.length)
        for (let index = 0; index < limit; index += 1)
            next.push(root.chain[index])
        root.chain = next
        root.activePaneIndex = Math.max(0, depth - 1)
    }

    function takeFocus(): void {
        const pane = root.paneAt(root.clampedActivePane())
        if (pane !== null)
            pane.takeFocus()
        root.scrollActiveIntoView()
    }

    /// Every column owns its own model, so the selection spans several of
    /// them. The shell asks this view once and gets the union, the same way it
    /// asked the tab's map before.
    function selectedPathList(): list<string> {
        const paths = []
        for (let index = 0; index < panes.count; index += 1) {
            const pane = panes.itemAt(index) as ColumnPane
            if (pane !== null) {
                const selected = pane.listing.selectedPaths()
                for (let j = 0; j < selected.length; j += 1)
                    paths.push(selected[j])
            }
        }
        return paths
    }

    /// Bumped whenever any column's selection moves, so the sum below is
    /// re-read even where a column had no delegate yet when it was first
    /// evaluated.
    property int selectionRevision: 0

    readonly property int selectionCount: {
        void selectionRevision
        let total = 0
        for (let index = 0; index < panes.count; index += 1) {
            const pane = panes.itemAt(index) as ColumnPane
            if (pane !== null)
                total += pane.listing.selectedCount
        }
        return total
    }

    /// The union selection's file total. Miller columns select at most one row
    /// per column, so asking the workspace to sum the selected paths is
    /// cheaper than teaching every pane model to publish a second total.
    readonly property string selectionSizeText: {
        void selectionRevision
        return root.selectionCount > 0
            ? Workspace.selectionSizeText(root.selectedPathList()) : ""
    }

    function clearSelection(): void {
        for (let index = 0; index < panes.count; index += 1) {
            const pane = panes.itemAt(index) as ColumnPane
            if (pane !== null)
                pane.listing.clearSelection()
        }
    }

    function isArchiveRoot(path: string): bool {
        return /^archive:.*!$/i.test(path)
    }

    function nameOf(path: string): string {
        let text = path.replace(/[\\/]+$/, "")
        if (/^archive:.*!$/i.test(text))
            text = text.substring(0, text.length - 1)
        const parts = text.split(/[\\/]/)
        return parts.length > 0 ? parts[parts.length - 1] : text
    }

    Rectangle {
        anchors.fill: parent
        color: Theme.content
    }

    MouseArea {
        Accessible.ignored: true
        anchors.fill: parent
        acceptedButtons: Qt.RightButton
        onPressed: function (mouse) {
            const point = mapToItem(null, mouse.x, mouse.y)
            root.emptyContextRequested(point.x, point.y)
        }
    }

    Flickable {
        id: flick
        anchors.fill: parent
        contentWidth: columns.width
        contentHeight: height
        clip: true
        boundsBehavior: Flickable.StopAtBounds

        Row {
            id: columns
            height: flick.height

            Repeater {
                id: panes
                model: root.chain.length + 1

                delegate: ColumnPane {
                    required property int index

                    height: columns.height
                    /// §11.3: every column is 260 dp, including the last one;
                    /// the trail scrolls horizontally rather than stretching a
                    /// half-filled pane into one wide column.
                    width: root.columnWidth
                    depth: index
                    path: index === 0 ? "" : root.chain[index - 1]
                    activeChildPath: index < root.chain.length ? root.chain[index] : ""
                    dimmed: index < panes.count - 1
                    rowHeight: root.rowHeight
                    dpr: root.dpr
                    tab: root.tab

                    onDrillRequested: function (path, depth) {
                        root.drill(path, depth)
                    }
                    onPopRequested: function (depth) {
                        root.pop(depth)
                    }
                    onActivateRequested: function (path, isDir) {
                        root.activateRequested(path, isDir)
                    }
                    onContextRequested: function (path, isDir, x, y) {
                        root.contextRequested(path, isDir, x, y)
                    }
                    onSelectionChanged: {
                        root.selectionRevision += 1
                        root.selectionChanged()
                    }
                    onDragOutRequested: function (paths, mode) {
                        root.dragOutRequested(paths, mode)
                    }
                }
            }
        }
    }

    component ColumnPane: Item {
        id: pane

        required property int depth
        required property string path
        required property string activeChildPath
        property bool dimmed: false
        /// The column that owns the keyboard. Miller columns need this: three
        /// panes can show a selection, but only one of them is the one the
        /// arrow keys will move.
        readonly property bool activePane: root.activePaneIndex === pane.depth
        property var tab: null
    /// True while a floating contextual selection bar hovers over the bottom
    /// of the listing; every column reserves matching scroll clearance.
    property bool floatingBarActive: false
    property string dropTargetPath: ""
    property string dropBlockedPath: ""
        property int rowHeight: Theme.controlLg
        property real dpr: Screen.devicePixelRatio
        property bool keyboardCursor: false
        property string typeAheadBuffer: ""
        property string lastClickPath: ""
        property double lastClickTime: 0

        property bool dragArmed: false
        property bool dragStarted: false
        property int dragIndex: -1
        property real dragStartX: 0
        property real dragStartY: 0
        property list<string> dragPaths: []
        property bool suppressClick: false

        function resetDrag(): void {
            dragArmed = false
            dragStarted = false
            dragIndex = -1
            dragStartX = 0
            dragStartY = 0
            dragPaths = []
            suppressClick = false
        }

        function modeFor(modifiers: int): string {
            const ctrl = (modifiers & Qt.ControlModifier) !== 0
            const shift = (modifiers & Qt.ShiftModifier) !== 0
            if ((modifiers & Qt.AltModifier) !== 0 || (ctrl && shift))
                return "link"
            if (ctrl)
                return "copy"
            if (shift)
                return "move"
            return "any"
        }

        function prepareDrag(index: int, filePath: string, selected: bool, mouse: var): void {
            resetDrag()
            if (pane.tab === null || pane.listing.remote)
                return
            if (!selected && (mouse.modifiers
                              & (Qt.ControlModifier | Qt.ShiftModifier)) === 0)
                pane.handleClick(index, false, false)
            dragPaths = selected ? pane.selectedPathList() : [filePath]
            dragIndex = index
            dragStartX = mouse.x
            dragStartY = mouse.y
            dragArmed = true
        }

        function continueDrag(mouse: var): void {
            if (!dragArmed || dragStarted)
                return
            if ((mouse.buttons & Qt.LeftButton) === 0) {
                dragArmed = false
                return
            }
            const dx = mouse.x - dragStartX
            const dy = mouse.y - dragStartY
            if (Math.sqrt(dx * dx + dy * dy) < 6)
                return
            dragArmed = false
            dragStarted = true
            suppressClick = true
            // As in the grid: snapshot before the list property is reset.
            const paths = dragPaths.slice(0)
            dragPaths = []
            if (paths.length > 0)
                pane.dragOutRequested(paths, modeFor(mouse.modifiers))
        }

        signal drillRequested(string path, int depth)
        signal popRequested(int depth)
        signal activateRequested(string path, bool isDir)
        signal contextRequested(string path, bool isDir, real x, real y)
        signal selectionChanged()
        signal dragOutRequested(var paths, string mode)

        property bool ready: false

        /// Deeper columns own a model; the first column shows the tab's own
        /// listing so the two views stay in sync.
        DirectoryListModel {
            id: ownModel
            Component.onCompleted: {
                pane.ready = true
                if (pane.depth > 0) {
                    pane.applyPreferences()
                    ownModel.load(pane.path)
                }
            }
            Component.onDestruction: {
                if (pane.depth > 0)
                    ownModel.dispose()
            }
        }

        readonly property DirectoryListModel listing: pane.depth === 0 && pane.tab !== null
            ? pane.tab.listing : ownModel

        readonly property string title: root.nameOf(pane.depth === 0 && pane.tab !== null
            ? pane.tab.listing.path : pane.path)
        readonly property bool isArchiveHeader: root.isArchiveRoot(
            pane.depth === 0 && pane.tab !== null ? pane.tab.listing.path : pane.path)
        readonly property bool empty: pane.listing.finished && pane.listing.loaded === 0

        function isArchiveDrillable(filePath: string, isDir: bool): bool {
            return !isDir && !pane.listing.remote && filePath !== ""
                && Workspace.isBrowsableArchive(filePath)
        }

        function drillTarget(filePath: string, isDir: bool): string {
            return isDir ? filePath : "archive:" + filePath + "!"
        }
        readonly property bool emptyFiltered: pane.empty && pane.listing.entryFiltersActive
        readonly property bool emptyError: pane.empty && pane.listing.status !== ""
            && !/^\d+ items?$/.test(pane.listing.status)

        function applyPreferences(): void {
            if (pane.depth === 0)
                return
            listing.setOrder(ExplorerPrefs.sortKey, ExplorerPrefs.sortOrder,
                             ExplorerPrefs.folderOrder)
            listing.setGroup(ExplorerPrefs.groupKey, ExplorerPrefs.groupDate)
            listing.setFilters(ExplorerPrefs.showHiddenFiles, ExplorerPrefs.kindFilter,
                               ExplorerPrefs.modifiedFilter, ExplorerPrefs.sizeFilter,
                               ExplorerPrefs.nameFilter)
        }

        function takeFocus(): void {
            root.activePaneIndex = pane.depth
            list.forceActiveFocus()
        }

        function currentIndex(): int {
            return list.currentIndex
        }

        function dropDirectoryAt(localX: real, localY: real): string {
            const listY = localY - list.y
            if (listY < 0)
                return pane.listing.path
            const idx = list.indexAt(localX, list.contentY + listY)
            if (idx >= 0 && pane.listing.isDirectoryAt(idx))
                return pane.listing.pathAt(idx)
            return pane.listing.path
        }

        function dropPathAt(localX: real, localY: real): string {
            const listY = localY - list.y
            if (listY < 0)
                return ""
            const idx = list.indexAt(localX, list.contentY + listY)
            return idx >= 0 ? pane.listing.pathAt(idx) : ""
        }

        function currentPath(): string {
            return list.currentIndex >= 0 ? pane.listing.pathAt(list.currentIndex) : ""
        }

        /// Arrow keys follow the same rule as the detail list: move the cursor,
        /// select with it, Shift extends from the click anchor and Ctrl moves
        /// without changing the selection.
        function moveCursor(event: var): bool {
            if (pane.listing.loaded <= 0)
                return false
            let step = 0
            switch (event.key) {
            case Qt.Key_Up: step = -1; break
            case Qt.Key_Down: step = 1; break
            case Qt.Key_PageUp:
                step = -Math.max(1, Math.floor(list.height / pane.rowHeight) - 1)
                break
            case Qt.Key_PageDown:
                step = Math.max(1, Math.floor(list.height / pane.rowHeight) - 1)
                break
            case Qt.Key_Home:
                return pane.selectCursor(0, event.modifiers)
            case Qt.Key_End:
                return pane.selectCursor(pane.listing.loaded - 1, event.modifiers)
            default:
                return false
            }
            const from = list.currentIndex
            const target = from < 0
                ? (step > 0 ? 0 : -1)
                : Math.max(0, Math.min(pane.listing.loaded - 1, from + step))
            return target >= 0 && pane.selectCursor(target, event.modifiers)
        }

        function selectCursor(target: int, modifiers: int): bool {
            const path = pane.listing.pathAt(target)
            if (path === "")
                return false
            list.currentIndex = target
            list.positionViewAtIndex(target, ListView.Contain)
            const ctrl = (modifiers & Qt.ControlModifier) !== 0
            const shift = (modifiers & Qt.ShiftModifier) !== 0
            if (shift && pane.tab !== null && pane.tab.selectionAnchor !== "") {
                const anchor = pane.listing.indexOfPath(pane.tab.selectionAnchor)
                if (anchor >= 0) {
                    pane.listing.selectRange(Math.min(anchor, target),
                                             Math.max(anchor, target))
                    pane.selectionChanged()
                    return true
                }
            }
            if (!ctrl) {
                pane.listing.selectOnly(target)
                if (pane.tab !== null)
                    pane.tab.selectionAnchor = path
                pane.selectionChanged()
            }
            return true
        }

        onPathChanged: {
            if (depth > 0 && ready && path !== "")
                ownModel.load(path)
        }

        /// A selection can also change from the keyboard or the shell, which
        /// goes straight to the model; the count the trail shows has to follow
        /// that as well as the clicks this pane handles itself.
        Connections {
            target: pane.listing
            function onSelectedCountChanged() {
                root.selectionRevision += 1
            }
        }

        Connections {
            target: ExplorerPrefs
            function onSortKeyChanged() { pane.applyPreferences() }
            function onSortOrderChanged() { pane.applyPreferences() }
            function onFolderOrderChanged() { pane.applyPreferences() }
            function onShowHiddenFilesChanged() { pane.applyPreferences() }
            function onKindFilterChanged() { pane.applyPreferences() }
            function onModifiedFilterChanged() { pane.applyPreferences() }
            function onSizeFilterChanged() { pane.applyPreferences() }
            function onNameFilterChanged() { pane.applyPreferences() }
        }

        /// The drag takes the whole trail's selection, not just this column's:
        /// a Ctrl-click in another column is part of the same gesture.
        function selectedPathList(): list<string> {
            return root.selectedPathList()
        }

        function handleClick(index: int, ctrl: bool, shift: bool): void {
            if (tab === null)
                return
            root.activePaneIndex = pane.depth
            list.forceActiveFocus()
            list.currentIndex = index
            const value = listing.pathAt(index)
            if (value === "")
                return

            if (shift && tab.selectionAnchor !== "") {
                const anchor = listing.indexOfPath(tab.selectionAnchor)
                if (anchor >= 0) {
                    // One call: the model sets the flags for the range and
                    // repaints only the rows that moved.
                    listing.selectRange(Math.min(anchor, index), Math.max(anchor, index))
                    pane.selectionChanged()
                    return
                }
            }

            if (ctrl)
                listing.toggleAt(index)
            else
                listing.selectOnly(index)
            tab.selectionAnchor = value
            pane.selectionChanged()
        }

        function prepareInlineRename(targetPath: string): bool {
            const index = pane.listing.indexOfPath(targetPath)
            if (index < 0)
                return false
            list.forceActiveFocus()
            list.currentIndex = index
            list.positionViewAtIndex(index, ListView.Contain)
            pane.listing.selectOnly(index)
            if (pane.tab !== null)
                pane.tab.selectionAnchor = targetPath
            pane.selectionChanged()
            return true
        }

        Timer {
            id: typeAheadTimer
            interval: 800
            repeat: false
            onTriggered: pane.typeAheadBuffer = ""
        }

        /// The same prefix match the detail list uses: one letter cycles from
        /// the row after the cursor, a longer buffer refines from the cursor.
        function typeAhead(text: string): void {
            if (text.length !== 1)
                return
            pane.typeAheadBuffer += text
            typeAheadTimer.restart()

            const count = listing.loaded
            if (count <= 0)
                return
            const needle = pane.typeAheadBuffer.toLowerCase()
            const current = list.currentIndex
            const start = current < 0 ? 0 : needle.length === 1 ? current + 1 : current
            // The scan and the folding run in Rust, so a miss costs one call
            // instead of one per row.
            const index = listing.indexOfNamePrefix(needle, start)
            if (index < 0)
                return
            pane.handleClick(index, false, false)
            list.positionViewAtIndex(index, ListView.Contain)
        }

        Rectangle {
            anchors.fill: parent
            color: Theme.content
        }

        Rectangle {
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.bottom: parent.bottom
            width: Theme.ruleWidth(pane.dpr)
            color: Theme.hairline
        }

        Item {
            id: headerBar

            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            height: root.headerHeight

            /// The active column lifts onto surfaceContainerLow and wears a
            /// primary rule, the same "this is where the keyboard is" idea as
            /// the navigation drawer's active indicator.
            Rectangle {
                anchors.fill: parent
                color: pane.activePane ? Theme.surfaceContainerLow : "transparent"
                Accessible.ignored: true

                Behavior on color {
                    enabled: Theme.motion
                    ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                }
            }

            Row {
                anchors.left: parent.left
                anchors.leftMargin: 10
                anchors.right: parent.right
                anchors.rightMargin: 10
                anchors.verticalCenter: parent.verticalCenter
                spacing: 7

                Glyph {
                    width: 14
                    height: 14
                    dpr: pane.dpr
                    kind: pane.isArchiveHeader ? "archive" : "folder"
                    tint: pane.activePane ? Theme.accent : Theme.inkSecondary
                }

                Text {
                    width: Math.max(0, parent.width - 21)
                    text: pane.title
                    color: pane.activePane ? Theme.ink : Theme.inkSecondary
                    font.pixelSize: Theme.typeCaption
                    font.weight: pane.activePane ? Theme.weightStrong : Font.Normal
                    textFormat: Text.PlainText
                    elide: Text.ElideRight
                }
            }

            Rectangle {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                height: pane.activePane ? 2 : Theme.ruleWidth(pane.dpr)
                radius: pane.activePane ? 1 : 0
                color: pane.activePane ? Theme.accent : Theme.hairline
                Accessible.ignored: true

                Behavior on color {
                    enabled: Theme.motion
                    ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                }
            }
        }

        M3Progress {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            height: 8
            indeterminate: true
            visible: pane.depth > 0 && !pane.listing.finished
            z: 12
            Accessible.ignored: true
        }

        ListView {
            id: list
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: headerBar.bottom
            anchors.bottom: parent.bottom
            bottomMargin: root.floatingBarActive ? Theme.floatingBarClearance : 0
            model: pane.listing
            clip: true
            reuseItems: true
            cacheBuffer: 1200
            boundsBehavior: Flickable.StopAtBounds
            currentIndex: -1
            focus: true
            activeFocusOnTab: true

            onActiveFocusChanged: {
                if (activeFocus)
                    root.activePaneIndex = pane.depth
            }

            Keys.onPressed: function (event) {
                if (root.renamePath !== "")
                    return
                pane.keyboardCursor = true
                if ((event.modifiers & (Qt.AltModifier | Qt.MetaModifier)) !== 0)
                    return
                switch (event.key) {
                case Qt.Key_Up:
                case Qt.Key_Down:
                case Qt.Key_PageUp:
                case Qt.Key_PageDown:
                case Qt.Key_Home:
                case Qt.Key_End:
                    event.accepted = pane.moveCursor(event)
                    return
                case Qt.Key_Right: {
                    const path = list.currentIndex >= 0
                        ? pane.listing.pathAt(list.currentIndex) : ""
                    const isDir = list.currentIndex >= 0
                        && pane.listing.isDirectoryAt(list.currentIndex)
                    if (path !== "" && (isDir || pane.isArchiveDrillable(path, isDir))) {
                        pane.drillRequested(pane.drillTarget(path, isDir), pane.depth)
                        event.accepted = true
                    }
                    return
                }
                case Qt.Key_Left:
                    if (pane.depth > 0) {
                        pane.popRequested(pane.depth)
                        event.accepted = true
                    } else if (/^archive:/i.test(String(pane.listing.path))) {
                        root.upRequested()
                        event.accepted = true
                    }
                    return
                case Qt.Key_Return:
                case Qt.Key_Enter:
                    if (list.currentIndex >= 0) {
                        const path = pane.listing.pathAt(list.currentIndex)
                        if (path !== "") {
                            pane.activateRequested(path,
                                pane.listing.isDirectoryAt(list.currentIndex))
                            event.accepted = true
                        }
                    }
                    return
                case Qt.Key_Backspace:
                    if (pane.depth > 0) {
                        pane.popRequested(pane.depth)
                        event.accepted = true
                        return
                    }
                    break
                }

                // Printable keys are type-ahead within this column; every
                // other command uses the shared catalogue, so Delete, cut,
                // copy, paste, preview, refresh and type-ahead all mean the
                // same thing here as in the detail list.
                const typing = event.text.length === 1 && event.text !== " "
                    && event.text !== "/"
                    && ExplorerPrefs.typingAction !== "filter"
                    && event.key < Qt.Key_Delete
                    && (event.modifiers & (Qt.ControlModifier | Qt.AltModifier
                                           | Qt.MetaModifier)) === 0
                if (typing) {
                    pane.typeAhead(event.text)
                    event.accepted = true
                } else if (root.keyHandler !== null
                           && root.keyHandler(event)) {
                    event.accepted = true
                }
            }

            delegate: ListRow {
                id: row

                required property int index
                required property string fileName
                required property string filePath
                required property bool isDir
                required property bool hidden
                required property string category
                required property string extension
                required property string thumbnailSource

                width: list.width
                rowHeight: pane.rowHeight
                contentInset: 14

                required property bool selected
                readonly property bool archiveDrillable: pane.isArchiveDrillable(row.filePath, row.isDir)
                readonly property bool expanded: pane.activeChildPath !== ""
                    && (pane.activeChildPath === row.filePath
                        || pane.activeChildPath === "archive:" + row.filePath + "!")
                readonly property bool current: list.currentIndex === row.index
                readonly property bool editing: root.renamePath !== ""
                    && row.filePath === root.renamePath
                readonly property bool cursorActive: list.activeFocus
                    && pane.keyboardCursor && row.current
                readonly property bool showThumbnail: ExplorerPrefs.rowThumbnails
                    && row.thumbnailSource !== ""

                title: row.editing ? "" : row.fileName
                titleColor: row.hidden ? Theme.inkTertiary : Theme.ink
                isSelected: row.selected
                highlighted: row.expanded
                dropTarget: root.dropTargetPath !== "" && row.isDir
                    && root.dropTargetPath === row.filePath
                keyboardCursor: row.cursorActive
                isCurrent: row.current
                showFocusRail: false
                iconCategory: row.isDir ? "folder" : row.category
                iconEdge: 16
                iconOpacity: pane.dimmed ? 0.7 : 1
                dpr: pane.dpr
                showLeading: row.showThumbnail
                accessibleName: row.fileName
                accessibleDescription: row.isDir ? qsTr("文件夹") : qsTr("文件")
                Accessible.expandable: row.isDir
                Accessible.expanded: row.expanded

                leading: Image {
                    width: 20
                    height: Theme.controlXs
                    visible: row.showThumbnail
                    source: row.showThumbnail ? row.thumbnailSource : ""
                    sourceSize.width: Math.round(40 * pane.dpr)
                    sourceSize.height: Math.round(40 * pane.dpr)
                    fillMode: Image.PreserveAspectFit
                    asynchronous: true
                    smooth: true
                    opacity: pane.dimmed ? 0.7 : 1
                    Accessible.ignored: true
                }

                trailing: Glyph {
                    width: 12
                    height: 12
                    visible: row.isDir || row.archiveDrillable
                    kind: "chevron"
                    dpr: pane.dpr
                    tint: Theme.inkTertiary
                    opacity: pane.dimmed ? 0.7 : 1
                }

                Loader {
                    active: root.dropBlockedPath !== "" && root.dropBlockedPath === row.filePath
                    anchors.fill: parent
                    anchors.leftMargin: 6
                    anchors.rightMargin: 6
                    anchors.topMargin: 1
                    anchors.bottomMargin: 1
                    z: 4
                    sourceComponent: Component {
                        DashedFrame {
                            anchors.fill: parent
                            radius: Theme.radiusSm
                            stroke: Theme.danger
                        }
                    }
                }

                ListView.onPooled: {
                    if (pane.dragIndex === row.index)
                        pane.resetDrag()
                }
                ListView.onReused: {
                    if (pane.dragIndex === row.index)
                        pane.resetDrag()
                }

                onPressed: function (mouse) {
                    pane.keyboardCursor = false
                    if (mouse.button === Qt.LeftButton)
                        pane.prepareDrag(row.index, row.filePath, row.selected, mouse)
                }
                onMoved: function (mouse) {
                    pane.continueDrag(mouse)
                }
                onReleased: pane.dragArmed = false
                onCanceled: pane.dragArmed = false
                onClicked: function (mouse) {
                    if (mouse.button === Qt.LeftButton && pane.suppressClick) {
                        pane.suppressClick = false
                        return
                    }
                    if (mouse.button === Qt.RightButton) {
                        if (!row.selected)
                            pane.handleClick(row.index, false, false)
                        const point = row.mapToItem(null, mouse.x, mouse.y)
                        pane.contextRequested(row.filePath, row.isDir, point.x, point.y)
                        return
                    }
                    const ctrl = (mouse.modifiers & Qt.ControlModifier) !== 0
                    const shift = (mouse.modifiers & Qt.ShiftModifier) !== 0
                    const now = Date.now()
                    const slow = !ExplorerPrefs.singleClickOpen && !ctrl && !shift
                        && !row.isDir && row.filePath !== ""
                        && row.filePath === pane.lastClickPath
                        && pane.listing.selectedCount === 1
                        && now - pane.lastClickTime > 500 && now - pane.lastClickTime < 1600
                    pane.lastClickPath = row.filePath
                    pane.lastClickTime = now
                    if (slow) {
                        root.inlineRenameRequested(row.filePath)
                        return
                    }
                    pane.handleClick(row.index, ctrl, shift)
                    if (!ctrl && !shift) {
                        if (row.isDir || row.archiveDrillable)
                            pane.drillRequested(pane.drillTarget(row.filePath, row.isDir), pane.depth)
                        else if (ExplorerPrefs.singleClickOpen)
                            pane.activateRequested(row.filePath, row.isDir)
                    }
                }
                onDoubleClicked: function (mouse) {
                    if (mouse.button === Qt.LeftButton
                            && (!ExplorerPrefs.singleClickOpen || row.isDir || row.archiveDrillable)) {
                        pane.lastClickPath = ""
                        pane.lastClickTime = 0
                        pane.activateRequested(row.filePath, row.isDir)
                    }
                }
                onActivated: pane.activateRequested(row.filePath, row.isDir)
            }
        }

        Loader {
            id: columnRenameOverlay
            x: 38
            y: headerBar.height + (list.currentItem !== null ? list.currentItem.y - list.contentY : 0)
            width: Math.max(0, pane.width - x - 8)
            height: pane.rowHeight
            z: 10
            active: root.renamePath !== ""
                && pane.listing.indexOfPath(root.renamePath) >= 0
                && list.currentItem !== null
                && pane.listing.pathAt(list.currentIndex) === root.renamePath
            visible: active

            sourceComponent: Item {
                id: columnRenameBox
                anchors.fill: parent

                function openField(): void {
                    if (root.renamePath === "")
                        return
                    const fileName = root.renameOriginalName
                    colRenameInput.text = fileName
                    root.renameDraftEdited(fileName)
                    const shown = ExplorerPrefs.showExtensions
                        && root.renameExtension !== "" && !root.renameIsDir
                    const stemLength = shown
                        ? fileName.length - root.renameExtension.length - 1
                        : fileName.length
                    colRenameInput.forceActiveFocus()
                    colRenameInput.select(0, Math.max(1, stemLength))
                }

                Component.onCompleted: Qt.callLater(columnRenameBox.openField)

                Connections {
                    target: root
                    function onRenamePathChanged(): void {
                        if (root.renamePath !== "")
                            Qt.callLater(columnRenameBox.openField)
                    }
                }

                Rectangle {
                    id: colRenameWell
                    anchors.left: parent.left
                    anchors.right: parent.right
                    height: Theme.controlSm
                    anchors.verticalCenter: parent.verticalCenter
                    radius: Theme.radiusSm
                    color: Theme.field
                    border.width: 2
                    border.color: root.renameError !== "" ? Theme.danger : Theme.accent

                    TextInput {
                        id: colRenameInput
                        anchors.fill: parent
                        anchors.leftMargin: 5
                        anchors.rightMargin: 5
                        verticalAlignment: TextInput.AlignVCenter
                        color: Theme.ink
                        selectionColor: Theme.accent
                        selectedTextColor: Theme.inkOnAccent
                        font.family: Theme.uiFamily
                        font.pixelSize: Theme.typeBody
                        selectByMouse: true
                        clip: true
                        text: ""

                        Accessible.role: Accessible.EditableText
                        Accessible.name: qsTr("重命名 %1").arg(root.renameOriginalName)

                        onTextEdited: root.renameDraftEdited(text)
                        onAccepted: root.renameCommitRequested()
                        onActiveFocusChanged: {
                            if (!activeFocus && root.renamePath !== "")
                                root.renameCommitRequested()
                        }

                        Keys.onEscapePressed: root.renameCancelRequested()
                        Keys.onReturnPressed: root.renameCommitRequested()
                        Keys.onEnterPressed: root.renameCommitRequested()
                    }
                }

                Rectangle {
                    visible: root.renameError !== ""
                    anchors.top: colRenameWell.bottom
                    anchors.topMargin: 2
                    anchors.left: parent.left
                    anchors.right: parent.right
                    height: colRenameErrorText.implicitHeight + 4
                    radius: Theme.radiusSm
                    color: Theme.raised
                    border.width: 1
                    border.color: Theme.danger
                    z: 12

                    Text {
                        id: colRenameErrorText
                        anchors.centerIn: parent
                        width: Math.max(0, parent.width - 10)
                        text: root.renameError
                        color: Theme.danger
                        font.pixelSize: Theme.typeMicro
                        textFormat: Text.PlainText
                        elide: Text.ElideRight
                        Accessible.role: Accessible.StaticText
                        Accessible.name: text
                    }
                }
            }
        }

        /// Every column scrolls on its own, so every column carries its own
        /// bar; the last column's is the one a reader usually reaches.
        ScrollBar {
            target: list
            anchors.right: parent.right
            anchors.rightMargin: 2
            anchors.top: headerBar.bottom
            anchors.bottom: parent.bottom
        }

        /// Only deeper columns show this: the first column's empty state is
        /// the shell's full-size one with its new-folder and paste actions.
        Column {
            anchors.centerIn: parent
            anchors.verticalCenterOffset: root.headerHeight / 2
            width: Math.min(parent.width - 32, 200)
            spacing: 6
            visible: pane.depth > 0 && pane.empty

            Glyph {
                anchors.horizontalCenter: parent.horizontalCenter
                width: 28
                height: Theme.controlMd
                kind: pane.emptyError ? "file" : "folder"
                tint: Theme.inkSecondary
            }

            Text {
                width: parent.width
                text: pane.emptyError ? qsTr("无法打开此文件夹")
                    : pane.emptyFiltered ? qsTr("没有匹配项")
                    : qsTr("这个文件夹是空的")
                color: Theme.ink
                font.pixelSize: Theme.typeBody
                horizontalAlignment: Text.AlignHCenter
                textFormat: Text.PlainText
                wrapMode: Text.Wrap
            }

            Text {
                width: parent.width
                visible: pane.emptyError
                text: pane.emptyError ? Localize.message(pane.listing.status) : ""
                color: Theme.inkTertiary
                font.pixelSize: Theme.typeCaption
                horizontalAlignment: Text.AlignHCenter
                textFormat: Text.PlainText
                wrapMode: Text.Wrap
                maximumLineCount: 3
                elide: Text.ElideRight
            }
        }
    }
}
