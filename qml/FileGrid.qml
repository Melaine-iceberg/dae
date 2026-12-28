pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Effects
import dae 1.0

// The grid is the same listing with its rows laid out as tiles.
//
// It used to be a field of cards: a plate per file, a well for the glyph and a
// second line of metadata. The card carried no information the name did not,
// and forty of them read as forty buttons. A tile is now a glyph and a name on
// the canvas, the way an instrument's channel strip is a label rather than a
// box; selection supplies the only plate.
//
// QML has no CSS `auto-fill`, so the column count is computed from the pane
// width: `floor((width - 32 + 12) / (100 + 12))`, then the remainder is split
// evenly. A resize therefore changes the column count instead of stretching
// five fixed columns.
Item {
    id: root

    property var tab: null
    property DirectoryListModel model: null
    /// True while a floating contextual selection bar hovers over the bottom
    /// of the listing; the grid adds matching scroll clearance below its last row.
    property bool floatingBarActive: false
    property real dpr: Screen.devicePixelRatio
    property string dropTargetPath: ""
    /// §6.2: the tile a refused drag is over, or -1. The listing owns the
    /// verdict; the grid only marks the tile.
    property int dropBlockedIndex: -1
    /// True while this grid is the visible presentation. Prewarming creates
    /// the hidden surface with the model bound; thumbnails and tooltips must
    /// stay dormant until it is actually shown.
    property bool active: true
    property var keyHandler: null
    /// Inline rename state owned by `FileList` so list, grid and column views
    /// share one validation/commit flow.
    property string renamePath: ""
    property string renameOriginalName: ""
    property string renameExtension: ""
    property bool renameIsDir: false
    property string renameError: ""
    property string lastClickPath: ""
    property double lastClickTime: 0
    /// True while a key press owns the cursor. The focus ring is drawn only
    /// for keyboard movement, never for a click.
    property bool keyboardCursor: false

    property bool dragArmed: false
    property bool dragStarted: false
    property int dragIndex: -1
    property real dragStartX: 0
    property real dragStartY: 0
    property list<string> dragPaths: []
    readonly property list<string> emptyList: []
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

    /// §6.2: one zoom step. Every zoom input — the wheel with Ctrl, a pinch,
    /// the chords and the ± buttons beside the scroll field — ends in this
    /// preference, so the four can never disagree about the size.
    function zoomBy(delta: int): void {
        const base = root.iconSizeValue
        const next = Math.max(24, Math.min(96, base + delta))
        if (next === base)
            return
        ExplorerPrefs.setNumber("iconSize", next)
    }

    function dragOutMode(modifiers: int): string {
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
        if (root.model === null || root.model.remote)
            return
        if (!selected && (mouse.modifiers
                          & (Qt.ControlModifier | Qt.ShiftModifier)) === 0)
            root.handleClick(index, false, false)
        dragPaths = selected ? root.selectedPathList() : [filePath]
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
        // Snapshot the live `list<string>` before resetting it: assigning `[]`
        // to the property also empties an alias, which made every tile drag
        // hand an empty path list to the native drag.
        const paths = dragPaths.slice(0)
        dragPaths = []
        if (paths.length > 0)
            root.dragOutRequested(paths, root.dragOutMode(mouse.modifiers))
    }

    signal activateRequested(string path, bool isDir)
    signal contextRequested(string path, bool isDir, real x, real y)
    signal emptyContextRequested(real x, real y)
    signal selectionChanged()
    signal dragOutRequested(var paths, string mode)
    signal inlineRenameRequested(string path)
    signal renameDraftEdited(string text)
    signal renameCommitRequested()
    signal renameCancelRequested()

    readonly property int padding: 16
    readonly property int gapX: 12
    readonly property int gapY: 12
    /// A pinch rides this while it is active and writes the preference only on
    /// release: a preference write is a document write, and a pinch reports
    /// every frame. -1 means "follow the preference".
    property int liveIconSize: -1
    readonly property int iconSizeValue: liveIconSize >= 0
        ? liveIconSize : ExplorerPrefs.iconSize
    /// Icon size is a real view control, not a stored preference without a
    /// consumer. The 24–96 setting maps to 48–192 dp thumbnails; cells leave
    /// room for a two-line name and expand into the available width.
    readonly property int requestedThumb: Math.max(48,
        Math.min(192, Math.round(root.iconSizeValue * 2)))
    /// A tile is at least 104 dp wide whatever the icon size: below that a
    /// source file's name breaks mid-token ("UpdateDialog.q / ml") and every
    /// label in the grid reads as a fragment.
    readonly property int minCellWidth: Math.max(requestedThumb + 24, 104)
    readonly property int thumbWidth: Math.max(48,
        Math.min(Math.max(48, tileWidth - 8), requestedThumb))
    readonly property bool portraitThumbs: ExplorerPrefs.gridThumb !== "square"
    readonly property int thumbHeight: portraitThumbs
        ? Math.round(thumbWidth * 4 / 3) : thumbWidth
    /// 8 dp above the thumbnail, the thumbnail, 8 dp, two name lines and one
    /// figure line. The cell owns all of it so a two-line name cannot paint
    /// into the row below. §B3: the air around the thumbnail is what the
    /// density preference scales.
    readonly property int tilePadding: Math.round(Theme.space100 * Theme.densityScale)
    readonly property int tileHeight: thumbHeight + tilePadding * 2
        + Math.ceil(Theme.typeRow * Theme.leadingTight * 2)
        + Math.ceil(Theme.typeMicro * Theme.leadingBody) + 2

    readonly property int columns: {
        const available = Math.max(0, width - padding * 2)
        return Math.max(1, Math.floor((available + gapX) / (minCellWidth + gapX)))
    }
    readonly property real tileWidth: {
        const available = Math.max(0, width - padding * 2 - gapX * columns)
        return Math.max(72, available / Math.max(1, columns))
    }
    /// The tiles `GridView` actually fits per row. Every cell carries its own
    /// trailing gap, so the width reserved above has to account for `columns`
    /// gaps, not `columns - 1`; otherwise the row loses a whole column to the
    /// leftover. A marquee addresses rows by this number, not by `columns`,
    /// or a band selects the row below the one under the pointer.
    readonly property int flowColumns: Math.max(1, Math.floor(
        Math.max(0, width - padding * 2) / (tileWidth + gapX)))
    /// Theme lookups inside a per-tile binding are late-bound (the Theme
    /// singleton is not AOT compiled); reading them once at grid scope keeps
    /// the picture identical while shortening every delegate's setup.
    readonly property color inkColor: Theme.ink
    readonly property color inkTertiaryColor: Theme.inkTertiary
    readonly property color selectionColor: Theme.selection
    readonly property color selectionInkColor: Theme.selectionInk
    readonly property color hoverColor: Theme.hover
    readonly property color accentColor: Theme.accent
    readonly property color accentSoftColor: Theme.accentSoft
    readonly property color cardSurfaceColor: Theme.surfaceContainerLow
    readonly property color cardInsetColor: Theme.inset
    readonly property color cardOutlineColor: Theme.outlineVariant
    readonly property real cardRadius: Theme.radiusLg
    readonly property real cardInsetRadius: Theme.radiusMd
    readonly property int cardBorderWidth: Theme.edgeWidth
    readonly property real nameFontSize: Theme.typeRow
    readonly property real sizeFontSize: Theme.typeMicro
    readonly property real tightLeading: Theme.leadingTight
    readonly property string uiFamily: Theme.uiFamily
    readonly property real strongWeight: Theme.weightStrong
    readonly property int nameBoxHeight: Math.ceil(Theme.typeRow * Theme.leadingTight * 2)

    /// Only tiles near the viewport ask the image provider for a thumbnail.
    /// `GridView`'s `cacheBuffer` keeps delegates warm for reuse, but an
    /// `Image` inside an off-screen buffer tile still decodes its source
    /// eagerly: opening a photo folder decoded every buffered row (155 tiles
    /// for ~30 visible) before the user scrolled at all. One prefetched row
    /// keeps the next row ready while scrolling without paying for the rest
    /// of the buffer. `updateThumbWindow()` is called from the grid's scroll
    /// and layout handlers so the per-tile binding only re-evaluates when the
    /// window crosses a row boundary.
    readonly property int thumbPrefetchRows: 1
    property int thumbFirstIndex: 0
    property int thumbLastIndex: -1

    onActiveChanged: {
        if (active) {
            updateThumbWindow()
        } else {
            tileToolTip.hide()
            thumbFirstIndex = 0
            thumbLastIndex = -1
        }
    }

    function updateThumbWindow(): void {
        const cellH = Math.max(1, grid.cellHeight)
        const firstRow = Math.max(0, Math.floor(
            (grid.contentY - thumbPrefetchRows * cellH) / cellH))
        const lastRow = Math.floor(
            (grid.contentY + grid.height + thumbPrefetchRows * cellH) / cellH)
        const first = firstRow * flowColumns
        const last = (lastRow + 1) * flowColumns - 1
        if (first !== thumbFirstIndex)
            thumbFirstIndex = first
        if (last !== thumbLastIndex)
            thumbLastIndex = last
    }

    /// Grid tiles draw their family glyph with the shared `fileglyph://`
    /// provider directly instead of instantiating the full `FileIcon`
    /// component (which adds a Loader, an inline Component, and per-tile JS
    /// colour/known-folder bindings). The URLs depend only on the category and
    /// the grid's geometry, so they are built once per category here.
    readonly property int glyphEdge: Math.max(32,
        Math.min(56, Math.round(root.thumbWidth * 0.7)))
    readonly property int glyphPixelEdge: Math.max(12, Math.ceil(glyphEdge * dpr))
    readonly property int glyphMarkSize: Math.round(glyphEdge * 0.45)
    readonly property int glyphMarkPixelEdge: Math.max(8,
        Math.ceil(glyphMarkSize * dpr))
    property var glyphUrlCache: ({})
    property var glyphMarkUrlCache: ({})

    function fileGlyphUrl(category: string): string {
        const key = String(category) + "|" + glyphPixelEdge + "|" + Theme.dark
        let url = glyphUrlCache[key]
        if (url === undefined) {
            url = "image://fileglyph/" + String(category)
                + "?size=" + glyphPixelEdge
                + "&ink=" + colorHex(Theme.inkTertiary)
                + "&fc=" + colorHex(Theme.fileColor(category))
            glyphUrlCache[key] = url
        }
        return url
    }

    function knownFolderMarkUrl(kind: string): string {
        const key = String(kind) + "|" + glyphMarkPixelEdge + "|"
            + glyphMarkSize + "|" + Theme.dark
        let url = glyphMarkUrlCache[key]
        if (url === undefined) {
            url = "image://glyph/" + String(kind)
                + "?size=" + glyphMarkPixelEdge
                + "&dp=" + Math.max(8, glyphMarkSize)
                + "&ink=" + colorInk(Theme.fileColor("folder"))
                + "&wash=0.00"
            glyphMarkUrlCache[key] = url
        }
        return url
    }

    function colorHex(color: color): string {
        const value = color.toString()
        return value.substring(value.length - 6)
    }

    function colorInk(color: color): string {
        return color.toString().substring(1)
    }

    /// The sidebar mark for a well-known directory, matching FileIcon's rule.
    function knownFolderFor(path: string): string {
        let end = path.length
        while (end > 0 && (path.charCodeAt(end - 1) === 47
                           || path.charCodeAt(end - 1) === 92))
            end -= 1
        if (end === 0)
            return ""
        const clean = path.substring(0, end)
        const sep = Math.max(clean.lastIndexOf("/"), clean.lastIndexOf("\\"))
        const base = clean.substring(sep + 1).toLowerCase()
        let home = String(Workspace.homeDirectory || "")
        let homeEnd = home.length
        while (homeEnd > 0 && (home.charCodeAt(homeEnd - 1) === 47
                               || home.charCodeAt(homeEnd - 1) === 92))
            homeEnd -= 1
        home = home.substring(0, homeEnd).toLowerCase()
        if (home !== "" && clean.toLowerCase() === home)
            return "home"
        switch (base) {
        case "downloads": case "下载": return "downloads"
        case "documents": case "文档": case "我的文档": return "documents"
        case "pictures": case "图片": case "我的图片": return "pictures"
        case "music": case "音乐": case "我的音乐": return "music"
        case "videos": case "视频": case "我的视频": return "videos"
        case "desktop": case "桌面": return "desktop"
        default: return ""
        }
    }

    Component {
        id: thumbCardComponent
        Rectangle {
            id: thumbCard
            anchors.fill: parent
            radius: root.cardRadius
            color: root.cardSurfaceColor
            border.width: root.cardBorderWidth
            border.color: root.cardOutlineColor
            Accessible.ignored: true
            // qmllint disable missing-property
            property string ownerSource: parent ? parent.thumbSource : ""
            property var ownerCell: parent ? parent.thumbCell : null
            // qmllint enable missing-property

            Rectangle {
                id: thumbFrame
                anchors.fill: parent
                anchors.margins: 4
                radius: root.cardInsetRadius
                color: root.cardInsetColor
                Accessible.ignored: true

                Rectangle {
                    id: thumbMask
                    anchors.fill: parent
                    radius: root.cardInsetRadius
                    color: "#ffffff"
                    layer.enabled: root.cardInsetRadius > 0
                        && thumbImage.status === Image.Ready
                    visible: false
                    Accessible.ignored: true
                }

                Image {
                    id: thumbImage
                    anchors.fill: parent
                    source: thumbCard.ownerSource
                    // `PreserveAspectCrop` scales the short edge up to fill the
                    // square/4:3 tile. Request ~1.85x long-edge headroom so
                    // 16:9 / 1.84:1 videos and photos stay >= 1:1 after cropping
                    // instead of upscaling 256x139 to 471x256.
                    sourceSize.width: Math.min(768,
                        Math.round(Math.max(root.thumbWidth, root.thumbHeight) * root.dpr * 1.85))
                    sourceSize.height: Math.min(768,
                        Math.round(Math.max(root.thumbWidth, root.thumbHeight) * root.dpr * 1.85))
                    fillMode: Image.PreserveAspectCrop
                    asynchronous: true
                    smooth: true
                    cache: true
                    layer.enabled: root.cardInsetRadius > 0
                        && thumbImage.status === Image.Ready
                    layer.effect: MultiEffect {
                        maskEnabled: true
                        maskSource: thumbMask
                        maskThresholdMin: 0.5
                        maskSpreadAtMin: 0.08
                        autoPaddingEnabled: false
                    }
                    Accessible.ignored: true
                    onStatusChanged: if (thumbCard.ownerCell !== null)
                        thumbCard.ownerCell.thumbReady = (status === Image.Ready)
                }
            }
        }
    }

    Component {
        id: selectionCheckComponent
        Item {
            id: checkRoot
            anchors.fill: parent
            // qmllint disable missing-property
            readonly property bool isSelected: parent ? parent.tileSelected : false
            readonly property int tileIndex: parent ? parent.tileIndex : -1
            // qmllint enable missing-property

            Accessible.role: Accessible.CheckBox
            Accessible.name: checkRoot.isSelected ? qsTr("取消选择") : qsTr("选择此项")
            Accessible.checked: checkRoot.isSelected
            Accessible.onPressAction: if (checkRoot.tileIndex >= 0)
                root.handleClick(checkRoot.tileIndex, true, false)

            Rectangle {
                anchors.fill: parent
                radius: width / 2
                color: checkRoot.isSelected ? root.accentColor
                    : (checkMouse.containsMouse ? Theme.surfaceContainerHigh
                        : Qt.rgba(Theme.surfaceContainerHigh.r,
                                  Theme.surfaceContainerHigh.g,
                                  Theme.surfaceContainerHigh.b, 0.88))
                border.width: checkRoot.isSelected ? 2 : 1.5
                border.color: checkRoot.isSelected ? root.selectionColor
                    : (checkMouse.containsMouse ? root.accentColor : Theme.outline)

                Behavior on color {
                    enabled: Theme.motion
                    ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                }

                Glyph {
                    anchors.centerIn: parent
                    visible: checkRoot.isSelected || checkMouse.containsMouse
                    width: 10
                    height: 10
                    kind: "check"
                    dpr: root.dpr
                    tint: checkRoot.isSelected ? Theme.inkOnAccent : root.accentColor
                    opacity: checkRoot.isSelected ? 1 : 0.72
                    Accessible.ignored: true
                }
            }

            MouseArea {
                id: checkMouse
                anchors.fill: parent
                anchors.margins: -3
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onClicked: function (mouse) {
                    mouse.accepted = true
                    if (checkRoot.tileIndex >= 0)
                        root.handleClick(checkRoot.tileIndex, true, false)
                }
            }
        }
    }

    Component {
        id: knownFolderMarkComponent
        Image {
            anchors.fill: parent
            // qmllint disable missing-property
            source: parent ? root.knownFolderMarkUrl(parent.markKind) : ""
            // qmllint enable missing-property
            sourceSize.width: root.glyphMarkPixelEdge
            sourceSize.height: root.glyphMarkPixelEdge
            fillMode: Image.Stretch
            smooth: true
            cache: true
            asynchronous: false
            Accessible.ignored: true
        }
    }

    function selectedPathList(): list<string> {
        return model !== null ? model.selectedPaths() : root.emptyList
    }

    function handleClick(index: int, ctrl: bool, shift: bool): void {
        if (model === null)
            return
        const hitPath = model.pathAt(index)
        const now = Date.now()
        const slow = !ExplorerPrefs.singleClickOpen && !ctrl && !shift && hitPath !== ""
            && hitPath === root.lastClickPath
            && model.selectedCount === 1
            && now - root.lastClickTime > 500 && now - root.lastClickTime < 1600
        root.lastClickPath = hitPath
        root.lastClickTime = now
        grid.forceActiveFocus()
        if (slow) {
            root.inlineRenameRequested(hitPath)
            return
        }
        grid.currentIndex = index
        const path = hitPath
        if (path === "")
            return

        if (shift && tab !== null && tab.selectionAnchor !== "") {
            const anchor = model.indexOfPath(tab.selectionAnchor)
            if (anchor >= 0) {
                // One call: the model sets the flags for the whole range.
                model.selectRange(Math.min(anchor, index), Math.max(anchor, index))
                root.selectionChanged()
                return
            }
        }

        if (ctrl)
            model.toggleAt(index)
        else
            model.selectOnly(index)
        if (tab !== null)
            tab.selectionAnchor = path
        root.selectionChanged()
    }

    function prepareInlineRename(index: int): bool {
        if (model === null || index < 0 || index >= model.loaded)
            return false
        const path = model.pathAt(index)
        if (path === "")
            return false
        grid.forceActiveFocus()
        grid.currentIndex = index
        grid.positionViewAtIndex(index, GridView.Contain)
        model.selectOnly(index)
        if (tab !== null)
            tab.selectionAnchor = path
        root.selectionChanged()
        return true
    }

    function activate(index: int): void {
        if (model === null)
            return
        const path = model.pathAt(index)
        if (path === "")
            return
        root.activateRequested(path, model.isDirectoryAt(index))
    }

    function currentPath(): string {
        if (model === null || grid.currentIndex < 0)
            return ""
        return model.pathAt(grid.currentIndex)
    }

    /// The listing asks the visible surface for its scroll offset and the
    /// index under a point when it fetches tags. Without these two the grid
    /// threw a TypeError the first time a tagged directory was shown. The
    /// caller's point is inset from the pane's left edge, so add the padding
    /// back before hitting the grid's own content coordinates.
    readonly property real contentY: grid.contentY
    function indexAt(x: real, y: real): int {
        return grid.indexAt(x + root.padding, y)
    }

    function cursorIndex(): int {
        return grid.currentIndex
    }

    function setCursor(index: int): void {
        grid.currentIndex = index
    }

    function takeFocus(): void {
        grid.forceActiveFocus()
    }

    /// `FileList.scrollToFraction` reaches the grid through this; see that
    /// function for why the training driver scrolls at all.
    function scrollToFraction(fraction: real): void {
        const range = grid.contentHeight - grid.height
        if (range <= 0)
            return
        grid.contentY = Math.max(0, Math.min(range, fraction * range))
    }

    /// The folder under a drop point: a directory tile is the target,
    /// anything else means the directory on screen.
    function dropDirectoryAt(x: real, y: real): string {
        if (model === null || model.path === "")
            return ""
        const index = grid.indexAt(x - padding, grid.contentY + y - padding)
        if (index >= 0 && model.isDirectoryAt(index))
            return model.pathAt(index)
        return model.path
    }

    /// The tile under a pane point, or -1. Same geometry as
    /// `dropDirectoryAt`, so a refused drag marks the tile it would have hit.
    function indexAtPoint(x: real, y: real): int {
        return grid.indexAt(x - padding, grid.contentY + y - padding)
    }

    function positionCursor(index: int): void {
        if (index < 0)
            return
        grid.currentIndex = index
        grid.positionViewAtIndex(index, GridView.Contain)
    }

    /// Rows one PageUp/PageDown travels; whole tiles, one row short of the
    /// viewport so the landing row was already on screen.
    function visibleRows(): int {
        return Math.max(1, Math.floor(grid.height / grid.cellHeight) - 1)
    }

    /// The tile a direction key lands on, or -1 when the key is not one of
    /// ours. Left and Right cross row ends the way Explorer's grid does: the
    /// row below's first tile, not a stop.
    function cursorKeyTarget(event: var, from: int): int {
        let step = 0
        switch (event.key) {
        case Qt.Key_Left: step = -1; break
        case Qt.Key_Right: step = 1; break
        case Qt.Key_Up: step = -root.flowColumns; break
        case Qt.Key_Down: step = root.flowColumns; break
        case Qt.Key_PageUp: step = -root.flowColumns * root.visibleRows(); break
        case Qt.Key_PageDown: step = root.flowColumns * root.visibleRows(); break
        case Qt.Key_Home: return 0
        case Qt.Key_End: return grid.count - 1
        default: return -1
        }
        if (from < 0)
            return step > 0 ? 0 : -1
        return Math.max(0, Math.min(grid.count - 1, from + step))
    }

    // ---- marquee ---------------------------------------------------------
    // All coordinates below are content coordinates: the pointer position plus
    // the scroll offset, minus the inner padding. Keeping one coordinate space
    // is what makes the band agree with the tiles while the view auto-scrolls.
    property bool marqueeActive: false
    property real marqueeStartX: 0
    property real marqueeStartY: 0
    property real marqueeX: 0
    property real marqueeY: 0
    /// Ctrl was held when the drag began: the band extends the selection
    /// rather than replacing it. The model snapshots the base itself.
    property bool marqueeKept: false
    property real marqueePointerY: 0
    /// The cell range the last move applied, so a pointer that stays inside the
    /// same band does not rebuild the whole selection.
    property int appliedFirstIndex: -2
    property int appliedLastIndex: -2

    function marqueeRect() {
        return {
            left: Math.min(marqueeStartX, marqueeX),
            top: Math.min(marqueeStartY, marqueeY),
            right: Math.max(marqueeStartX, marqueeX),
            bottom: Math.max(marqueeStartY, marqueeY)
        }
    }

    /// The tiles the band can touch, clipped to the rows that exist, or `null`
    /// when it touches none. A column is in the band only when its tile
    /// reaches it: the band's edge can land in the gap between two tiles, and
    /// that gap belongs to neither.
    function marqueeRange() {
        if (model === null || model.loaded <= 0)
            return null
        const rect = marqueeRect()
        const stepX = tileWidth + gapX
        const stepY = tileHeight + gapY
        const rows = Math.ceil(model.loaded / flowColumns)
        const firstRow = Math.max(0, Math.ceil((rect.top - tileHeight) / stepY))
        const lastRow = Math.min(rows - 1, Math.floor(rect.bottom / stepY))
        if (lastRow < firstRow)
            return null
        const firstColumn = Math.max(0, Math.ceil((rect.left - tileWidth) / stepX))
        const lastColumn = Math.min(flowColumns - 1, Math.floor(rect.right / stepX))
        if (lastColumn < firstColumn)
            return null
        const first = firstRow * flowColumns + firstColumn
        const last = Math.min(model.loaded - 1, lastRow * flowColumns + lastColumn)
        if (last < first)
            return null
        return {
            firstRow: firstRow,
            lastRow: lastRow,
            firstColumn: firstColumn,
            lastColumn: lastColumn,
            first: first,
            last: last
        }
    }

    function applyMarquee(): void {
        if (!marqueeActive || model === null)
            return
        const range = marqueeRange()
        const first = range === null ? -1 : range.first
        const last = range === null ? -1 : range.last
        if (first === appliedFirstIndex && last === appliedLastIndex)
            return
        appliedFirstIndex = first
        appliedLastIndex = last
        // One call for the whole rectangle, in the model's own cell grid; the
        // base the drag started from lives there too.
        if (range === null)
            model.marqueeCells(-1, -1, -1, -1, flowColumns)
        else
            model.marqueeCells(range.firstRow, range.firstColumn,
                               range.lastRow, range.lastColumn, flowColumns)
        root.selectionChanged()
    }

    Timer {
        interval: 16
        repeat: true
        running: root.marqueeActive
        onTriggered: {
            const margin = 28
            if (root.marqueePointerY < margin)
                grid.contentY = Math.max(0, grid.contentY - 12)
            else if (root.marqueePointerY > grid.height - margin)
                grid.contentY = Math.max(0, Math.min(grid.contentHeight - grid.height,
                                                     grid.contentY + 12))
            else
                return
            root.marqueeY = root.marqueePointerY - root.padding + grid.contentY
            root.applyMarquee()
        }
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

    GridView {
        id: grid

        anchors.fill: parent
        anchors.leftMargin: root.padding
        anchors.topMargin: root.padding
        anchors.rightMargin: root.padding
        anchors.bottomMargin: root.padding
        activeFocusOnTab: true
        bottomMargin: root.floatingBarActive ? Theme.floatingBarClearance : 0
        cellWidth: root.tileWidth + root.gapX
        cellHeight: root.tileHeight + root.gapY
        leftMargin: 0
        topMargin: 0
        model: root.model
        clip: true
        focus: true
        /// Same recycling contract as the detail list: a scroll reuses the
        /// tiles that left the viewport instead of destroying and rebuilding
        /// them, and the buffer keeps a few rows of them warm above and below.
        reuseItems: true
        /// One row of lookahead on each side. Qt creates buffered delegates
        /// asynchronously; the earlier 1200 px window kept ~100 extra tiles
        /// (and their bindings) alive across the first frames of the grid.
        /// One row keeps pool reuse on scroll while cutting grid-enter CPU.
        cacheBuffer: root.tileHeight + root.gapY
        onContentYChanged: {
            tileToolTip.hide()
            root.updateThumbWindow()
        }
        onContentXChanged: tileToolTip.hide()
        onWidthChanged: root.updateThumbWindow()
        onHeightChanged: root.updateThumbWindow()
        /// The grid is the startup surface when the session opens in grid
        /// mode; the detail list marks the same stage when it is showing.
        onContentHeightChanged: {
            if (count > 0 && contentHeight > 0)
                Startup.mark("qml-first-list")
            root.updateThumbWindow()
        }
        Component.onCompleted: root.updateThumbWindow()
        Keys.onPressed: function (event) {
            if (root.renamePath !== "")
                return
            root.keyboardCursor = true
            if (root.keyHandler !== null && root.keyHandler(event))
                event.accepted = true
        }

        delegate: Item {
            id: cell

            required property int index
            required property string fileName
            required property string filePath
            required property bool isDir
            required property bool hidden
            required property string category
            required property string extension
            required property string thumbnailSource
            required property string sizeText

            width: grid.cellWidth - root.gapX
            height: grid.cellHeight - root.gapY

            required property bool selected
            property bool thumbReady: false
            onHasThumbnailChanged: if (!hasThumbnail) thumbReady = false
            onThumbnailSourceChanged: thumbReady = false

            readonly property bool dropTarget: root.dropTargetPath !== "" && cell.isDir
                && cell.filePath === root.dropTargetPath
            /// §6.2: a drag is over this tile and the listing refuses it.
            readonly property bool dropBlocked: root.dropBlockedIndex === cell.index
            readonly property bool current: grid.currentIndex === cell.index
            readonly property bool editing: root.renamePath !== ""
                && cell.filePath === root.renamePath
            readonly property bool focusedCursor: grid.activeFocus
                && root.keyboardCursor && cell.current
            readonly property bool hasThumbnail: cell.thumbnailSource !== ""
            readonly property bool thumbWanted: root.active && cell.hasThumbnail
                && cell.index >= root.thumbFirstIndex
                && cell.index <= root.thumbLastIndex
            readonly property bool showImage: cell.hasThumbnail && cell.thumbReady
            readonly property string knownFolder: cell.isDir
                ? root.knownFolderFor(cell.filePath) : ""

            GridView.onPooled: {
                tileToolTip.hide()
                if (root.dragIndex === cell.index)
                    root.resetDrag()
            }
            GridView.onReused: {
                if (root.dragIndex === cell.index)
                    root.resetDrag()
            }

            /// A tile is one row of the grid to a reader, even though it has
            /// two lines of its own: the name is the name, and press opens the
            /// item the way a double click does.
            Accessible.role: Accessible.ListItem
            Accessible.name: cell.fileName
            Accessible.description: cell.isDir ? qsTr("文件夹") : qsTr("文件")
            Accessible.selectable: true
            Accessible.selected: cell.selected
            Accessible.onPressAction: root.activate(cell.index)

            /// Selection is a tonal cell plus a check dot, never a tinted
            /// thumbnail; the pointer only changes the cell's wash.

            /// Hover, selection, drop target, and keyboard cursor share one
            /// tile plate so ordinary tiles do not carry an extra border box.
            Rectangle {
                anchors.fill: parent
                radius: root.cardRadius
                color: cell.dropTarget ? root.accentSoftColor
                    : cell.selected ? root.selectionColor
                    : (cellHover.hovered ? root.hoverColor : "transparent")
                border.width: (cell.dropTarget || (cell.focusedCursor && !cell.selected)) ? 2 : 0
                border.color: root.accentColor
                Accessible.ignored: true

                Behavior on color {
                    enabled: Theme.motion
                    ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                }
            }

            /// §6.2: the tile a drag cannot land on wears a dashed frame where
            /// a valid target's is solid, so "no" reads from the edge's shape
            /// and not from its colour alone.
            Loader {
                anchors.fill: parent
                active: cell.dropBlocked
                visible: active
                Accessible.ignored: true

                sourceComponent: DashedFrame {
                    stroke: Theme.inkTertiary
                    radius: root.cardRadius
                }
            }

            Item {
                id: thumb

                /// Desktop grid tiles stay put under the pointer: the cell
                /// behind them carries the hover state. A thumbnail that lifts
                /// is a touch affordance and makes a wall of tiles twitch.
                y: root.tilePadding
                anchors.horizontalCenter: parent.horizontalCenter
                width: root.thumbWidth
                height: root.thumbHeight

                /// A media card: loaded only on tiles that actually have a
                /// thumbnail source so folders and ordinary files allocate zero
                /// card frames or Image items.
                Loader {
                    id: thumbLoader
                    property string thumbSource: cell.thumbWanted
                        ? cell.thumbnailSource : ""
                    property var thumbCell: cell
                    anchors.fill: parent
                    active: cell.thumbWanted
                    visible: cell.showImage
                    Accessible.ignored: true
                    sourceComponent: thumbCardComponent
                    onActiveChanged: if (!active)
                        cell.thumbReady = false
                }

                /// The family mark sits on the inset like a stamp on paper.
                /// Folders keep the outline glyph rather than a yellow plate.
                Image {
                    anchors.centerIn: parent
                    visible: !cell.showImage
                    width: root.glyphPixelEdge / Math.max(1, root.dpr)
                    height: width
                    source: root.fileGlyphUrl(cell.isDir ? "folder" : cell.category)
                    sourceSize.width: root.glyphPixelEdge
                    sourceSize.height: root.glyphPixelEdge
                    fillMode: Image.Stretch
                    smooth: true
                    cache: true
                    asynchronous: false
                    Accessible.ignored: true

                    Loader {
                        anchors.centerIn: parent
                        width: root.glyphMarkPixelEdge / Math.max(1, root.dpr)
                        height: width
                        property string markKind: cell.knownFolder
                        active: cell.knownFolder !== ""
                        visible: active
                        sourceComponent: knownFolderMarkComponent
                        Accessible.ignored: true
                    }
                }
            }

            HoverHandler {
                id: cellHover
            }

            /// Desktop hover/selection check circle: sits above `hover`
            /// (`z: 5`) and uses `cellHover.hovered` so moving onto the
            /// checkbox never drops the tile hover state.
            Loader {
                id: checkLoader
                property bool tileSelected: cell.selected
                property int tileIndex: cell.index
                anchors.right: thumb.right
                anchors.top: thumb.top
                anchors.rightMargin: 6
                anchors.topMargin: 6
                width: 20
                height: 20
                z: 5
                active: cell.selected || cellHover.hovered
                visible: active
                sourceComponent: selectionCheckComponent
            }

            /// Two lines of name, then the figure. The label is centred and
            /// never inverts: the ring carries the selection.
            Text {
                id: nameText
                anchors.top: thumb.bottom
                anchors.topMargin: root.tilePadding
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.leftMargin: 2
                anchors.rightMargin: 2
                /// The two name lines keep their box even when the name is
                /// one word: the figure under it is anchored to that box,
                /// so every tile in a row prints its size on one baseline
                /// instead of following its own name length.
                height: root.nameBoxHeight
                verticalAlignment: Text.AlignBottom
                visible: !cell.editing
                text: {
                    if (ExplorerPrefs.showExtensions || cell.extension === "")
                        return cell.fileName
                    const suffix = "." + cell.extension
                    return cell.fileName.endsWith(suffix)
                        ? cell.fileName.substring(0, cell.fileName.length - suffix.length)
                        : cell.fileName
                }
                color: cell.hidden ? root.inkTertiaryColor
                    : (cell.selected ? root.selectionInkColor : root.inkColor)
                font.pixelSize: root.nameFontSize
                font.weight: cell.selected ? root.strongWeight : Font.Normal
                lineHeight: root.tightLeading
                horizontalAlignment: Text.AlignHCenter
                textFormat: Text.PlainText
                wrapMode: Text.Wrap
                maximumLineCount: 2
                elide: Text.ElideRight
            }

            Loader {
                id: renameLoader
                anchors.top: thumb.bottom
                anchors.topMargin: root.tilePadding
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.leftMargin: 2
                anchors.rightMargin: 2
                height: root.nameBoxHeight
                z: 10
                active: cell.editing
                visible: active

                sourceComponent: Item {
                    id: gridRenameBox
                    anchors.fill: parent

                    function openField(): void {
                        if (root.renamePath === "")
                            return
                        const fileName = root.renameOriginalName
                        gridRenameInput.text = fileName
                        root.renameDraftEdited(fileName)
                        const shown = ExplorerPrefs.showExtensions
                            && root.renameExtension !== "" && !root.renameIsDir
                        const stemLength = shown
                            ? fileName.length - root.renameExtension.length - 1
                            : fileName.length
                        gridRenameInput.forceActiveFocus()
                        gridRenameInput.select(0, Math.max(1, stemLength))
                    }

                    Component.onCompleted: Qt.callLater(gridRenameBox.openField)

                    Rectangle {
                        id: gridRenameWell
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.bottom: parent.bottom
                        height: Theme.controlSm
                        radius: Theme.radiusSm
                        color: Theme.field
                        border.width: 2
                        border.color: root.renameError !== "" ? Theme.danger : Theme.accent

                        TextInput {
                            id: gridRenameInput
                            anchors.fill: parent
                            anchors.leftMargin: 5
                            anchors.rightMargin: 5
                            verticalAlignment: TextInput.AlignVCenter
                            color: Theme.ink
                            selectionColor: Theme.accent
                            selectedTextColor: Theme.inkOnAccent
                            font.family: Theme.uiFamily
                            font.pixelSize: Theme.typeCaption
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
                        anchors.top: gridRenameWell.bottom
                        anchors.topMargin: 2
                        anchors.horizontalCenter: parent.horizontalCenter
                        width: Math.min(gridRenameErrorText.implicitWidth + 10,
                                        Math.max(parent.width, 160))
                        height: gridRenameErrorText.implicitHeight + 4
                        radius: Theme.radiusSm
                        color: Theme.raised
                        border.width: 1
                        border.color: Theme.danger
                        z: 12

                        Text {
                            id: gridRenameErrorText
                            anchors.centerIn: parent
                            width: Math.max(0, parent.width - 10)
                            text: root.renameError
                            color: Theme.danger
                            font.pixelSize: Theme.typeMicro
                            horizontalAlignment: Text.AlignHCenter
                            textFormat: Text.PlainText
                            elide: Text.ElideRight
                            Accessible.role: Accessible.StaticText
                            Accessible.name: text
                        }
                    }
                }
            }

            Text {
                anchors.top: nameText.bottom
                anchors.topMargin: 2
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.leftMargin: 2
                anchors.rightMargin: 2
                visible: !cell.isDir && cell.sizeText !== ""
                text: cell.isDir ? "" : cell.sizeText
                color: root.inkTertiaryColor
                font.family: root.uiFamily
                font.pixelSize: root.sizeFontSize
                font.preferShaping: false
                textFormat: Text.PlainText
                horizontalAlignment: Text.AlignHCenter
                elide: Text.ElideRight
            }

            MouseArea {
                id: hover
                anchors.fill: parent
                hoverEnabled: true
                acceptedButtons: Qt.LeftButton | Qt.RightButton
                cursorShape: ExplorerPrefs.singleClickOpen
                    ? Qt.PointingHandCursor : Qt.ArrowCursor

                onEntered: {
                    tileToolTip.scheduleFor(cell, cell.fileName + (cell.isDir || cell.sizeText === ""
                        ? "" : " · " + cell.sizeText))
                }
                onExited: tileToolTip.hide()

                onPressed: function (mouse) {
                    root.keyboardCursor = false
                    if (mouse.button === Qt.LeftButton)
                        root.prepareDrag(cell.index, cell.filePath, cell.selected, mouse)
                }
                onPositionChanged: function (mouse) {
                    root.continueDrag(mouse)
                }
                onReleased: root.dragArmed = false
                onCanceled: root.dragArmed = false
                onClicked: function (mouse) {
                    if (mouse.button === Qt.LeftButton && root.suppressClick) {
                        root.suppressClick = false
                        return
                    }
                    if (mouse.button === Qt.RightButton) {
                        if (!cell.selected)
                            root.handleClick(cell.index, false, false)
                        const point = cell.mapToItem(null, mouse.x, mouse.y)
                        root.contextRequested(cell.filePath, cell.isDir, point.x, point.y)
                        return
                    }
                    const ctrl = (mouse.modifiers & Qt.ControlModifier) !== 0
                    const shift = (mouse.modifiers & Qt.ShiftModifier) !== 0
                    root.handleClick(cell.index, ctrl, shift)
                    if (ExplorerPrefs.singleClickOpen && !ctrl && !shift)
                        root.activate(cell.index)
                }
                onDoubleClicked: function (mouse) {
                    if (mouse.button === Qt.LeftButton && !ExplorerPrefs.singleClickOpen) {
                        root.lastClickPath = ""
                        root.lastClickTime = 0
                        root.activate(cell.index)
                    }
                }
            }
        }
    }

    /// §6.2: a pinch zooms the grid too. It rides `liveIconSize` while it is
    /// active and writes the preference once, on release.
    PinchHandler {
        id: zoomPinch

        target: null
        property int baseSize: 0

        onActiveChanged: {
            if (active) {
                zoomPinch.baseSize = root.iconSizeValue
            } else if (root.liveIconSize >= 0) {
                ExplorerPrefs.setNumber("iconSize", root.liveIconSize)
                root.liveIconSize = -1
            }
        }
        onActiveScaleChanged: {
            if (!active)
                return
            const next = Math.round(Math.max(24, Math.min(96,
                                                        zoomPinch.baseSize * activeScale)))
            if (next !== root.liveIconSize)
                root.liveIconSize = next
        }
    }

    /// Rubber-band selection. The overlay sits above the tiles so a drag that
    /// began on empty space keeps receiving moves over them; a press that
    /// began on a tile is handed down instead.
    MouseArea {
        id: marquee
        /// A rubber band, not a control: it draws the marquee for a drag that
        /// began on empty space and has no keyboard equivalent of its own.
        Accessible.ignored: true
        anchors.fill: parent
        z: 20
        acceptedButtons: Qt.LeftButton
        preventStealing: true

        onPressed: function (mouse) {
            if (root.model === null || root.model.remote) {
                mouse.accepted = false
                return
            }
            const index = grid.indexAt(mouse.x - root.padding,
                                       grid.contentY + mouse.y - root.padding)
            if (index >= 0) {
                mouse.accepted = false
                return
            }
            root.keyboardCursor = false
            grid.forceActiveFocus()
            root.marqueeKept = (mouse.modifiers & Qt.ControlModifier) !== 0
            root.model.beginMarquee(root.marqueeKept)
            root.marqueeStartX = mouse.x - root.padding + grid.contentX
            root.marqueeStartY = mouse.y - root.padding + grid.contentY
            root.marqueeX = root.marqueeStartX
            root.marqueeY = root.marqueeStartY
            root.marqueePointerY = mouse.y
            root.appliedFirstIndex = -2
            root.appliedLastIndex = -2
            root.marqueeActive = true
            // A plain drag starts from an empty selection, and the press is
            // what clears it — before the first move reaches the model.
            if (!root.marqueeKept)
                root.selectionChanged()
            mouse.accepted = true
        }

        onPositionChanged: function (mouse) {
            if (!root.marqueeActive)
                return
            root.marqueeX = mouse.x - root.padding + grid.contentX
            root.marqueeY = mouse.y - root.padding + grid.contentY
            root.marqueePointerY = mouse.y
            root.applyMarquee()
        }

        /// Accumulates fractional trackpad deltas for Ctrl+wheel zooming so
        /// light swipes step once per detent instead of on every event.
        property real zoomWheelAccum: 0

        /// §6.2: Ctrl + wheel is the grid's zoom, the same preference the
        /// scroll field writes. A wheel without Ctrl is left unaccepted so the
        /// tiles scroll as before.
        onWheel: function (wheel) {
            if ((wheel.modifiers & Qt.ControlModifier) === 0)
                return
            const delta = wheel.angleDelta.y
            if (delta === 0)
                return
            if ((delta > 0 && zoomWheelAccum < 0) || (delta < 0 && zoomWheelAccum > 0))
                zoomWheelAccum = 0
            zoomWheelAccum += delta
            const notches = Math.trunc(zoomWheelAccum / 120)
            if (notches !== 0) {
                zoomWheelAccum -= notches * 120
                root.zoomBy(notches * 8)
            }
            wheel.accepted = true
        }

        onReleased: {
            if (!root.marqueeActive)
                return
            const width = Math.abs(root.marqueeX - root.marqueeStartX)
            const height = Math.abs(root.marqueeY - root.marqueeStartY)
            root.marqueeActive = false
            root.model.endMarquee()
            // A drag that never travelled is a click in the empty space
            // between tiles, which clears the selection.
            if (width < 4 && height < 4 && !root.marqueeKept) {
                root.model.clearSelection()
                root.selectionChanged()
            }
        }

        onCanceled: {
            root.marqueeActive = false
            if (root.model !== null)
                root.model.endMarquee()
        }

        Rectangle {
            visible: root.marqueeActive
            x: Math.min(root.marqueeStartX, root.marqueeX) - grid.contentX + root.padding
            y: Math.min(root.marqueeStartY, root.marqueeY) - grid.contentY + root.padding
            width: Math.abs(root.marqueeX - root.marqueeStartX)
            height: Math.abs(root.marqueeY - root.marqueeStartY)
            color: Theme.accentSoft
            border.width: 1
            border.color: Theme.accent
            radius: Theme.radiusSm
        }
    }

    ToolTip {
        id: tileToolTip
        target: null
    }

    /// The grid's bar. It is declared after the marquee so a press on the bar
    /// is a scroll, not the start of a rubber band.
    ScrollBar {
        target: grid
        anchors.right: parent.right
        anchors.rightMargin: 2
        anchors.top: parent.top
        anchors.bottom: parent.bottom
    }
}
