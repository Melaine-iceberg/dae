pragma ComponentBehavior: Bound
import QtQuick
import QtQml.Models
import dae 1.0
import dae.m3 1.0
import "Localize.js" as Localize

// The docked inspector (proposal §11.5).
//
// It is off by default and opens on Ctrl+I or the status bar button. With a
// selection it describes that selection; with none it describes the directory
// on screen, because an empty panel wastes the 300 dp it occupies. The three
// states are therefore directory, single and multiple — plus a recycle-bin row
// whose file no longer exists on disk and cannot be described by the
// controller.
//
// The pane sits on `chrome`, not on a raised plate: it is the fourth column of
// the window, not a card over it. Key/value rows are 12 px type separated by
// solid hairlines, and the preview well is the only inset inside the column.
Item {
    id: root

    property list<string> paths: []
    /// The rows around the selection, in the order the shell expects to reach
    /// them. `showPaths` receives them from the listing model; the Space
    /// overlay has no model to ask and leaves them empty.
    property list<string> neighbors: []
    /// One recycle-bin row, or null. The trash lists entries that no longer
    /// exist on disk, so the controller cannot describe them; the shell hands
    /// the row's strings over instead.
    property var trashItem: null
    property bool inTrash: false
    /// The listing on screen, or null outside a folder. The no-selection state
    /// reads the directory's own numbers from it rather than restating them in
    /// the shell.
    property DirectoryListModel listing: null
    /// `selectionBreakdown()` of the list that produced `paths`: the folder and
    /// family counts for the multi-selection state. Empty when the shell has no
    /// model to ask (a history restore, a search result).
    property string breakdown: ""
    /// Recycle-bin item count, for the no-selection state in trash.
    property int trashCount: 0
    property bool dark: true
    property color accent: Theme.accent
    /// True when drawn on a plate of its own — the Space overlay — rather than
    /// as the window's fourth column. The column paints `chrome` and a left
    /// hairline; the plate is already `canvas` with a border and rounded
    /// corners, so the pane leaves both to it.
    property bool plate: false
    /// Minimum height for the preview well (128 dp in the column, larger in
    /// the overlay). Content wells expand to use whatever space the pane has
    /// left below the metadata so a tall window shows more of the preview.
    property int wellHeight: 128
    /// True when a modal, menu or overlay sits above the inspector; hides any
    /// native child HWND (`NativePreviewHost`) so airspace never bleeds over
    /// QML popups.
    property bool occluded: false
    readonly property real contentWellHeight: Math.max(root.wellHeight,
        root.plate && root.showsMedia && controller.mediaKind === "video"
            ? scroller.height - 28 - 108
            : scroller.height - 28 - singleDetails.height - 12)
    /// Bumped by the tag store so `currentTags`/`allTags` re-read after a
    /// write or a definition change.
    property int tagRevision: 0
    /// Inline signature/checksum inspection state for single local files.
    property bool verifyExpanded: false
    property string expectedHash: ""
    property string copiedAlgorithm: ""
    readonly property string expectedMatch: {
        const known = [
            detailsController.hashMd5,
            detailsController.hashSha1,
            detailsController.hashSha256
        ]
        const labels = ["MD5", "SHA-1", "SHA-256"]
        const expected = root.expectedHash.trim().toLowerCase()
        if (expected === "" || !detailsController.hashDone)
            return ""
        for (let index = 0; index < known.length; index += 1) {
            if (known[index] !== "" && known[index] === expected)
                return labels[index]
        }
        return ""
    }
    readonly property bool expectedMatches: root.expectedMatch !== ""

    readonly property color panelColor: root.plate ? "transparent" : Theme.chrome
    /// One tone step away from the column's own `chrome`. The well used the
    /// same container tone as the pane, so a code preview had no edge at all
    /// and its first line read as if it floated on the inspector.
    readonly property color wellColor: Theme.surfaceContainerLowest
    readonly property color textColor: Theme.ink
    readonly property color mutedColor: Theme.inkSecondary
    readonly property color faintColor: Theme.inkTertiary
    readonly property color hairline: Theme.hairline

    readonly property bool single: paths.length === 1 && trashItem === null
    readonly property bool multi: paths.length > 1 && trashItem === null
    readonly property bool empty: paths.length === 0 && trashItem === null
    readonly property bool directoryState: root.empty && !root.inTrash
    readonly property bool trashState: root.empty && root.inTrash

    /// The directory's numbers. `listing` is a `DirectoryListModel`; the
    /// properties are read through bindings, so a finish after the rows stream
    /// in updates the pane without the shell forwarding each count.
    readonly property int directoryItems: root.listing !== null ? root.listing.loaded : 0
    readonly property int directoryFolders: root.listing !== null ? root.listing.folders : 0
    readonly property int directoryFiles: root.listing !== null ? root.listing.files : 0
    readonly property string directoryPath: root.listing !== null ? root.listing.path : ""
    readonly property bool directoryLoading: root.listing !== null && !root.listing.finished
    /// The folder's counts are post-filter, so zero can mean "the chips hid
    /// everything" rather than "the folder is empty". Keep the two apart.
    readonly property bool directoryFiltered: root.listing !== null
        && root.listing.entryFiltersActive
    readonly property string directoryGitBranch: root.listing !== null ? root.listing.gitBranch : ""
    readonly property string directoryGitRoot: root.listing !== null ? root.listing.gitRoot : ""
    readonly property bool directoryRemote: root.listing !== null && root.listing.remote
    readonly property string directoryName: {
        if (root.listing === null)
            return ""
        // qmllint disable missing-property
        const names = root.listing.breadcrumbNames
        if (names !== undefined && names.length > 0)
            return names[names.length - 1]
        // qmllint enable missing-property
        const parts = root.directoryPath.split(/[\\/]/).filter(function (part) {
            return part !== ""
        })
        return parts.length > 0 ? parts[parts.length - 1] : root.directoryPath
    }
    /// File families of the finished listing: `[{ id, count }, …]`.
    readonly property var directoryFamilies: {
        if (root.listing === null)
            return []
        const raw = root.listing.familyCounts
        if (!raw)
            return []
        try {
            return JSON.parse(raw)
        } catch (error) {
            return []
        }
    }

    /// The multi-selection distribution, as the list model reported it.
    readonly property var selectionFamilies: {
        if (root.breakdown === "")
            return []
        try {
            const parsed = JSON.parse(root.breakdown)
            return parsed.families !== undefined ? parsed.families : []
        } catch (error) {
            return []
        }
    }
    readonly property int selectionFolders: {
        if (root.breakdown === "")
            return 0
        try {
            const parsed = JSON.parse(root.breakdown)
            return parsed.folders !== undefined ? parsed.folders : 0
        } catch (error) {
            return 0
        }
    }

    /// The entry was read through a network backend (or an archive view).
    /// Text and image previews work — images are pulled bounded through the
    /// vfs layer — but media tags and OS open/reveal do not.
    readonly property bool remote: controller.remote
    /// High-resolution preview source. Regular local images load directly from
    /// `file://` so vector SVGs stay razor sharp and photos keep their native
    /// resolution instead of being downsampled or served from low-res EXIF
    /// thumbnails; remote/cloud/special formats go through `image://thumbnail/`
    /// with `preview=1` and a DPR-aware stepped dimension up to 4096 px.
    readonly property real previewDpr: Math.max(1, Screen.devicePixelRatio)
    readonly property int previewThumbDim: {
        const edge = Math.max(root.width, root.contentWellHeight, 480)
        const px = Math.ceil(edge * root.previewDpr * 1.25)
        return Math.max(1024, Math.min(4096, Math.ceil(px / 256) * 256))
    }
    readonly property string thumbnailSource: root.single && controller.hasThumbnail
        && controller.path !== "" && controller.thumbnailRevision !== ""
        ? "image://thumbnail/" + encodeURIComponent(controller.path)
          + "?size=" + root.previewThumbDim
          + "&preview=1"
          + "&v=" + encodeURIComponent(controller.thumbnailRevision)
        : ""
    readonly property string imagePreviewSource: root.single && controller.imageUrl !== ""
        ? controller.imageUrl
        : root.thumbnailSource
    property real imageZoom: 1.0
    property bool forceOfficeText: false
    property bool editingText: false
    property bool editDirty: false
    property bool loadingEditContent: false
    property string structuredViewMode: "structured"
    property var collapsedTreeIds: ({})
    property string treeFilterText: ""
    property string fontSampleText: "The quick brown fox jumps over the lazy dog · 永和九年岁在癸丑 0123456789"
    property var parsedStructured: {
        if (!controller.structuredJson || controller.structuredJson === "")
            return null
        try {
            return JSON.parse(controller.structuredJson)
        } catch (err) {
            return null
        }
    }
    property var parsedFontInfo: {
        if (!controller.fontInfoJson || controller.fontInfoJson === "")
            return null
        try {
            return JSON.parse(controller.fontInfoJson)
        } catch (err) {
            return null
        }
    }
    readonly property var visibleTreeNodes: {
        if (controller.structuredKind !== "tree" || !root.parsedStructured || !Array.isArray(root.parsedStructured.nodes))
            return []
        const all = root.parsedStructured.nodes
        const filter = root.treeFilterText.trim().toLowerCase()
        if (filter !== "") {
            return all.filter(function (n) {
                return String(n.key || "").toLowerCase().indexOf(filter) >= 0
                    || String(n.preview || "").toLowerCase().indexOf(filter) >= 0
            })
        }
        const collapsed = root.collapsedTreeIds
        const hiddenIds = ({})
        const out = []
        for (let i = 0; i < all.length; i += 1) {
            const node = all[i]
            if (node.parentId >= 0 && hiddenIds[node.parentId]) {
                hiddenIds[node.id] = true
                continue
            }
            out.push(node)
            if (collapsed[node.id])
                hiddenIds[node.id] = true
        }
        return out
    }

    function beginEdit(): void {
        if (!controller.canEdit)
            return
        root.editingText = true
        root.editDirty = false
        controller.loadForEdit()
        Qt.callLater(function () {
            if (root.editingText)
                editArea.forceActiveFocus()
        })
    }

    function cancelEdit(): void {
        root.editingText = false
        root.editDirty = false
    }

    function saveCurrentEdit(): void {
        if (!root.editingText || controller.editSaving)
            return
        controller.saveEdit(editArea.text)
    }

    function toggleTreeNode(id: int): void {
        const next = Object.assign({}, root.collapsedTreeIds)
        if (next[id])
            delete next[id]
        else
            next[id] = true
        root.collapsedTreeIds = next
    }

    function collapseAllTreeNodes(): void {
        if (!root.parsedStructured || !Array.isArray(root.parsedStructured.nodes))
            return
        const next = ({})
        const nodes = root.parsedStructured.nodes
        for (let i = 0; i < nodes.length; i += 1) {
            if (nodes[i].hasChildren && nodes[i].depth > 0)
                next[nodes[i].id] = true
        }
        root.collapsedTreeIds = next
    }

    function expandAllTreeNodes(): void {
        root.collapsedTreeIds = ({})
    }

    function treeTypeColor(valueType: string): color {
        if (valueType === "string")
            return Theme.success
        if (valueType === "number")
            return root.accent
        if (valueType === "boolean")
            return Theme.warning
        if (valueType === "null")
            return root.faintColor
        return root.mutedColor
    }
    /// Delayed slow-load flag so instant local files never flash a loader,
    /// while large files show a Material 2026 Wrapped loading indicator.
    property bool slowOpening: false
    Timer {
        id: openDelayTimer
        interval: 160
        repeat: false
        running: controller.loading && root.single
        onTriggered: root.slowOpening = true
    }
    Connections {
        target: controller
        function onLoadingChanged(): void {
            if (!controller.loading)
                root.slowOpening = false
        }
        function onEditContentChanged(): void {
            if (root.editingText && !root.editDirty) {
                root.loadingEditContent = true
                editArea.text = controller.editContent
                root.loadingEditContent = false
            }
        }
        function onEditSaved(ok, message): void {
            if (ok) {
                root.editingText = false
                root.editDirty = false
            }
        }
    }

    /// Plain text keeps its line numbers; rendered Markdown and highlighted
    /// code arrive as HTML and are shown as they are. Five hundred lines is
    /// far past what the well shows at a time, and it keeps a 64 KB peek from
    /// becoming a text-shaping job on a 300 px pane. `plainCapped` lets the
    /// well say so instead of ending mid-file without a word.
    readonly property string plainSource: controller.content !== ""
        ? controller.content : qsTr("（空文件）")
    readonly property list<string> plainLines: plainSource.split("\n")
    readonly property bool plainCapped: plainLines.length > 500
    readonly property string plainText: plainCapped
        ? plainLines.slice(0, 500).join("\n") : plainSource
    readonly property string lineNumbers: {
        const count = Math.min(plainLines.length, 500)
        let out = ""
        for (let index = 1; index <= count; index += 1)
            out += (index === 1 ? "" : "\n") + index
        return out
    }

    /// Native Windows `IPreviewHandler` host (same engine as Explorer and
    /// PowerToys: WebView2/PDFium for PDF, DirectWrite/ClearType for Office,
    /// plus third-party formats like `.qoi`/`.gcode`/`.bgcode`/`.stl`). Falls
    /// back seamlessly to `DocumentPreview` / extracted Office text when
    /// unavailable or if the handler fails to load.
    readonly property bool nativeAvailableForCurrent: root.single && !root.remote
        && !controller.isDirectory && controller.path !== ""
        && nativePreview.canPreview(controller.path)
    readonly property string nativeTargetPath: root.nativeAvailableForCurrent
        && !root.forceOfficeText ? controller.path : ""
    readonly property bool showsNativePreview: root.nativeTargetPath !== ""
        && !nativePreview.failed

    /// Which kind of well the single state draws, in priority order. The
    /// thumbnail is skipped for clips the media player takes over, and the
    /// fallback marks a type that has no inner preview at all.
    readonly property bool showsMedia: root.single && !root.showsNativePreview
        && controller.mediaKind !== "" && controller.mediaUrl !== ""
    readonly property bool showsDocument: root.single && !root.showsNativePreview
        && controller.hasDocument && !root.forceOfficeText
    readonly property bool showsDocumentError: root.single && !root.showsNativePreview
        && controller.documentError !== ""
        && !controller.hasDocument && !controller.documentLoading
    readonly property bool showsThumbnail: root.single && !root.showsNativePreview
        && controller.hasThumbnail
        && controller.mediaKind === "" && !root.showsDocument && !root.showsDocumentError
    readonly property bool showsOffice: root.single && !root.showsNativePreview
        && !root.showsDocument && !root.showsDocumentError
        && (controller.hasOffice || controller.officeError !== "")
    readonly property bool showsTable: root.single && !root.editingText
        && controller.structuredKind === "table" && root.structuredViewMode === "structured"
        && root.parsedStructured !== null
    readonly property bool showsTree: root.single && !root.editingText
        && controller.structuredKind === "tree" && root.structuredViewMode === "structured"
        && root.parsedStructured !== null
    readonly property bool showsFont: root.single && !root.editingText && controller.hasFont
    readonly property bool showsText: root.single && !root.editingText
        && !root.showsTable && !root.showsTree && controller.hasText
        && !controller.isMarkdown && controller.contentHtml === ""
    readonly property bool showsMarkdown: root.single && !root.editingText && controller.hasText
        && controller.isMarkdown
    readonly property bool showsRich: root.single && !root.editingText
        && !root.showsTable && !root.showsTree && controller.hasText
        && !controller.isMarkdown && controller.contentHtml !== ""
    readonly property bool showsFolder: root.single && controller.isDirectory
    readonly property bool showsArchive: root.single && controller.hasArchive
    readonly property var archiveEntries: {
        if (!root.showsArchive || controller.archiveEntriesJson === "")
            return []
        try {
            const parsed = JSON.parse(controller.archiveEntriesJson)
            return Array.isArray(parsed) ? parsed : []
        } catch (error) {
            return []
        }
    }
    readonly property bool showsFallback: root.single && !root.editingText && !root.showsMedia
        && !root.showsDocument && !root.showsDocumentError
        && !root.showsThumbnail && !root.showsOffice && !root.showsText
        && !root.showsMarkdown && !root.showsRich && !root.showsFolder
        && !root.showsArchive && !root.showsTable && !root.showsTree
        && !root.showsFont && controller.path !== ""

    /// The directory total is only measured when asked: a deep tree is a
    /// minute of I/O, so the row starts as an action instead of a number.
    property real directorySizeBytes: -1
    /// Allocated-block twin of the logical total; -1 until measured (or
    /// when the platform reports no block counts).
    property real directoryAllocatedBytes: -1
    property bool measuring: false

    implicitWidth: 300

    signal closeRequested()
    signal openRequested(string path, bool isDir)
    signal propertiesRequested(string path)
    signal escapePressed()
    signal spacePressed()

    onDarkChanged: controller.setDark(root.dark)
    onDirectoryPathChanged: {
        root.directorySizeBytes = -1
        root.directoryAllocatedBytes = -1
        root.measuring = false
    }
    /// A new single selection opens the preview and its details — the
    /// controller drops the previous hashes when it loads, so no digest can
    /// be attributed wrongly — and queues the neighbours for preload. The
    /// trigger lives here rather than in `showPaths` because the Space
    /// overlay binds `paths` directly instead of calling the function.
    /// Rapid selection changes (holding an arrow key, dragging a box) settle
    /// for one debounce interval instead of launching a read per row; an
    /// unchanged row does not reopen a preview that is already showing it.
    property string previewPath: ""
    property string pendingPreviewPath: ""
    Timer {
        id: previewOpenTimer
        interval: 80
        repeat: false
        onTriggered: {
            const target = root.pendingPreviewPath
            root.pendingPreviewPath = ""
            if (target === "" || root.paths.length !== 1 || root.paths[0] !== target)
                return
            if (root.previewPath === target)
                return
            root.previewPath = target
            detailsController.open(target)
            controller.deferDocumentConversion = nativePreview.canPreview(target)
                && !root.forceOfficeText
            controller.open(target)
        }
    }
    onPathsChanged: {
        root.expectedHash = ""
        expectedHashInput.text = ""
        root.copiedAlgorithm = ""
        root.imageZoom = 1.0
        root.forceOfficeText = false
        root.editingText = false
        root.editDirty = false
        root.structuredViewMode = "structured"
        root.collapsedTreeIds = ({})
        root.treeFilterText = ""
        if (root.paths.length === 1) {
            root.pendingPreviewPath = root.paths[0]
            controller.preload(root.neighbors)
            previewOpenTimer.restart()
        } else {
            previewOpenTimer.stop()
            root.pendingPreviewPath = ""
            root.previewPath = ""
            detailsController.cancelHashing()
            controller.clear()
        }
    }
    Component.onCompleted: {
        controller.setDark(root.dark)
        markdownModel.loadRevision(controller.markdownRevision)
    }

    function activateMarkdownLink(link: string): void {
        if (!link || link.charAt(0) === "#")
            return
        if (/^[a-zA-Z][a-zA-Z0-9+.-]+:/.test(link))
            Qt.openUrlExternally(link)
        else
            Workspace.openPath(link)
    }

    /// §8.3: where F6 puts focus when the ring reaches the inspector. The
    /// pane itself is a column of text, so the scroll surface is the stop.
    function takeFocus(): void {
        scroller.forceActiveFocus()
    }

    function samePathList(left, right): bool {
        if (left.length !== right.length)
            return false
        for (let index = 0; index < left.length; index += 1) {
            if (String(left[index]) !== String(right[index]))
                return false
        }
        return true
    }

    function showPaths(next, breakdownJson, neighborPaths) {
        const nextPaths = next || []
        const nextBreakdown = breakdownJson !== undefined ? breakdownJson : ""
        const nextNeighbors = neighborPaths || []
        const wasTrash = trashItem !== null
        if (!wasTrash
                && samePathList(paths, nextPaths)
                && breakdown === nextBreakdown
                && samePathList(neighbors, nextNeighbors))
            return
        trashItem = null
        breakdown = nextBreakdown
        const neighborsChanged = !samePathList(neighbors, nextNeighbors)
        if (neighborsChanged)
            neighbors = nextNeighbors.slice()
        if (!samePathList(paths, nextPaths))
            paths = nextPaths.slice()
        else if (wasTrash) {
            // Leaving a recycle-bin row for the same empty folder selection
            // does not change `paths`, so clear the trash view here.
            controller.clear()
            detailsController.cancelHashing()
        } else if (neighborsChanged && paths.length === 1) {
            controller.preload(neighbors)
        }
    }

    /// A one-line permission read-out. Unix keeps the mode in the low bits and
    /// resolves the names in the properties controller; Windows reports the
    /// DOS flags, which is the whole model it has.
    function permissionSummary(): string {
        if (detailsController.platformKind === "unix") {
            const mode = (detailsController.mode & 0o7777).toString(8)
            return "0" + ("000" + mode).slice(-4)
        }
        if (detailsController.platformKind === "windows") {
            const flags = []
            if (detailsController.readOnly)
                flags.push("R")
            if (detailsController.hidden)
                flags.push("H")
            if (detailsController.archive)
                flags.push("A")
            if (detailsController.system)
                flags.push("S")
            return flags.join(" ")
        }
        return ""
    }

    function ownerSummary(): string {
        if (detailsController.platformKind !== "unix")
            return ""
        if (detailsController.userName === "" && detailsController.groupName === "")
            return ""
        return detailsController.userName + ":" + detailsController.groupName
    }

    function signatureStatusText(): string {
        switch (detailsController.signatureStatus) {
        case "valid": return qsTr("有效")
        case "unsigned": return qsTr("未签名")
        case "untrusted": return qsTr("不受信任")
        case "invalid": return qsTr("无效")
        }
        return detailsController.signatureStatus
    }

    function signatureSummary(): string {
        if (!detailsController.signatureSupported || controller.isDirectory
                || controller.remote || detailsController.signatureStatus === "")
            return ""
        const status = root.signatureStatusText()
        if (detailsController.signatureSigner !== "")
            return status + " · " + detailsController.signatureSigner
        return status
    }

    function copyChecksum(algorithm: string, value: string): void {
        if (value === "")
            return
        if (Workspace.copyText(value))
            root.copiedAlgorithm = algorithm
    }

    function toggleVerifyPanel(): void {
        root.verifyExpanded = !root.verifyExpanded
        if (root.verifyExpanded && !detailsController.hashDone && !detailsController.hashing)
            detailsController.startHashing()
    }

    /// The same ladder `dae-qt::format::size_with()` draws, in the units the
    /// user chose. Only the directory summary needs it in QML: every row size
    /// was already formatted by the backend.
    function sizeText(bytes: real): string {
        if (bytes < 0)
            return ""
        const decimal = ExplorerPrefs.sizeUnits !== "binary"
        const base = decimal ? 1000 : 1024
        const labels = decimal
            ? ["B", "KB", "MB", "GB", "TB"] : ["B", "KiB", "MiB", "GiB", "TiB"]
        if (bytes < base)
            return bytes + " B"
        let value = bytes
        let unit = 0
        while (value >= base && unit + 1 < labels.length) {
            value /= base
            unit += 1
        }
        return value.toFixed(1) + " " + labels[unit]
    }

    function measureDirectorySize(): void {
        if (root.directoryPath === "" || root.directoryRemote || root.measuring)
            return
        root.measuring = true
        Workspace.measureFolders([root.directoryPath])
    }

    function showTrash(item: var): void {
        previewOpenTimer.stop()
        pendingPreviewPath = ""
        previewPath = ""
        paths = []
        breakdown = ""
        trashItem = item && item.name !== undefined && item.name !== "" ? item : null
        controller.clear()
    }

    function clear(): void {
        showPaths([])
    }

    function archiveRowGlyph(isDir: bool, category: string): string {
        if (isDir)
            return "folder"
        switch (category) {
        case "image":
        case "code":
        case "archive":
        case "text":
        case "link":
            return category
        case "video":
        case "audio":
            return "media"
        case "executable":
            return "exe"
        default:
            return "file"
        }
    }

    function archiveSummaryText(): string {
        if (controller.archiveEncrypted)
            return qsTr("已加密")
        if (controller.archiveError !== "")
            return qsTr("无法预览")
        const folders = controller.archiveFolderCount
        const files = controller.archiveFileCount
        if (folders === 0 && files === 0)
            return qsTr("空压缩包")
        const parts = []
        if (folders > 0)
            parts.push(qsTr("%n 个文件夹", "", folders))
        if (files > 0)
            parts.push(qsTr("%n 个文件", "", files))
        if (controller.archiveTotalText !== "")
            parts.push(controller.archiveTotalText)
        return parts.join(" · ")
    }

    /// Scrolls the column by `dy` pixels. The quick-preview overlay maps its
    /// arrow and page keys here: in the docked pane the flickable is reachable
    /// with the pointer, but an overlay that traps focus has to move it too.
    function scrollBy(dy: real): void {
        if (root.showsNativePreview)
            return
        if (root.showsDocument) {
            documentView.scrollBy(dy)
            return
        }
        const inner = root.showsMarkdown ? markdownList
            : (root.showsRich ? richScroller
                : (root.showsText ? plainScroller
                    : (root.showsOffice ? officeScroller
                        : (root.showsArchive ? archiveList : null))))
        if (inner !== null && inner.contentHeight > inner.height + 1) {
            const innerMax = Math.max(0, inner.contentHeight - inner.height)
            inner.contentY = Math.max(0, Math.min(innerMax, inner.contentY + dy))
            return
        }
        const maximum = Math.max(0, scroller.contentHeight - scroller.height)
        scroller.contentY = Math.max(0, Math.min(maximum, scroller.contentY + dy))
    }

    function pageBy(direction: int): void {
        if (root.showsNativePreview)
            return
        if (root.showsDocument) {
            documentView.pageBy(direction)
            return
        }
        root.scrollBy(direction * root.height * 0.8)
    }

    PreviewController {
        id: controller
    }

    MarkdownModel {
        id: markdownModel
    }

    /// Details is a second read of the same entry, and it is the properties
    /// controller rather than a copy: the created time, the mode and the owner
    /// are the answers the properties dialog already knows how to get.
    PropertiesController {
        id: detailsController
    }

    /// The tags of the selection: for one entry its own, for several the ones
    /// they all share. Re-read whenever a write lands, so a chip toggled here
    /// is reflected without reopening the pane.
    readonly property var currentTags: {
        if (root.tagRevision >= 0 && root.paths.length > 0) {
            try {
                return JSON.parse(TagStore.commonTagsJson(root.paths))
            } catch (error) {
                return []
            }
        }
        return []
    }
    readonly property var allTags: {
        try {
            return JSON.parse(TagStore.tagsJson)
        } catch (error) {
            return []
        }
    }
    readonly property string multiSize: root.paths.length > 1
        ? Workspace.selectionSizeText(root.paths) : ""

    Rectangle {
        anchors.fill: parent
        color: root.panelColor

        Rectangle {
            anchors.left: parent.left
            anchors.top: parent.top
            anchors.bottom: parent.bottom
            width: Theme.ruleWidth(Screen.devicePixelRatio)
            visible: !root.plate
            color: root.hairline
        }
    }

    Item {
        id: header
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        height: Theme.controlLg

        Rectangle {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.bottom: parent.bottom
            anchors.leftMargin: 14
            height: Theme.ruleWidth(Screen.devicePixelRatio)
            color: root.hairline
        }

        Text {
            x: 14
            anchors.verticalCenter: parent.verticalCenter
            text: qsTr("检查器")
            color: root.faintColor
            font.family: Theme.uiFamily
            font.pixelSize: Theme.typeCaption
            font.weight: Font.Medium
        }

        /// The pane keeps the previous entry on screen while the next one
        /// loads, so the wait is reported here instead of collapsing the
        /// content and then expanding it again.
        Row {
            anchors.right: closeButton.left
            anchors.rightMargin: 12
            anchors.verticalCenter: parent.verticalCenter
            visible: controller.loading && !root.empty
            spacing: 6

            M3Loader {
                anchors.verticalCenter: parent.verticalCenter
                width: 18
                height: 18
                contained: true
                running: controller.loading
            }
            Text {
                anchors.verticalCenter: parent.verticalCenter
                text: qsTr("读取中…")
                color: root.faintColor
                font.pixelSize: Theme.typeCaption
            }
        }

        Item {
            id: closeButton
            anchors.right: parent.right
            anchors.rightMargin: 8
            anchors.verticalCenter: parent.verticalCenter
            width: Theme.controlSm
            height: Theme.controlSm

            Accessible.role: Accessible.Button
            Accessible.name: qsTr("关闭检查器")

            activeFocusOnTab: true
            Keys.onReturnPressed: { closeInspectorRipple.pulse(); root.closeRequested() }
            Keys.onSpacePressed: { closeInspectorRipple.pulse(); root.closeRequested() }

            Rectangle {
                id: closeInspectorPlate
                anchors.fill: parent
                radius: closeMouse.pressed ? Theme.radiusButtonPress : height / 2
                color: closeMouse.pressed ? Theme.ripple
                    : (closeMouse.containsMouse ? Theme.hover : "transparent")
                border.width: closeButton.activeFocus ? 2 : 0
                border.color: Theme.accent

                Behavior on color {
                    enabled: Theme.motion
                    ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                }
                Behavior on radius {
                    enabled: Theme.motion
                    SpringAnimation { spring: Theme.springSpatialFast; damping: Theme.dampSpatialFast; epsilon: 0.25 }
                }

                InkRipple { id: closeInspectorRipple; radius: closeInspectorPlate.radius }
            }

            Glyph {
                anchors.centerIn: parent
                width: 13
                height: 13
                kind: "close"
                tint: closeMouse.containsMouse ? root.textColor : root.faintColor
            }

            ToolTip { text: qsTr("关闭检查器 (Ctrl+I)") }

            MouseArea {
                id: closeMouse
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onPressed: function (mouse) { closeInspectorRipple.burst(mouse.x, mouse.y) }
                onReleased: closeInspectorRipple.release()
                onCanceled: closeInspectorRipple.release()
                onClicked: root.closeRequested()
            }
        }
    }

    Flickable {
        id: scroller
        visible: !root.showsNativePreview
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: header.bottom
        anchors.bottom: parent.bottom
        contentWidth: width
        contentHeight: content.height + 28
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        /// §8.3: the inspector is one stop in the F6 ring, so it has to be
        /// able to hold focus; its own rows are text, so the scroller is the
        /// stop and the arrow keys scroll it.
        activeFocusOnTab: true
        Keys.onUpPressed: function (event) {
            scroller.contentY = Math.max(0, scroller.contentY - 40)
            event.accepted = true
        }
        Keys.onDownPressed: function (event) {
            scroller.contentY = Math.min(
                Math.max(0, scroller.contentHeight - scroller.height),
                scroller.contentY + 40)
            event.accepted = true
        }
        Keys.onPressed: function (event) {
            if (event.key === Qt.Key_PageUp) {
                scroller.contentY = Math.max(0, scroller.contentY - scroller.height)
                event.accepted = true
            } else if (event.key === Qt.Key_PageDown) {
                scroller.contentY = Math.min(
                    Math.max(0, scroller.contentHeight - scroller.height),
                    scroller.contentY + scroller.height)
                event.accepted = true
            }
        }

        Column {
            id: content
            x: 14
            y: 14
            width: scroller.width - 28
            spacing: 12

            // ── No selection: the directory on screen ─────────────────────
            Column {
                width: parent.width
                spacing: 12
                visible: root.directoryState

                Text {
                    width: parent.width
                    text: root.directoryName
                    color: root.textColor
                    font.family: Theme.uiFamily
                    font.pixelSize: Theme.typeHeading
                    font.weight: Font.Medium
                    wrapMode: Text.Wrap
                    textFormat: Text.PlainText
                }

                Text {
                    width: parent.width
                    text: root.directoryPath
                    color: root.faintColor
                    font.family: Theme.monoFamily
                    font.pixelSize: Theme.typeCaption
                    elide: Text.ElideMiddle
                    textFormat: Text.PlainText
                }

                Column {
                    width: parent.width
                    visible: root.listing !== null

                    MetaRow {
                        width: content.width
                        key: qsTr("项数")
                        value: root.directoryLoading
                            ? qsTr("读取中…") : qsTr("%n 项", "", root.directoryItems)
                    }
                }

                Text {
                    width: parent.width
                    visible: root.listing !== null && !root.directoryLoading
                    text: qsTr("类型分布")
                    color: root.faintColor
                    font.family: Theme.uiFamily
                    font.pixelSize: Theme.typeCaption
                }

                Column {
                    width: parent.width
                    visible: root.listing !== null && !root.directoryLoading
                        && (root.directoryFolders > 0 || root.directoryFamilies.length > 0)

                    MetaRow {
                        width: content.width
                        visible: root.directoryFolders > 0
                        key: Localize.familyName("folder")
                        value: root.directoryFolders
                    }

                    Repeater {
                        model: root.directoryFamilies

                        MetaRow {
                            width: content.width
                            required property var modelData
                            key: Localize.familyName(modelData.id)
                            value: modelData.count
                        }
                    }
                }

                Text {
                    width: parent.width
                    visible: root.listing !== null && !root.directoryLoading
                        && root.directoryFolders === 0 && root.directoryFamilies.length === 0
                        && !root.directoryFiltered
                    text: qsTr("空文件夹")
                    color: root.faintColor
                    font.pixelSize: Theme.typeCaption
                }

                Text {
                    width: parent.width
                    visible: root.listing !== null && !root.directoryLoading
                        && root.directoryItems === 0 && root.directoryFiltered
                    text: qsTr("筛选后没有可见项目")
                    color: root.faintColor
                    font.pixelSize: Theme.typeCaption
                    wrapMode: Text.Wrap
                }

                Column {
                    width: parent.width
                    visible: root.listing !== null

                    MetaRow {
                        width: content.width
                        key: qsTr("总大小")
                        value: root.measuring
                            ? qsTr("正在计算…")
                            : root.sizeText(root.directorySizeBytes)
                        actionLabel: !root.measuring && root.directorySizeBytes < 0
                            && !root.directoryRemote ? qsTr("计算") : ""
                        onActionClicked: root.measureDirectorySize()
                    }

                    MetaRow {
                        width: content.width
                        visible: !root.measuring && root.directoryAllocatedBytes >= 0
                        key: qsTr("实际占用")
                        value: root.sizeText(root.directoryAllocatedBytes)
                    }

                    /// Only when there is a repository: a key with no value
                    /// read as a row that had failed to load.
                    MetaRow {
                        width: content.width
                        visible: root.directoryGitRoot !== ""
                        key: "Git"
                        value: root.directoryGitBranch
                    }
                }
            }

            // ── No selection in the recycle bin ───────────────────────────
            Column {
                width: parent.width
                spacing: 12
                visible: root.trashState

                Text {
                    width: parent.width
                    text: qsTr("回收站")
                    color: root.textColor
                    font.family: Theme.uiFamily
                    font.pixelSize: Theme.typeHeading
                    font.weight: Font.Medium
                }

                Column {
                    width: parent.width

                    MetaRow {
                        width: content.width
                        key: qsTr("项数")
                        value: qsTr("%n 项", "", root.trashCount)
                    }
                }

                Text {
                    width: parent.width
                    text: qsTr("选中项目查看原位置")
                    color: root.faintColor
                    font.pixelSize: Theme.typeCaption
                    wrapMode: Text.Wrap
                }
            }

            // ── A recycle-bin row ─────────────────────────────────────────
            Column {
                width: parent.width
                spacing: 12
                visible: root.trashItem !== null

                Column {
                    width: parent.width
                    spacing: 3

                    Text {
                        width: parent.width
                        text: root.trashItem !== null ? root.trashItem.name : ""
                        color: root.textColor
                        font.pixelSize: Theme.typeHeading
                        font.weight: Font.Medium
                        wrapMode: Text.Wrap
                        textFormat: Text.PlainText
                    }

                    Text {
                        width: parent.width
                        text: root.trashItem !== null ? root.trashItem.originalParent : ""
                        color: root.faintColor
                        font.family: Theme.monoFamily
                        font.pixelSize: Theme.typeCaption
                        elide: Text.ElideMiddle
                        textFormat: Text.PlainText
                    }
                }

                Column {
                    width: parent.width

                    Repeater {
                        model: root.trashItem !== null
                            ? [
                                [qsTr("类型"), root.trashItem.isDir ? qsTr("文件夹") : qsTr("文件")],
                                [qsTr("大小"), root.trashItem.sizeText],
                                [qsTr("原位置"), root.trashItem.originalParent],
                                [qsTr("删除时间"), root.trashItem.deletedText]
                            ]
                            : []

                        MetaRow {
                            width: content.width
                            required property var modelData
                            key: modelData[0]
                            value: modelData[1]
                        }
                    }
                }
            }

            // ── Several selected: 3 items · 56.6 KB ───────────────────────
            Column {
                width: parent.width
                spacing: 12
                visible: root.multi

                Text {
                    width: parent.width
                    text: root.multiSize !== ""
                        ? qsTr("%n 项", "", root.paths.length) + " · " + root.multiSize
                        : qsTr("%n 项", "", root.paths.length)
                    color: root.textColor
                    font.family: Theme.uiFamily
                    font.pixelSize: Theme.typeHeading
                    font.weight: Font.Medium
                    font.features: { "tnum": 1 }
                    wrapMode: Text.Wrap
                    Accessible.role: Accessible.StaticText
                    Accessible.name: qsTr("已选 %n 项", "", root.paths.length)
                }

                Text {
                    width: parent.width
                    visible: root.selectionFamilies.length > 0
                        || root.selectionFolders > 0
                    text: qsTr("类型分布")
                    color: root.faintColor
                    font.family: Theme.uiFamily
                    font.pixelSize: Theme.typeCaption
                }

                Column {
                    width: parent.width
                    visible: root.selectionFamilies.length > 0
                        || root.selectionFolders > 0

                    MetaRow {
                        width: content.width
                        visible: root.selectionFolders > 0
                        key: Localize.familyName("folder")
                        value: root.selectionFolders
                    }

                    Repeater {
                        model: root.selectionFamilies

                        MetaRow {
                            width: content.width
                            required property var modelData
                            key: Localize.familyName(modelData.id)
                            value: modelData.count
                        }
                    }
                }

                TagFlow {
                }

                Text {
                    width: parent.width
                    visible: root.currentTags.length === 0
                    text: qsTr("没有共同标签")
                    color: root.faintColor
                    font.pixelSize: Theme.typeCaption
                }
            }

            // ── One entry ─────────────────────────────────────────────────
            Column {
                width: parent.width
                spacing: 12
                visible: root.single

                // High-fidelity document viewer (PDF and converted Office
                // documents): renders real layout, fonts, images, charts and
                // slide decks at physical device pixels.
                DocumentPreview {
                    id: documentView
                    visible: root.showsDocument
                    width: parent.width
                    height: root.contentWellHeight
                    pdfPath: controller.documentPdfPath
                    documentKind: controller.documentKind
                    pageCount: controller.documentPageCount
                    pageSizesJson: controller.documentPageSizesJson
                    revision: controller.documentRevision
                    dark: root.dark
                    plate: root.plate
                    accent: root.accent
                    hasTextFallback: controller.hasOffice
                    docLoading: controller.documentLoading
                    onRequestTextMode: root.forceOfficeText = true
                }

                // Encrypted / unreadable document notice when conversion failed
                // cleanly with a specific reason.
                Rectangle {
                    visible: root.showsDocumentError
                    width: parent.width
                    height: root.wellHeight
                    radius: Theme.radiusMd
                    color: root.wellColor
                    clip: true

                    Column {
                        anchors.centerIn: parent
                        width: parent.width - 32
                        spacing: 8

                        FileIcon {
                            anchors.horizontalCenter: parent.horizontalCenter
                            edge: 56
                            category: detailsController.category !== ""
                                ? detailsController.category : "pdf"
                            path: controller.path
                            outline: Theme.inkTertiary
                        }

                        Text {
                            width: parent.width
                            horizontalAlignment: Text.AlignHCenter
                            text: Localize.message(controller.documentError)
                            color: root.mutedColor
                            font.pixelSize: Theme.typeCaption
                            wrapMode: Text.Wrap
                        }
                    }
                }

                // High-resolution image preview with EXIF orientation, mipmap
                // filtering, vector SVG rasterization, and Ctrl+wheel / button zoom.
                Rectangle {
                    id: thumbnailCard
                    visible: root.showsThumbnail
                    width: parent.width
                    height: root.contentWellHeight
                    radius: Theme.radiusMd
                    color: root.wellColor
                    clip: true

                    /// True while the card has a frame to paint: the current
                    /// source as soon as it is ready, or the previous one while
                    /// the next is still decoding (`retainWhileLoading`).
                    readonly property bool showsImage: thumbnail.status === Image.Ready
                        || (thumbnail.status === Image.Loading && thumbnail.hadImage)
                    readonly property real fitWidth: Math.max(40, width - 16)
                    readonly property real fitHeight: Math.max(40, height - 16)
                    readonly property int nativeW: controller.imageNativeWidth > 0
                        ? controller.imageNativeWidth
                        : (thumbnail.implicitWidth > 0 ? thumbnail.implicitWidth : 0)
                    readonly property int nativeH: controller.imageNativeHeight > 0
                        ? controller.imageNativeHeight
                        : (thumbnail.implicitHeight > 0 ? thumbnail.implicitHeight : 0)

                    Flickable {
                        id: imageFlick
                        anchors.fill: parent
                        clip: true
                        boundsBehavior: Flickable.StopAtBounds
                        interactive: root.imageZoom > 1.01
                        contentWidth: Math.max(width, Math.round(thumbnailCard.fitWidth * root.imageZoom) + 16)
                        contentHeight: Math.max(height, Math.round(thumbnailCard.fitHeight * root.imageZoom) + 16)

                        WheelHandler {
                            acceptedModifiers: Qt.ControlModifier
                            acceptedDevices: PointerDevice.Mouse | PointerDevice.TouchPad
                            onWheel: function (event) {
                                const step = event.angleDelta.y > 0 ? 0.25 : -0.25
                                root.imageZoom = Math.max(1.0, Math.min(4.0, Math.round((root.imageZoom + step) * 20) / 20))
                                event.accepted = true
                            }
                        }

                        MouseArea {
                            anchors.fill: parent
                            acceptedButtons: Qt.LeftButton
                            Accessible.ignored: true
                            onDoubleClicked: {
                                root.imageZoom = root.imageZoom > 1.05 ? 1.0 : 2.0
                                imageFlick.contentX = 0
                                imageFlick.contentY = 0
                            }
                        }

                        Item {
                            width: imageFlick.contentWidth
                            height: imageFlick.contentHeight

                            Image {
                                id: thumbnail
                                anchors.centerIn: parent
                                width: Math.round(thumbnailCard.fitWidth * root.imageZoom)
                                height: Math.round(thumbnailCard.fitHeight * root.imageZoom)
                                source: root.imagePreviewSource
                                sourceSize: controller.imageIsVector
                                    ? Qt.size(
                                        Math.min(4096, Math.max(256, Math.ceil(width * root.previewDpr / 64) * 64)),
                                        Math.min(4096, Math.max(256, Math.ceil(height * root.previewDpr / 64) * 64)))
                                    : Qt.size(0, 0)
                                fillMode: Image.PreserveAspectFit
                                autoTransform: true
                                mipmap: true
                                smooth: true
                                asynchronous: true
                                cache: false
                                retainWhileLoading: true
                                visible: thumbnailCard.showsImage

                                property bool hadImage: false
                                onStatusChanged: if (status === Image.Ready) hadImage = true
                                onSourceChanged: if (source === "") hadImage = false
                            }
                        }
                    }

                    // Lightweight resolution / zoom pill on ready images.
                    Rectangle {
                        visible: thumbnailCard.showsImage && thumbnailCard.nativeW > 0 && thumbnailCard.nativeH > 0
                        anchors.right: parent.right
                        anchors.bottom: parent.bottom
                        anchors.margins: 8
                        radius: height / 2
                        height: 22
                        width: imageInfoRow.implicitWidth + 14
                        color: root.dark ? "#cc101216" : "#ddeef1f5"
                        border.width: Theme.ruleWidth(root.previewDpr)
                        border.color: Theme.glassEdge

                        Row {
                            id: imageInfoRow
                            anchors.centerIn: parent
                            spacing: 6

                            Text {
                                anchors.verticalCenter: parent.verticalCenter
                                text: thumbnailCard.nativeW + " × " + thumbnailCard.nativeH
                                    + (root.imageZoom > 1.01 ? " · " + Math.round(root.imageZoom * 100) + "%" : "")
                                color: root.dark ? "#e6e9ef" : "#22262e"
                                font.family: Theme.monoFamily
                                font.pixelSize: Theme.typeMicro
                                font.features: { "tnum": 1 }
                            }

                            Text {
                                visible: root.imageZoom > 1.01
                                anchors.verticalCenter: parent.verticalCenter
                                text: qsTr("复位")
                                color: root.accent
                                font.pixelSize: Theme.typeMicro

                                MouseArea {
                                    anchors.fill: parent
                                    cursorShape: Qt.PointingHandCursor
                                    Accessible.role: Accessible.Button
                                    Accessible.name: qsTr("复位图片缩放")
                                    onClicked: {
                                        root.imageZoom = 1.0
                                        imageFlick.contentX = 0
                                        imageFlick.contentY = 0
                                    }
                                }
                            }
                        }
                    }

                    // Conversion-in-progress indicator when a PDF preview of an
                    // Office document is still rendering in the background.
                    Rectangle {
                        visible: controller.documentLoading
                        anchors.horizontalCenter: parent.horizontalCenter
                        anchors.top: parent.top
                        anchors.topMargin: 10
                        height: 32
                        width: docLoadThumbRow.implicitWidth + 16
                        radius: height / 2
                        color: root.dark ? "#ee1f2329" : "#f2ffffff"
                        border.width: Theme.ruleWidth(root.previewDpr)
                        border.color: Theme.glassEdge

                        Row {
                            id: docLoadThumbRow
                            anchors.centerIn: parent
                            spacing: 8
                            M3Loader {
                                anchors.verticalCenter: parent.verticalCenter
                                width: 22
                                height: 22
                                contained: true
                                running: controller.documentLoading
                            }
                            Text {
                                anchors.verticalCenter: parent.verticalCenter
                                text: qsTr("正在渲染完整版面…")
                                color: root.textColor
                                font.pixelSize: Theme.typeCaption
                                font.weight: Font.Medium
                            }
                        }
                    }

                    // Material 2026 Wrapped contained loading indicator for slow
                    // or large images — delayed slightly so fast local files
                    // never flash.
                    Column {
                        id: imageLoadingOverlay
                        property bool showDelayed: false
                        anchors.centerIn: parent
                        visible: thumbnail.status === Image.Loading && imageLoadingOverlay.showDelayed
                        spacing: 10

                        Timer {
                            interval: 160
                            repeat: false
                            running: thumbnail.status === Image.Loading
                            onTriggered: imageLoadingOverlay.showDelayed = true
                        }
                        Connections {
                            target: thumbnail
                            function onStatusChanged(): void {
                                if (thumbnail.status !== Image.Loading)
                                    imageLoadingOverlay.showDelayed = false
                            }
                        }

                        M3Loader {
                            anchors.horizontalCenter: parent.horizontalCenter
                            width: 48
                            height: 48
                            contained: true
                            running: imageLoadingOverlay.visible
                        }

                        Rectangle {
                            visible: !thumbnailCard.showsImage
                            anchors.horizontalCenter: parent.horizontalCenter
                            height: 24
                            width: imgLoadLabel.implicitWidth + 16
                            radius: height / 2
                            color: root.dark ? "#cc1f2329" : "#ddedf2fa"

                            Text {
                                id: imgLoadLabel
                                anchors.centerIn: parent
                                text: qsTr("正在加载高清图片…")
                                color: root.mutedColor
                                font.pixelSize: Theme.typeCaption
                            }
                        }
                    }
                    Text {
                        anchors.centerIn: parent
                        visible: !thumbnailCard.showsImage && thumbnail.status === Image.Error
                        text: qsTr("无法生成缩略图")
                        color: root.faintColor
                        font.pixelSize: Theme.typeCaption
                    }
                }

                // Office documents: the extracted body of a .docx/.xlsx/.pptx,
                // shown while the full page render is preparing, when toggled
                // explicitly, or when no converter is installed.
                Rectangle {
                    id: officeCard

                    visible: root.showsOffice
                    width: parent.width
                    height: root.contentWellHeight
                    radius: Theme.radiusMd
                    color: root.wellColor
                    clip: true

                    Rectangle {
                        id: officeBanner
                        visible: (controller.documentLoading && controller.hasOffice)
                            || (controller.hasDocument && root.forceOfficeText)
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: parent.top
                        height: controller.documentLoading ? 38 : 30
                        color: Theme.surfaceContainerHigh

                        Row {
                            anchors.left: parent.left
                            anchors.leftMargin: 10
                            anchors.verticalCenter: parent.verticalCenter
                            anchors.verticalCenterOffset: controller.documentLoading ? -2 : 0
                            spacing: 8

                            M3Loader {
                                visible: controller.documentLoading
                                anchors.verticalCenter: parent.verticalCenter
                                width: 24
                                height: 24
                                contained: true
                                running: visible
                            }

                            Text {
                                anchors.verticalCenter: parent.verticalCenter
                                text: controller.documentLoading
                                    ? qsTr("正在渲染完整版面，先显示文本内容…")
                                    : qsTr("当前显示提取的纯文本")
                                color: controller.documentLoading ? root.textColor : root.mutedColor
                                font.pixelSize: Theme.typeCaption
                                font.weight: controller.documentLoading ? Font.Medium : Font.Normal
                            }
                        }

                        Text {
                            visible: (controller.hasDocument || root.nativeAvailableForCurrent)
                                && root.forceOfficeText
                            anchors.right: parent.right
                            anchors.rightMargin: 10
                            anchors.verticalCenter: parent.verticalCenter
                            text: qsTr("返回版面预览")
                            color: root.accent
                            font.pixelSize: Theme.typeMicro
                            font.weight: Font.Medium

                            MouseArea {
                                anchors.fill: parent
                                anchors.margins: -4
                                cursorShape: Qt.PointingHandCursor
                                Accessible.role: Accessible.Button
                                Accessible.name: qsTr("返回版面预览")
                                onClicked: root.forceOfficeText = false
                            }
                        }

                        M3Progress {
                            visible: controller.documentLoading
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.bottom: parent.bottom
                            indeterminate: true
                            wavy: true
                            thickness: 3
                            height: 6
                        }

                        Rectangle {
                            visible: !controller.documentLoading
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.bottom: parent.bottom
                            height: Theme.ruleWidth(root.previewDpr)
                            color: root.hairline
                        }
                    }

                    // Legacy Office (.doc/.ppt/.xls) and OpenDocument formats
                    // have no text fallback, so show the Material 2026 Wrapped
                    // contained loading indicator while the PDF renders.
                    Column {
                        anchors.centerIn: parent
                        width: Math.min(parent.width - 32, 220)
                        visible: controller.documentLoading && !controller.hasOffice
                        spacing: 12

                        M3Loader {
                            anchors.horizontalCenter: parent.horizontalCenter
                            width: 48
                            height: 48
                            contained: true
                            running: visible
                        }

                        Text {
                            anchors.horizontalCenter: parent.horizontalCenter
                            text: qsTr("正在渲染完整版面")
                            color: root.textColor
                            font.family: Theme.uiFamily
                            font.pixelSize: Theme.typeBody
                            font.weight: Font.Medium
                        }

                        Text {
                            anchors.horizontalCenter: parent.horizontalCenter
                            text: qsTr("大文件可能需要几秒钟")
                            color: root.faintColor
                            font.pixelSize: Theme.typeCaption
                        }

                        M3Progress {
                            anchors.horizontalCenter: parent.horizontalCenter
                            width: Math.min(148, parent.width)
                            indeterminate: true
                            wavy: true
                            thickness: 4
                        }
                    }

                    Flickable {
                        id: officeScroller
                        visible: !(controller.documentLoading && !controller.hasOffice)
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: officeBanner.visible ? officeBanner.bottom : parent.top
                        anchors.bottom: parent.bottom
                        anchors.margins: 1
                        contentWidth: width
                        contentHeight: officeText.contentHeight + 16
                        clip: true
                        boundsBehavior: Flickable.StopAtBounds

                        TextEdit {
                            id: officeText

                            x: 12
                            y: 10
                            width: parent.width - 24
                            height: Math.max(contentHeight, parent.height - 20)
                            readOnly: true
                            selectByMouse: true
                            text: controller.hasOffice ? controller.officeHtml
                                                       : Localize.message(controller.officeError)
                            color: root.textColor
                            selectionColor: root.accent
                            selectedTextColor: Theme.inkOnAccent
                            font.pixelSize: Theme.typeCaption
                            textFormat: controller.hasOffice ? TextEdit.RichText
                                                             : TextEdit.PlainText
                            wrapMode: TextEdit.Wrap

                            Accessible.role: Accessible.StaticText
                            Accessible.name: qsTr("文档预览")
                            Accessible.description: controller.hasOffice
                                ? qsTr("Office 文档正文") : Localize.message(controller.officeError)
                        }
                    }

                    Text {
                        anchors.right: parent.right
                        anchors.bottom: parent.bottom
                        anchors.margins: 6
                        visible: controller.hasOffice && controller.officeTruncated
                        text: qsTr("内容过长，仅显示开头部分")
                        color: root.faintColor
                        font.pixelSize: Theme.typeCaption
                    }
                }

                // Compact toolbar for structured preview toggle & light editing
                Row {
                    width: parent.width
                    spacing: 6
                    visible: root.single && (controller.structuredKind !== "" || controller.canEdit)

                    M3Chip {
                        visible: controller.structuredKind !== "" && !root.editingText
                        label: controller.structuredKind === "table" ? qsTr("表格") : qsTr("结构树")
                        active: root.structuredViewMode === "structured"
                        checkWhenActive: false
                        onClicked: root.structuredViewMode = "structured"
                    }

                    M3Chip {
                        visible: controller.structuredKind !== "" && !root.editingText
                        label: qsTr("源码")
                        active: root.structuredViewMode === "raw"
                        checkWhenActive: false
                        onClicked: root.structuredViewMode = "raw"
                    }

                    Item {
                        width: Math.max(4, parent.width - 230)
                        height: 1
                        visible: !root.editingText
                    }

                    M3Button {
                        variant: "tonal"
                        size: "sm"
                        visible: controller.canEdit && !root.editingText
                        label: qsTr("编辑")
                        onClicked: root.beginEdit()
                    }

                    M3Button {
                        variant: "filled"
                        size: "sm"
                        visible: root.editingText
                        enabled: !controller.editLoading && !controller.editSaving
                        label: controller.editSaving ? qsTr("保存中…") : qsTr("保存")
                        onClicked: root.saveCurrentEdit()
                    }

                    M3Button {
                        variant: "text"
                        size: "sm"
                        visible: root.editingText
                        enabled: !controller.editSaving
                        label: qsTr("取消")
                        onClicked: root.cancelEdit()
                    }

                    Text {
                        anchors.verticalCenter: parent.verticalCenter
                        visible: root.editingText && (root.editDirty || controller.editError !== "")
                        text: controller.editError !== ""
                            ? Localize.message(controller.editError)
                            : qsTr("未保存")
                        color: controller.editError !== "" ? Theme.danger : Theme.warning
                        font.pixelSize: Theme.typeMicro
                        elide: Text.ElideRight
                        width: Math.max(0, parent.width - 150)
                    }
                }

                // In-place quick text / Markdown editor well
                Rectangle {
                    visible: root.editingText
                    width: parent.width
                    height: root.contentWellHeight
                    radius: Theme.radiusMd
                    color: root.wellColor
                    border.width: 1
                    border.color: root.accent
                    clip: true

                    Flickable {
                        id: editScroller
                        anchors.fill: parent
                        anchors.margins: 8
                        contentWidth: width
                        contentHeight: Math.max(height, editArea.contentHeight + 16)
                        clip: true
                        boundsBehavior: Flickable.StopAtBounds

                        TextEdit {
                            id: editArea
                            width: editScroller.width
                            height: Math.max(editScroller.height, contentHeight)
                            color: root.textColor
                            selectionColor: root.accent
                            selectedTextColor: Theme.inkOnAccent
                            font.family: Theme.monoFamily
                            font.pixelSize: Theme.typeCaption
                            wrapMode: TextEdit.Wrap
                            readOnly: controller.editLoading || controller.editSaving
                            Accessible.role: Accessible.EditableText
                            Accessible.name: qsTr("快速编辑文本")
                            onTextChanged: {
                                if (!root.loadingEditContent && root.editingText && !controller.editLoading)
                                    root.editDirty = true
                            }
                            Keys.onPressed: function (event) {
                                if ((event.modifiers & Qt.ControlModifier) && event.key === Qt.Key_S) {
                                    root.saveCurrentEdit()
                                    event.accepted = true
                                } else if (event.key === Qt.Key_Escape) {
                                    root.cancelEdit()
                                    event.accepted = true
                                }
                            }
                        }
                    }

                    Text {
                        anchors.centerIn: parent
                        visible: controller.editLoading
                        text: qsTr("正在加载完整文件…")
                        color: root.faintColor
                        font.pixelSize: Theme.typeCaption
                    }
                }

                // CSV / TSV structured table well
                Rectangle {
                    visible: root.showsTable
                    width: parent.width
                    height: root.contentWellHeight
                    radius: Theme.radiusMd
                    color: root.wellColor
                    clip: true

                    readonly property var headers: root.parsedStructured ? (root.parsedStructured.headers || []) : []
                    readonly property var rows: root.parsedStructured ? (root.parsedStructured.rows || []) : []
                    readonly property int colWidth: 108

                    Flickable {
                        id: structuredTableFlick
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: parent.top
                        anchors.bottom: tableFooter.top
                        contentWidth: Math.max(width, 36 + (root.parsedStructured && root.parsedStructured.headers ? root.parsedStructured.headers.length * 108 : 0))
                        contentHeight: headerRowItem.height + tableRowsList.contentHeight
                        clip: true
                        boundsBehavior: Flickable.StopAtBounds
                        flickableDirection: Flickable.HorizontalAndVerticalFlick

                        Rectangle {
                            id: headerRowItem
                            width: Math.max(structuredTableFlick.width, structuredTableFlick.contentWidth)
                            height: 28
                            color: Theme.inset
                            z: 2

                            Row {
                                anchors.fill: parent

                                Text {
                                    width: 36
                                    height: parent.height
                                    verticalAlignment: Text.AlignVCenter
                                    horizontalAlignment: Text.AlignHCenter
                                    text: "#"
                                    color: root.faintColor
                                    font.family: Theme.monoFamily
                                    font.pixelSize: Theme.typeMicro
                                }

                                Repeater {
                                    model: root.parsedStructured ? (root.parsedStructured.headers || []) : []
                                    delegate: Text {
                                        required property string modelData
                                        width: 108
                                        height: 28
                                        leftPadding: 6
                                        rightPadding: 6
                                        verticalAlignment: Text.AlignVCenter
                                        text: modelData
                                        color: root.textColor
                                        font.pixelSize: Theme.typeMicro
                                        font.weight: Font.DemiBold
                                        elide: Text.ElideRight
                                        textFormat: Text.PlainText
                                    }
                                }
                            }
                        }

                        ListView {
                            id: tableRowsList
                            anchors.top: headerRowItem.bottom
                            anchors.left: parent.left
                            width: headerRowItem.width
                            height: structuredTableFlick.height - headerRowItem.height
                            clip: true
                            boundsBehavior: Flickable.StopAtBounds
                            model: root.parsedStructured ? (root.parsedStructured.rows || []) : []

                            delegate: Rectangle {
                                id: tableRowItem
                                required property int index
                                required property var modelData
                                width: tableRowsList.width
                                height: 24
                                color: tableRowItem.index % 2 === 1 ? Theme.inset : "transparent"

                                Row {
                                    anchors.fill: parent

                                    Text {
                                        width: 36
                                        height: parent.height
                                        verticalAlignment: Text.AlignVCenter
                                        horizontalAlignment: Text.AlignHCenter
                                        text: String(tableRowItem.index + 1)
                                        color: root.faintColor
                                        font.family: Theme.monoFamily
                                        font.pixelSize: Theme.typeMicro
                                    }

                                    Repeater {
                                        model: tableRowItem.modelData
                                        delegate: Text {
                                            required property string modelData
                                            width: 108
                                            height: 24
                                            leftPadding: 6
                                            rightPadding: 6
                                            verticalAlignment: Text.AlignVCenter
                                            text: modelData
                                            color: root.textColor
                                            font.pixelSize: Theme.typeMicro
                                            elide: Text.ElideRight
                                            textFormat: Text.PlainText
                                        }
                                    }
                                }
                            }
                        }
                    }

                    Rectangle {
                        id: tableFooter
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.bottom: parent.bottom
                        height: 24
                        color: Theme.inset

                        Text {
                            anchors.left: parent.left
                            anchors.leftMargin: 8
                            anchors.verticalCenter: parent.verticalCenter
                            text: root.parsedStructured
                                ? qsTr("%1 行 · %2 列").arg(root.parsedStructured.totalRows || 0)
                                    .arg((root.parsedStructured.headers || []).length)
                                    + (root.parsedStructured.truncated ? " · " + qsTr("已截断") : "")
                                : ""
                            color: root.faintColor
                            font.pixelSize: Theme.typeMicro
                        }
                    }
                }

                // JSON / YAML collapsible tree well
                Rectangle {
                    visible: root.showsTree
                    width: parent.width
                    height: root.contentWellHeight
                    radius: Theme.radiusMd
                    color: root.wellColor
                    clip: true

                    Row {
                        id: treeToolbar
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: parent.top
                        anchors.margins: 6
                        height: Theme.controlSm
                        spacing: 6

                        M3TextField {
                            id: treeFilterField
                            width: Math.max(80, parent.width - 110)
                            fieldHeight: Theme.controlSm
                            placeholder: qsTr("筛选键或值")
                            accessibleName: qsTr("筛选结构树")
                            text: root.treeFilterText
                            onEdited: root.treeFilterText = treeFilterField.text
                        }

                        M3Button {
                            variant: "text"
                            size: "sm"
                            label: qsTr("展开")
                            onClicked: root.expandAllTreeNodes()
                        }

                        M3Button {
                            variant: "text"
                            size: "sm"
                            label: qsTr("折叠")
                            onClicked: root.collapseAllTreeNodes()
                        }
                    }

                    ListView {
                        id: treeList
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: treeToolbar.bottom
                        anchors.topMargin: 4
                        anchors.bottom: parent.bottom
                        anchors.bottomMargin: 4
                        clip: true
                        reuseItems: true
                        boundsBehavior: Flickable.StopAtBounds
                        model: root.visibleTreeNodes

                        delegate: Item {
                            id: treeNodeRow
                            required property var modelData
                            readonly property bool isCollapsed: !!root.collapsedTreeIds[modelData.id]

                            width: treeList.width
                            height: 22

                            Row {
                                x: 8 + treeNodeRow.modelData.depth * 14
                                anchors.verticalCenter: parent.verticalCenter
                                width: Math.max(0, parent.width - x - 8)
                                spacing: 4

                                Text {
                                    width: 12
                                    text: treeNodeRow.modelData.hasChildren
                                        ? (treeNodeRow.isCollapsed ? "▸" : "▾") : " "
                                    color: root.faintColor
                                    font.pixelSize: Theme.typeMicro
                                    horizontalAlignment: Text.AlignHCenter
                                }

                                Text {
                                    text: treeNodeRow.modelData.key + ":"
                                    color: root.textColor
                                    font.family: Theme.monoFamily
                                    font.pixelSize: Theme.typeMicro
                                    font.weight: Font.Medium
                                    textFormat: Text.PlainText
                                }

                                Text {
                                    text: treeNodeRow.modelData.preview
                                    color: root.treeTypeColor(treeNodeRow.modelData.valueType)
                                    font.family: Theme.monoFamily
                                    font.pixelSize: Theme.typeMicro
                                    elide: Text.ElideRight
                                    textFormat: Text.PlainText
                                    width: Math.max(0, parent.width - 100)
                                }
                            }

                            MouseArea {
                                anchors.fill: parent
                                enabled: treeNodeRow.modelData.hasChildren
                                cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                                Accessible.role: Accessible.Button
                                Accessible.name: treeNodeRow.modelData.key
                                Accessible.onPressAction: root.toggleTreeNode(treeNodeRow.modelData.id)
                                onClicked: root.toggleTreeNode(treeNodeRow.modelData.id)
                            }
                        }
                    }
                }

                // Font specimen preview well (.ttf / .otf / .ttc / .woff / .woff2)
                Rectangle {
                    id: fontWell
                    visible: root.showsFont
                    width: parent.width
                    height: root.contentWellHeight
                    radius: Theme.radiusMd
                    color: root.wellColor
                    clip: true

                    FontLoader {
                        id: previewFontLoader
                        source: root.showsFont && controller.fontUrl !== "" ? controller.fontUrl : ""
                    }

                    Flickable {
                        anchors.fill: parent
                        anchors.margins: 10
                        contentWidth: width
                        contentHeight: fontCol.implicitHeight + 12
                        clip: true
                        boundsBehavior: Flickable.StopAtBounds

                        Column {
                            id: fontCol
                            width: parent.width
                            spacing: 10

                            Text {
                                width: parent.width
                                text: {
                                    const info = root.parsedFontInfo
                                    if (!info)
                                        return controller.name
                                    return (info.family || controller.name)
                                        + (info.subfamily ? " · " + info.subfamily : "")
                                }
                                color: root.textColor
                                font.pixelSize: Theme.typeTitle
                                font.weight: Font.DemiBold
                                elide: Text.ElideRight
                                textFormat: Text.PlainText
                            }

                            Text {
                                width: parent.width
                                visible: root.parsedFontInfo !== null
                                text: {
                                    const info = root.parsedFontInfo
                                    if (!info)
                                        return ""
                                    const parts = [info.format]
                                    if (info.glyphCount > 0)
                                        parts.push(qsTr("%1 字形").arg(info.glyphCount))
                                    if (info.weightClass > 0)
                                        parts.push("w" + info.weightClass)
                                    if (info.unitsPerEm > 0)
                                        parts.push(info.unitsPerEm + " upm")
                                    if (info.version)
                                        parts.push(info.version)
                                    return parts.join(" · ")
                                }
                                color: root.mutedColor
                                font.pixelSize: Theme.typeMicro
                                wrapMode: Text.Wrap
                                textFormat: Text.PlainText
                            }

                            M3TextField {
                                id: fontSampleField
                                width: parent.width
                                fieldHeight: Theme.controlSm
                                text: root.fontSampleText
                                placeholder: qsTr("输入预览示例文本")
                                accessibleName: qsTr("字体示例文本")
                                onEdited: root.fontSampleText = fontSampleField.text
                            }

                            Text {
                                width: parent.width
                                visible: previewFontLoader.status !== FontLoader.Ready
                                    && controller.fontUrl === ""
                                text: qsTr("当前格式仅显示字体元数据（未检测到 woff2_decompress）")
                                color: root.faintColor
                                font.pixelSize: Theme.typeMicro
                                wrapMode: Text.Wrap
                            }

                            Repeater {
                                model: [14, 20, 28, 40]

                                delegate: Column {
                                    id: fontSizeSample
                                    required property int modelData
                                    width: fontCol.width
                                    spacing: 2

                                    Text {
                                        text: fontSizeSample.modelData + " px"
                                        color: root.faintColor
                                        font.family: Theme.monoFamily
                                        font.pixelSize: Theme.typeMicro
                                    }

                                    Text {
                                        width: parent.width
                                        text: root.fontSampleText
                                        color: root.textColor
                                        font.family: previewFontLoader.status === FontLoader.Ready
                                            ? previewFontLoader.name : Theme.uiFamily
                                        font.pixelSize: fontSizeSample.modelData
                                        wrapMode: Text.Wrap
                                        textFormat: Text.PlainText
                                    }
                                }
                            }

                            Text {
                                width: parent.width
                                text: "ABCDEFGHIJKLMNOPQRSTUVWXYZ\nabcdefghijklmnopqrstuvwxyz\n0123456789 !@#$%^&*()-+=[]{}"
                                color: root.mutedColor
                                font.family: previewFontLoader.status === FontLoader.Ready
                                    ? previewFontLoader.name : Theme.uiFamily
                                font.pixelSize: 16
                                lineHeight: 1.4
                                wrapMode: Text.Wrap
                                textFormat: Text.PlainText
                            }
                        }
                    }
                }

                // Plain text: a line-number gutter and the content, both in the
                // same mono face at the same line height, so the digits line up
                // with the rows they count.
                Rectangle {
                    visible: root.showsText
                    width: parent.width
                    height: root.contentWellHeight
                    radius: Theme.radiusMd
                    color: root.wellColor
                    clip: true

                    Flickable {
                        id: plainScroller
                        anchors.fill: parent
                        anchors.margins: 1
                        contentWidth: Math.max(width, plainRows.implicitWidth)
                        contentHeight: Math.max(height, plainRows.implicitHeight)
                        clip: true
                        boundsBehavior: Flickable.StopAtBounds
                        flickableDirection: Flickable.HorizontalAndVerticalFlick

                        Row {
                            id: plainRows
                            x: 8
                            y: 6
                            spacing: 8

                            Text {
                                width: 24
                                text: root.lineNumbers
                                color: root.faintColor
                                horizontalAlignment: Text.AlignRight
                                font.family: Theme.monoFamily
                                font.pixelSize: Theme.typeCaption
                                lineHeight: Theme.leadingProse
                                font.features: { "tnum": 1 }
                            }

                            // Not elided: the end of a stack trace or a long
                            // path is the part being looked for, so the well
                            // scrolls sideways instead of cutting the line.
                            Text {
                                text: root.plainText
                                color: root.textColor
                                font.family: Theme.monoFamily
                                font.pixelSize: Theme.typeCaption
                                lineHeight: Theme.leadingProse
                                wrapMode: Text.NoWrap
                                textFormat: Text.PlainText
                            }
                        }
                    }

                    Text {
                        anchors.right: parent.right
                        anchors.bottom: parent.bottom
                        anchors.margins: 6
                        visible: controller.truncated || root.plainCapped
                        text: controller.truncated
                            ? qsTr("仅显示前 64 KB")
                            : qsTr("仅显示前 500 行")
                        color: root.faintColor
                        font.pixelSize: Theme.typeCaption
                    }
                }

                // Virtualized Markdown document: parsed into blocks in Rust
                // off the GUI thread, and laid out on demand per visible item
                // so large documents, images, tables and code fences stay
                // responsive while paragraphs wrap to the pane.
                Rectangle {
                    id: markdownCard
                    visible: root.showsMarkdown
                    width: parent.width
                    height: root.contentWellHeight
                    radius: Theme.radiusMd
                    color: root.wellColor
                    clip: true

                    ListView {
                        id: markdownList
                        anchors.fill: parent
                        anchors.topMargin: 1
                        anchors.bottomMargin: 1
                        anchors.leftMargin: 12
                        anchors.rightMargin: 12
                        topMargin: 10
                        bottomMargin: 10
                        spacing: 8
                        clip: true
                        boundsBehavior: Flickable.StopAtBounds
                        reuseItems: true
                        cacheBuffer: 400
                        model: markdownModel

                        delegate: DelegateChooser {
                            id: markdownChooser
                            role: "kind"

                            DelegateChoice {
                                roleValue: "paragraph"

                                Text {
                                    id: mdParagraph
                                    required property string html

                                    width: markdownList.width
                                    text: mdParagraph.html
                                    color: root.textColor
                                    font.family: Theme.uiFamily
                                    font.pixelSize: Theme.typeCaption
                                    lineHeight: 1.5
                                    wrapMode: Text.Wrap
                                    textFormat: Text.RichText
                                    onLinkActivated: function (link) {
                                        root.activateMarkdownLink(link)
                                    }
                                }
                            }

                            DelegateChoice {
                                roleValue: "heading"

                                Text {
                                    id: mdHeading
                                    required property string html
                                    required property int level

                                    width: markdownList.width
                                    text: mdHeading.html
                                    color: root.textColor
                                    font.family: Theme.uiFamily
                                    font.pixelSize: mdHeading.level === 1 ? 18
                                        : mdHeading.level === 2 ? 15.5
                                        : mdHeading.level === 3 ? 13.5
                                        : 12.5
                                    font.weight: Font.DemiBold
                                    lineHeight: 1.3
                                    wrapMode: Text.Wrap
                                    textFormat: Text.RichText
                                    onLinkActivated: function (link) {
                                        root.activateMarkdownLink(link)
                                    }
                                }
                            }

                            DelegateChoice {
                                roleValue: "quote"

                                Item {
                                    id: mdQuoteRow
                                    required property string html
                                    required property int level
                                    readonly property int indent: Math.max(0, mdQuoteRow.level - 1) * 12

                                    width: markdownList.width
                                    height: mdQuoteText.implicitHeight

                                    Rectangle {
                                        x: mdQuoteRow.indent
                                        y: 2
                                        width: 2
                                        height: Math.max(12, mdQuoteText.implicitHeight - 4)
                                        radius: 1
                                        color: root.hairline
                                    }

                                    Text {
                                        id: mdQuoteText
                                        x: mdQuoteRow.indent + 10
                                        width: Math.max(0, mdQuoteRow.width - x)
                                        text: mdQuoteRow.html
                                        color: root.mutedColor
                                        font.family: Theme.uiFamily
                                        font.pixelSize: Theme.typeCaption
                                        lineHeight: 1.5
                                        wrapMode: Text.Wrap
                                        textFormat: Text.RichText
                                        onLinkActivated: function (link) {
                                            root.activateMarkdownLink(link)
                                        }
                                    }
                                }
                            }

                            DelegateChoice {
                                roleValue: "listItem"

                                Item {
                                    id: mdListRow
                                    required property string html
                                    required property int level
                                    required property string marker
                                    readonly property int indent: Math.max(0, mdListRow.level) * 14

                                    width: markdownList.width
                                    height: Math.max(mdMarkerText.implicitHeight, mdListText.implicitHeight)

                                    Text {
                                        id: mdMarkerText
                                        x: mdListRow.indent
                                        width: 18
                                        text: mdListRow.marker
                                        color: mdListRow.marker === "☑" ? root.accent : root.mutedColor
                                        horizontalAlignment: Text.AlignRight
                                        font.family: Theme.uiFamily
                                        font.pixelSize: Theme.typeCaption
                                        lineHeight: 1.5
                                        textFormat: Text.PlainText
                                    }

                                    Text {
                                        id: mdListText
                                        x: mdListRow.indent + 24
                                        width: Math.max(0, mdListRow.width - x)
                                        text: mdListRow.html
                                        color: root.textColor
                                        font.family: Theme.uiFamily
                                        font.pixelSize: Theme.typeCaption
                                        lineHeight: 1.5
                                        wrapMode: Text.Wrap
                                        textFormat: Text.RichText
                                        onLinkActivated: function (link) {
                                            root.activateMarkdownLink(link)
                                        }
                                    }
                                }
                            }

                            DelegateChoice {
                                roleValue: "rule"

                                Item {
                                    width: markdownList.width
                                    height: 9

                                    Rectangle {
                                        anchors.verticalCenter: parent.verticalCenter
                                        width: parent.width
                                        height: Theme.ruleWidth(Screen.devicePixelRatio)
                                        color: root.hairline
                                    }
                                }
                            }

                            DelegateChoice {
                                roleValue: "image"

                                Item {
                                    id: mdImageBox
                                    required property string imageUrl
                                    required property string alt
                                    property bool pooled: false

                                    ListView.onPooled: mdImageBox.pooled = true
                                    ListView.onReused: mdImageBox.pooled = false

                                    width: markdownList.width
                                    height: mdImage.status === Image.Error
                                        ? mdImageAlt.implicitHeight
                                        : (mdImage.sourceSize.width > 0 && mdImage.sourceSize.height > 0
                                            ? Math.max(24, Math.round(mdImage.width
                                                * mdImage.sourceSize.height / mdImage.sourceSize.width))
                                            : 120)

                                    Image {
                                        id: mdImage
                                        visible: status !== Image.Error
                                        width: Math.min(mdImageBox.width,
                                            sourceSize.width > 0 ? sourceSize.width : mdImageBox.width)
                                        height: mdImageBox.height
                                        source: mdImageBox.pooled ? "" : mdImageBox.imageUrl
                                        fillMode: Image.PreserveAspectFit
                                        asynchronous: true
                                        cache: false
                                    }

                                    Text {
                                        id: mdImageAlt
                                        visible: mdImage.status === Image.Error
                                        width: mdImageBox.width
                                        text: mdImageBox.alt !== "" ? mdImageBox.alt : qsTr("图片无法加载")
                                        color: root.faintColor
                                        font.pixelSize: Theme.typeCaption
                                        wrapMode: Text.Wrap
                                        textFormat: Text.PlainText
                                    }
                                }
                            }

                            DelegateChoice {
                                roleValue: "code"

                                Rectangle {
                                    id: codeCard
                                    required property string html
                                    required property string language

                                    width: markdownList.width
                                    height: codeEdit.contentHeight + 16
                                    radius: Theme.radiusSm
                                    color: root.dark ? "#101216" : "#f7f7f9"
                                    border.width: 1
                                    border.color: root.hairline
                                    clip: true

                                    onHtmlChanged: codeFlick.contentX = 0
                                    ListView.onReused: codeFlick.contentX = 0

                                    Flickable {
                                        id: codeFlick
                                        anchors.fill: parent
                                        anchors.margins: 1
                                        contentWidth: Math.max(width, codeEdit.contentWidth + 20)
                                        contentHeight: height
                                        clip: true
                                        boundsBehavior: Flickable.StopAtBounds
                                        flickableDirection: Flickable.HorizontalFlick

                                        WheelHandler {
                                            acceptedModifiers: Qt.ShiftModifier
                                            acceptedDevices: PointerDevice.Mouse | PointerDevice.TouchPad

                                            onWheel: function (event) {
                                                const step = event.pixelDelta.x !== 0
                                                    ? event.pixelDelta.x
                                                    : (event.angleDelta.x !== 0
                                                        ? event.angleDelta.x * 0.4
                                                        : -event.angleDelta.y * 0.4)
                                                const maximum = Math.max(0, codeFlick.contentWidth - codeFlick.width)
                                                codeFlick.contentX = Math.max(0, Math.min(maximum, codeFlick.contentX + step))
                                                event.accepted = true
                                            }
                                        }

                                        TextEdit {
                                            id: codeEdit
                                            Accessible.role: Accessible.StaticText
                                            Accessible.name: codeCard.language !== ""
                                                ? qsTr("代码块：%1").arg(codeCard.language)
                                                : qsTr("代码块")
                                            x: 10
                                            y: 8
                                            width: Math.max(codeFlick.width - 20, codeEdit.contentWidth)
                                            height: Math.max(contentHeight, codeFlick.height - 16)
                                            readOnly: true
                                            selectByMouse: true
                                            text: codeCard.html
                                            color: root.textColor
                                            selectionColor: root.accent
                                            selectedTextColor: Theme.inkOnAccent
                                            font.pixelSize: Theme.typeCaption
                                            textFormat: TextEdit.RichText
                                        }
                                    }

                                    Text {
                                        anchors.right: parent.right
                                        anchors.top: parent.top
                                        anchors.margins: 6
                                        visible: codeCard.language !== ""
                                        text: codeCard.language
                                        color: root.faintColor
                                        font.family: Theme.monoFamily
                                        font.pixelSize: Theme.typeMicro
                                        textFormat: Text.PlainText
                                    }
                                }
                            }

                            DelegateChoice {
                                roleValue: "table"

                                Flickable {
                                    id: tableFlick
                                    required property string html

                                    width: markdownList.width
                                    height: tableText.contentHeight + 4
                                    contentWidth: Math.max(width, tableText.contentWidth)
                                    contentHeight: height
                                    clip: true
                                    boundsBehavior: Flickable.StopAtBounds
                                    flickableDirection: Flickable.HorizontalFlick

                                    onHtmlChanged: tableFlick.contentX = 0
                                    ListView.onReused: tableFlick.contentX = 0

                                    Text {
                                        id: tableText
                                        width: Math.max(tableFlick.width, tableText.contentWidth)
                                        text: tableFlick.html
                                        color: root.textColor
                                        font.family: Theme.uiFamily
                                        font.pixelSize: Theme.typeCaption
                                        textFormat: Text.RichText
                                        onLinkActivated: function (link) {
                                            root.activateMarkdownLink(link)
                                        }
                                    }
                                }
                            }
                        }
                    }

                    ScrollBar {
                        target: markdownList
                        anchors.right: parent.right
                        anchors.rightMargin: 2
                        anchors.top: parent.top
                        anchors.bottom: parent.bottom
                        anchors.topMargin: 4
                        anchors.bottomMargin: 4
                    }

                    Text {
                        anchors.right: parent.right
                        anchors.bottom: parent.bottom
                        anchors.margins: 6
                        visible: controller.truncated
                        text: qsTr("仅显示前 64 KB")
                        color: root.faintColor
                        font.pixelSize: Theme.typeCaption
                    }
                }

                // Highlighted code (and binary hex fallback). They carry their
                // own colours, so they keep the text-edit path instead of the
                // gutter.
                Rectangle {
                    visible: root.showsRich
                    width: parent.width
                    height: root.contentWellHeight
                    radius: Theme.radiusMd
                    color: root.wellColor
                    clip: true

                    Flickable {
                        id: richScroller
                        anchors.fill: parent
                        anchors.margins: 1
                        // Code blocks are laid out `white-space:pre`, so their
                        // width is the longest line's and this is what lets it
                        // be read; Markdown paragraphs still wrap to the pane.
                        contentWidth: Math.max(width, richPreview.contentWidth + 20)
                        contentHeight: Math.max(height, richPreview.contentHeight + 16)
                        clip: true
                        boundsBehavior: Flickable.StopAtBounds
                        flickableDirection: Flickable.HorizontalAndVerticalFlick

                        // Dragging inside a TextEdit selects text, so a mouse
                        // reaches the part of a long line past the edge with
                        // Shift+wheel; touchpads send horizontal deltas and land
                        // here too. Without it the horizontal scroll existed but
                        // no common device could drive it.
                        WheelHandler {
                            acceptedModifiers: Qt.ShiftModifier
                            acceptedDevices: PointerDevice.Mouse | PointerDevice.TouchPad

                            onWheel: function (event) {
                                const step = event.pixelDelta.x !== 0
                                    ? event.pixelDelta.x
                                    : (event.angleDelta.x !== 0
                                        ? event.angleDelta.x * 0.4
                                        : -event.angleDelta.y * 0.4)
                                const maximum = Math.max(0,
                                    richScroller.contentWidth - richScroller.width)
                                richScroller.contentX = Math.max(0,
                                    Math.min(maximum, richScroller.contentX + step))
                                event.accepted = true
                            }
                        }

                        TextEdit {
                            id: richPreview
                            Accessible.role: Accessible.StaticText
                            Accessible.name: qsTr("预览内容")
                            x: 12
                            y: 10
                            width: Math.max(richScroller.width - 24, richPreview.contentWidth)
                            height: Math.max(contentHeight, richScroller.height - 20)
                            readOnly: true
                            selectByMouse: true
                            text: controller.contentHtml
                            color: root.textColor
                            selectionColor: root.accent
                            selectedTextColor: Theme.inkOnAccent
                            font.pixelSize: Theme.typeCaption
                            textFormat: TextEdit.RichText

                            onLinkActivated: function (link) {
                                root.activateMarkdownLink(link)
                            }
                        }
                    }

                    Text {
                        anchors.right: parent.right
                        anchors.bottom: parent.bottom
                        anchors.margins: 6
                        visible: controller.truncated
                        text: qsTr("仅显示前 64 KB")
                        color: root.faintColor
                        font.pixelSize: Theme.typeCaption
                    }
                }

                // A folder: a large mark and how much is in it. The names
                // themselves belong to the listing, not to a 128 dp well.
                Rectangle {
                    visible: root.showsFolder
                    width: parent.width
                    height: root.wellHeight
                    radius: Theme.radiusMd
                    color: root.wellColor
                    clip: true

                    Column {
                        anchors.centerIn: parent
                        spacing: 6

                        FileIcon {
                            anchors.horizontalCenter: parent.horizontalCenter
                            /// §6.3.2: the inspector's well uses the family
                            /// glyph at 64–96 dp, so the preview and the row
                            /// show the same shape at two scales.
                            edge: 72
                            category: "folder"
                            path: root.directoryPath
                            outline: Theme.inkSecondary
                        }

                        Text {
                            anchors.horizontalCenter: parent.horizontalCenter
                            text: controller.loading
                                ? qsTr("读取中…")
                                : (controller.childCount === 0
                                    ? qsTr("空文件夹")
                                    : qsTr("%n 项", "", controller.childCount))
                            color: root.faintColor
                            font.pixelSize: Theme.typeCaption
                            font.features: { "tnum": 1 }
                        }
                    }
                }

                // Archive container: a yazi-style entry tree inside the well so
                // selecting a .zip, .tar, .tar.gz or .7z previews its contents
                // instead of falling back to a hex dump.
                Rectangle {
                    id: archiveCard
                    visible: root.showsArchive
                    width: parent.width
                    height: root.contentWellHeight
                    radius: Theme.radiusMd
                    color: root.wellColor
                    clip: true

                    Item {
                        id: archiveHeader
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: parent.top
                        height: 30

                        Rectangle {
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.bottom: parent.bottom
                            height: Theme.ruleWidth(Screen.devicePixelRatio)
                            color: root.hairline
                        }

                        Row {
                            anchors.left: parent.left
                            anchors.leftMargin: 10
                            anchors.right: archiveBrowseBtn.visible ? archiveBrowseBtn.left : parent.right
                            anchors.rightMargin: 8
                            anchors.verticalCenter: parent.verticalCenter
                            spacing: 6

                            Rectangle {
                                visible: controller.archiveFormat !== ""
                                width: formatLabel.implicitWidth + 10
                                height: 18
                                radius: Theme.radiusXs
                                color: Theme.surfaceContainer
                                anchors.verticalCenter: parent.verticalCenter

                                Text {
                                    id: formatLabel
                                    anchors.centerIn: parent
                                    text: controller.archiveFormat
                                    color: root.mutedColor
                                    font.family: Theme.monoFamily
                                    font.pixelSize: Theme.typeMicro
                                    font.weight: Font.Medium
                                    textFormat: Text.PlainText
                                }
                            }

                            Text {
                                width: Math.max(0, parent.width - (controller.archiveFormat !== "" ? formatLabel.implicitWidth + 16 : 0))
                                anchors.verticalCenter: parent.verticalCenter
                                text: root.archiveSummaryText()
                                color: root.faintColor
                                font.pixelSize: Theme.typeCaption
                                font.features: { "tnum": 1 }
                                elide: Text.ElideRight
                                textFormat: Text.PlainText
                            }
                        }

                        Text {
                            id: archiveBrowseBtn
                            anchors.right: parent.right
                            anchors.rightMargin: 10
                            anchors.verticalCenter: parent.verticalCenter
                            visible: controller.archiveBrowsable && !root.remote
                            text: qsTr("浏览")
                            color: archiveBrowseMouse.containsMouse ? Theme.accentHover : root.accent
                            font.pixelSize: Theme.typeCaption
                            font.weight: Font.Medium
                            textFormat: Text.PlainText

                            MouseArea {
                                id: archiveBrowseMouse
                                Accessible.role: Accessible.Button
                                Accessible.name: qsTr("浏览压缩包")
                                anchors.fill: parent
                                anchors.margins: -4
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: root.openRequested("archive:" + controller.path + "!", true)
                            }
                        }
                    }

                    Column {
                        anchors.centerIn: parent
                        anchors.verticalCenterOffset: 15
                        width: Math.min(parent.width - 32, 220)
                        spacing: 6
                        visible: controller.archiveEncrypted || controller.archiveError !== ""
                            || root.archiveEntries.length === 0

                        Glyph {
                            anchors.horizontalCenter: parent.horizontalCenter
                            width: 28
                            height: 28
                            kind: "archive"
                            tint: Theme.inkTertiary
                        }

                        Text {
                            width: parent.width
                            horizontalAlignment: Text.AlignHCenter
                            text: controller.archiveEncrypted
                                ? qsTr("此压缩包已加密")
                                : (controller.archiveError !== ""
                                    ? Localize.message(controller.archiveError)
                                    : qsTr("空压缩包"))
                            color: root.mutedColor
                            font.pixelSize: Theme.typeCaption
                            wrapMode: Text.Wrap
                            textFormat: Text.PlainText
                        }

                        Text {
                            width: parent.width
                            visible: controller.archiveEncrypted
                            horizontalAlignment: Text.AlignHCenter
                            text: qsTr("解压时输入密码后即可查看内容")
                            color: root.faintColor
                            font.pixelSize: Theme.typeMicro
                            wrapMode: Text.Wrap
                            textFormat: Text.PlainText
                        }
                    }

                    ListView {
                        id: archiveList
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: archiveHeader.bottom
                        anchors.bottom: parent.bottom
                        anchors.topMargin: 4
                        anchors.bottomMargin: controller.archiveTruncated ? 22 : 4
                        visible: !controller.archiveEncrypted && controller.archiveError === ""
                            && root.archiveEntries.length > 0
                        clip: true
                        boundsBehavior: Flickable.StopAtBounds
                        reuseItems: true
                        model: root.archiveEntries

                        delegate: Item {
                            id: archiveRow
                            required property var modelData
                            readonly property int rowDepth: Math.min(6, modelData.depth || 0)

                            width: archiveList.width
                            height: 24

                            Accessible.role: Accessible.ListItem
                            Accessible.name: archiveRow.modelData.isDir
                                ? archiveRow.modelData.name + "/"
                                : (archiveRow.modelData.name || "")
                            Accessible.description: archiveRow.modelData.sizeText || ""

                            Rectangle {
                                anchors.fill: parent
                                anchors.leftMargin: 4
                                anchors.rightMargin: 4
                                radius: Theme.radiusXs
                                color: archiveRowMouse.containsMouse ? Theme.hover : "transparent"
                            }

                            Glyph {
                                id: archiveRowIcon
                                x: 10 + archiveRow.rowDepth * 14
                                anchors.verticalCenter: parent.verticalCenter
                                width: 14
                                height: 14
                                kind: root.archiveRowGlyph(archiveRow.modelData.isDir,
                                                           archiveRow.modelData.category)
                                tint: archiveRow.modelData.isDir ? Theme.folderOutline : root.mutedColor
                            }

                            Text {
                                id: archiveRowSize
                                anchors.right: parent.right
                                anchors.rightMargin: 10
                                anchors.verticalCenter: parent.verticalCenter
                                text: archiveRow.modelData.sizeText || ""
                                color: root.faintColor
                                font.pixelSize: Theme.typeMicro
                                font.features: { "tnum": 1 }
                                textFormat: Text.PlainText
                            }

                            Text {
                                anchors.left: archiveRowIcon.right
                                anchors.leftMargin: 6
                                anchors.right: archiveRowSize.left
                                anchors.rightMargin: 8
                                anchors.verticalCenter: parent.verticalCenter
                                text: archiveRow.modelData.isDir
                                    ? archiveRow.modelData.name + "/"
                                    : archiveRow.modelData.name
                                color: archiveRow.modelData.isDir ? root.textColor : root.mutedColor
                                font.family: Theme.monoFamily
                                font.pixelSize: Theme.typeCaption
                                elide: Text.ElideRight
                                textFormat: Text.PlainText
                            }

                            MouseArea {
                                id: archiveRowMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: controller.archiveBrowsable && !root.remote
                                    ? Qt.PointingHandCursor : Qt.ArrowCursor
                                onDoubleClicked: {
                                    if (!controller.archiveBrowsable || root.remote)
                                        return
                                    const inner = String(archiveRow.modelData.innerPath || "")
                                    if (archiveRow.modelData.isDir) {
                                        root.openRequested("archive:" + controller.path + "!/" + inner, true)
                                    } else {
                                        const slash = inner.lastIndexOf("/")
                                        const parentInner = slash >= 0 ? "/" + inner.slice(0, slash) : ""
                                        root.openRequested("archive:" + controller.path + "!" + parentInner, true)
                                    }
                                }
                            }
                        }
                    }

                    ScrollBar {
                        target: archiveList
                        anchors.right: parent.right
                        anchors.rightMargin: 2
                        anchors.top: archiveHeader.bottom
                        anchors.bottom: parent.bottom
                    }

                    Text {
                        anchors.right: parent.right
                        anchors.bottom: parent.bottom
                        anchors.margins: 6
                        visible: controller.archiveTruncated
                        text: qsTr("仅显示前 200 项")
                        color: root.faintColor
                        font.pixelSize: Theme.typeCaption
                    }
                }

                // A type with no inner preview: the family mark and the type
                // name. The well stays in the layout so the rows below do not
                // jump between selections.
                Rectangle {
                    visible: root.showsFallback
                    width: parent.width
                    height: root.wellHeight
                    radius: Theme.radiusMd
                    color: root.wellColor
                    clip: true

                    Column {
                        anchors.centerIn: parent
                        spacing: 6

                        FileIcon {
                            anchors.horizontalCenter: parent.horizontalCenter
                            /// §6.3.2: a file with no inner preview still gets
                            /// its own outline and family mark, at the
                            /// inspector's 64–96 dp size. The family comes from
                            /// the properties controller, which is what knows
                            /// the entry's category; the preview controller
                            /// only knows how to draw one.
                            edge: 72
                            category: detailsController.category !== ""
                                ? detailsController.category : "file"
                            path: detailsController.path
                            outline: Theme.inkTertiary
                        }

                        Text {
                            anchors.horizontalCenter: parent.horizontalCenter
                            width: Math.min(implicitWidth, root.width - 48)
                            horizontalAlignment: Text.AlignHCenter
                            text: Localize.message(controller.kindText) !== ""
                                ? Localize.message(controller.kindText) : qsTr("文件")
                            color: root.faintColor
                            font.pixelSize: Theme.typeCaption
                            elide: Text.ElideRight
                            textFormat: Text.PlainText
                        }
                    }
                }

                Loader {
                    id: mediaLoader
                    width: content.width
                    height: active && item ? (item as MediaPreview).implicitHeight : 0
                    active: root.showsMedia && root.visible
                    source: active ? "MediaPreview.qml" : ""

                    onLoaded: {
                        const preview = item as MediaPreview
                        preview.mediaUrl = Qt.binding(function () { return controller.mediaUrl })
                        preview.mediaKind = Qt.binding(function () { return controller.mediaKind })
                        preview.posterSource = Qt.binding(function () { return root.thumbnailSource })
                        preview.dark = Qt.binding(function () { return root.dark })
                        preview.accent = Qt.binding(function () { return root.accent })
                        preview.textColor = Qt.binding(function () { return root.textColor })
                        preview.mutedColor = Qt.binding(function () { return root.mutedColor })
                        preview.sectionColor = Qt.binding(function () { return root.wellColor })
                        preview.hairline = Qt.binding(function () { return root.hairline })
                        preview.contentHeight = Qt.binding(function () { return root.contentWellHeight })
                    }
                }

                Column {
                    id: singleDetails
                    width: parent.width
                    spacing: 12

                    Text {
                        width: parent.width
                        visible: mediaLoader.active && mediaLoader.status === Loader.Error
                        text: qsTr("当前构建不支持媒体播放")
                        color: root.faintColor
                        font.pixelSize: Theme.typeCaption
                        wrapMode: Text.Wrap
                    }

                    Text {
                        width: parent.width
                        visible: (root.showsMedia || root.showsThumbnail)
                            && controller.mediaText !== ""
                        text: Localize.message(controller.mediaText)
                        color: root.faintColor
                        font.pixelSize: Theme.typeCaption
                        lineHeight: Theme.leadingBody
                        wrapMode: Text.Wrap
                    }

                    Text {
                        width: parent.width
                        text: controller.name !== "" ? controller.name
                            : (root.paths.length === 1 ? root.paths[0].split(/[\\/]/).pop() : "")
                        color: root.textColor
                        font.family: Theme.uiFamily
                        font.pixelSize: Theme.typeHeading
                        font.weight: Font.Medium
                        lineHeight: Theme.leadingTight
                        wrapMode: Text.Wrap
                    }

                    Text {
                        width: parent.width
                        text: controller.path
                        color: root.faintColor
                        font.family: Theme.monoFamily
                        font.pixelSize: Theme.typeCaption
                        elide: Text.ElideMiddle
                        textFormat: Text.PlainText
                    }

                    Column {
                        width: parent.width
                        visible: controller.error === "" && controller.path !== ""

                        Repeater {
                            model: [
                                [qsTr("类型"), Localize.message(controller.kindText)],
                                [qsTr("大小"), controller.sizeText],
                                [qsTr("修改时间"), detailsController.modifiedText],
                                [qsTr("创建时间"), detailsController.createdText],
                                [qsTr("权限"), root.permissionSummary()],
                                [qsTr("所有者"), root.ownerSummary()],
                                [qsTr("数字签名"), root.signatureSummary()]
                            ].filter(function (row) { return row[1] !== "" })

                            MetaRow {
                                width: content.width
                                required property var modelData
                                key: modelData[0]
                                value: modelData[1]
                            }
                        }

                        MetaRow {
                            width: content.width
                            visible: !controller.isDirectory && !controller.remote && !root.plate
                            key: qsTr("校验和")
                            actionLabel: root.verifyExpanded
                                ? qsTr("收起")
                                : (detailsController.hashDone
                                    ? qsTr("查看")
                                    : (detailsController.hashing ? qsTr("计算中…") : qsTr("计算…")))
                            onActionClicked: root.toggleVerifyPanel()
                        }
                    }

                    Rectangle {
                        id: verifyCard
                        width: parent.width
                        visible: root.verifyExpanded && controller.error === ""
                            && controller.path !== "" && !controller.isDirectory
                            && !controller.remote && !root.plate
                        height: visible ? verifyColumn.implicitHeight + 20 : 0
                        radius: Theme.radiusSm
                        color: root.wellColor
                        border.width: Theme.ruleWidth(1)
                        border.color: root.hairline

                        Column {
                            id: verifyColumn
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.top: parent.top
                            anchors.margins: 10
                            spacing: 8

                            Row {
                                width: parent.width
                                spacing: 8

                                Text {
                                    width: Math.max(0, parent.width - hashActionLink.width - 8)
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: detailsController.hashDone
                                        ? qsTr("校验值（点击复制）")
                                        : (detailsController.hashing
                                            ? qsTr("正在计算校验值…")
                                            : qsTr("MD5 / SHA-1 / SHA-256"))
                                    color: root.mutedColor
                                    font.pixelSize: Theme.typeMicro
                                    elide: Text.ElideRight
                                }

                                TextAction {
                                    id: hashActionLink
                                    anchors.verticalCenter: parent.verticalCenter
                                    label: detailsController.hashing
                                        ? qsTr("取消")
                                        : (detailsController.hashDone ? qsTr("重算") : qsTr("开始"))
                                    accent: !detailsController.hashing
                                    onClicked: detailsController.hashing
                                        ? detailsController.cancelHashing()
                                        : detailsController.startHashing()
                                }
                            }

                            Rectangle {
                                width: parent.width
                                height: 3
                                radius: height / 2
                                visible: detailsController.hashing
                                color: Theme.hairline

                                Rectangle {
                                    height: parent.height
                                    radius: parent.radius
                                    width: parent.width * detailsController.hashProgress
                                    color: root.accent
                                }
                            }

                            Text {
                                width: parent.width
                                visible: detailsController.hashError !== ""
                                text: Localize.message(detailsController.hashError)
                                color: Theme.danger
                                font.pixelSize: Theme.typeMicro
                                wrapMode: Text.Wrap
                            }

                            Repeater {
                                model: [
                                    { alg: "MD5", val: detailsController.hashMd5 },
                                    { alg: "SHA-1", val: detailsController.hashSha1 },
                                    { alg: "SHA-256", val: detailsController.hashSha256 }
                                ]

                                delegate: Item {
                                    id: hashLine
                                    required property var modelData
                                    width: verifyColumn.width
                                    height: hashLineCol.implicitHeight + 4
                                    visible: detailsController.hashDone || modelData.val !== ""

                                    Column {
                                        id: hashLineCol
                                        anchors.left: parent.left
                                        anchors.right: parent.right
                                        spacing: 2

                                        Row {
                                            width: parent.width
                                            Text {
                                                id: algNameText
                                                text: hashLine.modelData.alg
                                                color: root.faintColor
                                                font.pixelSize: Theme.typeMicro
                                            }
                                            Item {
                                                width: Math.max(0, parent.width - algNameText.implicitWidth
                                                    - algCopyHint.implicitWidth)
                                                height: 1
                                            }
                                            Text {
                                                id: algCopyHint
                                                text: root.copiedAlgorithm === hashLine.modelData.alg
                                                    ? qsTr("已复制")
                                                    : (hashCopyMouse.containsMouse && hashLine.modelData.val !== ""
                                                        ? qsTr("复制") : "")
                                                color: root.copiedAlgorithm === hashLine.modelData.alg
                                                    ? Theme.success : root.accent
                                                font.pixelSize: Theme.typeMicro
                                            }
                                        }

                                        Text {
                                            width: parent.width
                                            text: hashLine.modelData.val !== "" ? hashLine.modelData.val : "—"
                                            color: root.textColor
                                            font.family: Theme.monoFamily
                                            font.pixelSize: Theme.typeMicro
                                            elide: Text.ElideMiddle
                                            textFormat: Text.PlainText
                                        }
                                    }

                                    MouseArea {
                                        id: hashCopyMouse
                                        Accessible.role: Accessible.Button
                                        Accessible.name: qsTr("复制 %1 校验值").arg(hashLine.modelData.alg)
                                        anchors.fill: parent
                                        hoverEnabled: true
                                        enabled: hashLine.modelData.val !== ""
                                        cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                                        onClicked: root.copyChecksum(hashLine.modelData.alg,
                                                                     hashLine.modelData.val)
                                    }
                                }
                            }

                            M3TextField {
                                id: expectedHashInput
                                width: parent.width
                                fieldHeight: Theme.controlSm
                                mono: true
                                accessibleName: qsTr("期望的校验值")
                                placeholder: qsTr("粘贴期望的 MD5 / SHA-1 / SHA-256 比对")
                                onEdited: root.expectedHash = expectedHashInput.text
                            }

                            Text {
                                width: parent.width
                                visible: root.expectedHash.trim() !== ""
                                text: {
                                    if (root.expectedHash.trim() === "")
                                        return ""
                                    if (!detailsController.hashDone)
                                        return qsTr("计算完成后自动比对")
                                    if (root.expectedMatches)
                                        return qsTr("与 %1 校验值一致").arg(root.expectedMatch)
                                    return qsTr("与任何校验值都不匹配")
                                }
                                color: root.expectedMatches ? Theme.success
                                    : (detailsController.hashDone ? Theme.danger : root.mutedColor)
                                font.pixelSize: Theme.typeMicro
                                wrapMode: Text.Wrap
                            }

                            Text {
                                width: parent.width
                                visible: detailsController.signatureDetail !== ""
                                text: Localize.message(detailsController.signatureDetail)
                                color: detailsController.signatureStatus === "valid"
                                    ? Theme.success : root.faintColor
                                font.pixelSize: Theme.typeMicro
                                wrapMode: Text.Wrap
                            }
                        }
                    }

                    TagFlow {
                    }

                    Text {
                        width: parent.width
                        visible: controller.error !== ""
                        text: Localize.message(controller.error)
                        color: Theme.danger
                        font.pixelSize: Theme.typeCaption
                        wrapMode: Text.Wrap
                    }

                    // Unified M3 Expressive action row: tonal primary verb,
                    // quiet outlined Reveal, and trailing Properties link.
                    Row {
                        id: actionRow
                        width: parent.width
                        height: Theme.controlLg
                        spacing: Theme.space100
                        visible: controller.path !== "" && !root.plate
                        enabled: !controller.loading
                        opacity: controller.loading ? 0.4 : 1

                        M3Button {
                            id: openAction
                            variant: "tonal"
                            size: "md"
                            label: controller.isDirectory ? qsTr("打开文件夹")
                                : (root.showsArchive && controller.archiveBrowsable && !root.remote
                                    ? qsTr("浏览压缩包")
                                    : (root.remote ? qsTr("远程文件") : qsTr("打开")))
                            enabled: !root.remote || controller.isDirectory
                            onClicked: root.openRequested(controller.path, controller.isDirectory)
                        }

                        M3Button {
                            id: revealAction
                            variant: "outlined"
                            size: "md"
                            label: qsTr("定位")
                            enabled: !root.remote
                            onClicked: Workspace.reveal(controller.path)
                        }

                        Item {
                            width: Math.max(0, actionRow.width - openAction.width
                                - revealAction.width - propertiesAction.width
                                - actionRow.spacing * 3)
                            height: 1
                        }

                        M3Button {
                            id: propertiesAction
                            variant: "text"
                            size: "md"
                            label: qsTr("全部属性")
                            trailingGlyph: "chevron"
                            onClicked: root.propertiesRequested(controller.path)
                        }
                    }
                }
            }
        }
    }

    // Fixed non-scrolling stage hosting the native Windows `IPreviewHandler`
    // HWND outside `Flickable` so Explorer/PowerToys handlers render 1:1 with
    // ClearType vector sharpness, text selection and native zoom.
    Item {
        id: nativeStage
        visible: root.showsNativePreview
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: header.bottom
        anchors.bottom: nativeFooter.top
        clip: true

        Rectangle {
            anchors.fill: parent
            color: root.wellColor
        }

        NativePreviewHost {
            id: nativePreview
            anchors.fill: parent
            path: root.nativeTargetPath
            active: root.showsNativePreview && root.visible
            occluded: root.occluded || initialLoadingOverlay.visible
            dark: root.dark
            backgroundColor: root.wellColor
            onEscapePressed: root.escapePressed()
            onSpacePressed: root.spacePressed()
            onStateChanged: {
                if (nativePreview.failed && root.nativeAvailableForCurrent
                        && !root.forceOfficeText && !controller.hasDocument
                        && !controller.documentLoading) {
                    controller.requestDocumentConversion()
                }
            }
        }

        // Delayed Material 2026 Wrapped loading indicator while the external
        // COM preview server initializes (e.g. cold PowerPoint/Excel/PDFium).
        Column {
            id: nativeLoadingOverlay
            property bool showDelayed: false
            anchors.centerIn: parent
            width: Math.min(parent.width - 32, 220)
            visible: nativePreview.loading && nativeLoadingOverlay.showDelayed
                && !initialLoadingOverlay.visible
            spacing: 12

            Timer {
                interval: 140
                repeat: false
                running: nativePreview.loading
                onTriggered: nativeLoadingOverlay.showDelayed = true
            }
            Connections {
                target: nativePreview
                function onStateChanged(): void {
                    if (!nativePreview.loading)
                        nativeLoadingOverlay.showDelayed = false
                }
            }

            M3Loader {
                anchors.horizontalCenter: parent.horizontalCenter
                width: 48
                height: 48
                contained: true
                running: nativeLoadingOverlay.visible
            }

            Text {
                anchors.horizontalCenter: parent.horizontalCenter
                text: qsTr("正在加载原生预览…")
                color: root.textColor
                font.family: Theme.uiFamily
                font.pixelSize: Theme.typeBody
                font.weight: Font.Medium
            }

            M3Progress {
                anchors.horizontalCenter: parent.horizontalCenter
                width: Math.min(148, parent.width)
                indeterminate: true
                wavy: true
                thickness: 4
            }
        }
    }

    // Compact metadata + action bar pinned beneath the native preview stage so
    // the handler keeps maximum Explorer-like viewport height.
    Rectangle {
        id: nativeFooter
        visible: root.showsNativePreview
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        height: visible ? (root.plate ? 50 : 76) : 0
        color: root.panelColor

        Rectangle {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            height: Theme.ruleWidth(root.previewDpr)
            color: root.hairline
        }

        Column {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.verticalCenter: parent.verticalCenter
            anchors.leftMargin: 12
            anchors.rightMargin: 10
            spacing: 4

            Item {
                width: parent.width
                height: root.plate ? 34 : 24

                Column {
                    anchors.left: parent.left
                    anchors.right: nativeTextModeBtn.visible
                        ? nativeTextModeBtn.left : parent.right
                    anchors.rightMargin: nativeTextModeBtn.visible ? 8 : 0
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 1

                    Text {
                        width: parent.width
                        text: controller.name !== "" ? controller.name
                            : (root.paths.length === 1 ? root.paths[0].split(/[\\/]/).pop() : "")
                        color: root.textColor
                        font.family: Theme.uiFamily
                        font.pixelSize: Theme.typeCaption
                        font.weight: Font.Medium
                        elide: Text.ElideMiddle
                        textFormat: Text.PlainText
                    }

                    Text {
                        visible: root.plate
                        width: parent.width
                        text: [
                            Localize.message(controller.kindText),
                            controller.sizeText,
                            detailsController.modifiedText
                        ].filter(function (part) { return part !== "" }).join(" · ")
                        color: root.faintColor
                        font.pixelSize: Theme.typeMicro
                        font.features: { "tnum": 1 }
                        elide: Text.ElideRight
                        textFormat: Text.PlainText
                    }
                }

                M3Button {
                    id: nativeTextModeBtn
                    visible: controller.hasOffice
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    variant: "text"
                    size: "sm"
                    glyph: "text"
                    label: qsTr("纯文本")
                    tip: qsTr("查看提取的纯文本")
                    onClicked: root.forceOfficeText = true
                }
            }

            Row {
                visible: !root.plate
                width: parent.width
                height: Theme.controlMd
                spacing: Theme.space100

                M3Button {
                    id: nativeOpenBtn
                    variant: "tonal"
                    size: "sm"
                    label: qsTr("打开")
                    enabled: !root.remote
                    onClicked: root.openRequested(controller.path, false)
                }

                M3Button {
                    id: nativeRevealBtn
                    variant: "outlined"
                    size: "sm"
                    label: qsTr("定位")
                    enabled: !root.remote
                    onClicked: Workspace.reveal(controller.path)
                }

                Item {
                    width: Math.max(0, parent.width - nativeOpenBtn.width
                        - nativeRevealBtn.width - nativePropsBtn.width
                        - parent.spacing * 3)
                    height: 1
                }

                M3Button {
                    id: nativePropsBtn
                    variant: "text"
                    size: "sm"
                    label: qsTr("全部属性")
                    trailingGlyph: "chevron"
                    onClicked: root.propertiesRequested(controller.path)
                }
            }
        }
    }

    // Delayed Material 2026 Wrapped loading plate while a large file's
    // metadata or initial PDF structure is still opening.
    Item {
        id: initialLoadingOverlay
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: header.bottom
        anchors.bottom: parent.bottom
        visible: root.single && controller.loading && root.slowOpening
        z: 20

        Rectangle {
            anchors.centerIn: parent
            width: Math.min(parent.width - 32, 232)
            height: initialLoadCol.implicitHeight + 36
            radius: Theme.radiusXl
            color: root.dark ? "#ee1f2329" : "#f5ffffff"
            border.width: Theme.ruleWidth(root.previewDpr)
            border.color: Theme.glassEdge

            Column {
                id: initialLoadCol
                anchors.centerIn: parent
                spacing: 12

                M3Loader {
                    anchors.horizontalCenter: parent.horizontalCenter
                    width: 48
                    height: 48
                    contained: true
                    running: initialLoadingOverlay.visible
                }

                Text {
                    anchors.horizontalCenter: parent.horizontalCenter
                    text: qsTr("正在打开预览…")
                    color: root.textColor
                    font.family: Theme.uiFamily
                    font.pixelSize: Theme.typeBody
                    font.weight: Font.Medium
                }

                M3Progress {
                    anchors.horizontalCenter: parent.horizontalCenter
                    width: 140
                    indeterminate: true
                    wavy: true
                    thickness: 4
                }
            }
        }
    }

    /// The tags of the selection, as pills (§6.1.7): the eight tag colours are
    /// shared by the list's 6 dp dots and these. Only the tags they all carry
    /// are lit; a click toggles that tag on every selected entry at once, which
    /// is why the multi state can write tags at all. Placement is the design's:
    /// after the facts, before the actions, in both one and several states.
    component TagFlow: Flow {
        width: parent ? parent.width : 0
        spacing: 6
        visible: root.paths.length > 0 && root.allTags.length > 0

        Repeater {
            model: root.allTags

            Rectangle {
                id: tagChip
                required property var modelData
                readonly property bool on: {
                    for (let index = 0; index < root.currentTags.length; index += 1) {
                        if (root.currentTags[index].id === modelData.id)
                            return true
                    }
                    return false
                }

                width: chipRow.implicitWidth + 18
                height: Theme.controlXs + 2
                radius: Theme.radiusSm
                color: on ? Theme.selection : "transparent"
                border.width: on ? 0 : 1
                border.color: Theme.outlineVariant
                opacity: tagMouse.containsMouse ? 1 : (on ? 1 : 0.72)

                Row {
                    id: chipRow
                    anchors.centerIn: parent
                    spacing: 5

                    Rectangle {
                        width: 6
                        height: 6
                        radius: 3
                        anchors.verticalCenter: parent.verticalCenter
                        color: Theme.tagColorFor(tagChip.modelData.color)
                    }

                    Text {
                        anchors.verticalCenter: parent.verticalCenter
                        text: tagChip.modelData.name
                        color: tagChip.on ? Theme.selectionInk : Theme.inkSecondary
                        font.pixelSize: Theme.typeCaption
                        font.weight: tagChip.on ? Theme.weightStrong : Font.Normal
                        textFormat: Text.PlainText
                    }
                }

                MouseArea {
                    id: tagMouse
                    Accessible.role: Accessible.CheckBox
                    Accessible.name: tagChip.modelData.name
                    Accessible.checkable: true
                    Accessible.checked: tagChip.on
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: TagStore.toggleTag(root.paths, tagChip.modelData.id)
                }
            }
        }
    }

    /// One metadata line: 12 px quiet key on the left, 12 px reading value on
    /// the right, separated by a solid hairline (§11.5). `actionLabel` turns
    /// the value side into a quiet text action when the row is on demand —
    /// the directory total is the one such row.
    component MetaRow: Item {
        id: metaRow

        property string key: ""
        property var value: ""
        property string actionLabel: ""

        signal actionClicked()

        width: parent ? parent.width : 0
        height: Theme.controlMd

        Rectangle {
            anchors.fill: parent
            anchors.topMargin: 1
            anchors.bottomMargin: 1
            radius: Theme.radiusSegInner
            color: metaRow.actionLabel !== "" && actionMouse.containsMouse
                ? Theme.hover : Theme.surfaceContainerLowest
            opacity: metaRow.actionLabel !== "" && actionMouse.containsMouse ? 1 : 0.72
        }

        Rectangle {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.leftMargin: 8
            anchors.rightMargin: 8
            /// §12.5: the rule is one device pixel tall, and it has to *sit*
            /// on one too.
            y: Math.round((parent.height - height) * Screen.devicePixelRatio)
               / Screen.devicePixelRatio
            height: Theme.ruleWidth(Screen.devicePixelRatio)
            color: Theme.hairline
        }

        Text {
            id: keyLabel
            anchors.left: parent.left
            anchors.leftMargin: 8
            anchors.verticalCenter: parent.verticalCenter
            width: Math.min(implicitWidth, metaRow.width * 0.42)
            text: metaRow.key
            color: Theme.inkTertiary
            font.family: Theme.uiFamily
            font.pixelSize: Theme.typeCaption
            elide: Text.ElideRight
            textFormat: Text.PlainText
        }

        // Anchored between the key and the right edge rather than given a
        // computed width: a subtraction here has to know how wide the key is
        // before it is laid out, and a 300 wide pane leaves too little room to
        // absorb a wrong guess.
        Text {
            id: valueLabel
            anchors.left: keyLabel.right
            anchors.leftMargin: 12
            anchors.right: parent.right
            anchors.rightMargin: 8
            anchors.verticalCenter: parent.verticalCenter
            horizontalAlignment: Text.AlignRight
            visible: metaRow.actionLabel === ""
            text: metaRow.value
            color: Theme.inkSecondary
            font.pixelSize: Theme.typeCaption
            font.features: { "tnum": 1 }
            elide: Text.ElideMiddle
            textFormat: Text.PlainText
        }

        Text {
            id: actionLabelText
            anchors.left: keyLabel.right
            anchors.leftMargin: 12
            anchors.right: parent.right
            anchors.rightMargin: 8
            anchors.verticalCenter: parent.verticalCenter
            horizontalAlignment: Text.AlignRight
            visible: metaRow.actionLabel !== ""
            text: metaRow.actionLabel
            color: actionMouse.containsMouse ? Theme.accentHover : Theme.accent
            font.pixelSize: Theme.typeCaption
            elide: Text.ElideRight
            textFormat: Text.PlainText
        }

        MouseArea {
            id: actionMouse
            anchors.fill: parent
            enabled: metaRow.actionLabel !== ""
            hoverEnabled: enabled
            cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor

            // Only the on-demand rows are controls; a plain key/value line is
            // announced by the two Texts it is made of. The name still follows
            // the action so the button does not read as its key.
            Accessible.role: Accessible.Button
            Accessible.name: metaRow.actionLabel !== ""
                ? metaRow.actionLabel : metaRow.key

            onClicked: metaRow.actionClicked()
        }
    }

    component TextAction: Item {
        id: action

        property string label: ""
        property bool accent: false
        property bool chevron: false
        property bool available: true

        signal clicked()

        implicitWidth: actionRowText.implicitWidth + 2
        implicitHeight: Theme.controlMd
        opacity: action.available ? 1 : 0.4

        Accessible.role: Accessible.Button
        Accessible.name: action.label

        /// The inspector's links are the only things in the panel that can be
        /// pressed, so they are the panel's tab stop. A transparent ring is
        /// drawn outside the text because the text is only 26 px tall and a
        /// border inside it would touch the glyphs.
        activeFocusOnTab: action.available || activeFocus
        Keys.onReturnPressed: action.clicked()
        Keys.onEnterPressed: action.clicked()
        Keys.onSpacePressed: action.clicked()

        Rectangle {
            anchors.fill: parent
            anchors.margins: -6
            visible: action.activeFocus
            color: "transparent"
            radius: Theme.radiusFull
            border.width: 2
            border.color: Theme.accent
        }

        Row {
            id: actionRowText
            anchors.verticalCenter: parent.verticalCenter
            spacing: 3

            Text {
                anchors.verticalCenter: parent.verticalCenter
                text: action.label
                color: action.accent
                    ? (actionMouse.containsMouse && action.available
                        ? Theme.accentHover : Theme.accent)
                    : (actionMouse.containsMouse && action.available
                        ? Theme.accent : Theme.ink)
                font.pixelSize: Theme.typeCaption
                textFormat: Text.PlainText
            }

            Glyph {
                anchors.verticalCenter: parent.verticalCenter
                width: 12
                height: 12
                visible: action.chevron
                kind: "chevron"
                tint: actionMouse.containsMouse && action.available
                    ? Theme.accent : root.faintColor
            }
        }

        MouseArea {
            id: actionMouse
            anchors.fill: parent
            hoverEnabled: true
            enabled: action.available
            cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
            onClicked: action.clicked()
        }
    }

    /// The inspector is one column of content under its header, so it takes
    /// one bar over the same range as the scroller.
    ScrollBar {
        visible: !root.showsNativePreview && scroller.contentHeight > scroller.height + 1
        target: scroller
        anchors.right: parent.right
        anchors.rightMargin: 2
        anchors.top: header.bottom
        anchors.bottom: parent.bottom
    }

    Connections {
        target: controller

        function onPathChanged() {
            scroller.contentY = 0
        }

        function onMarkdownRevisionChanged() {
            markdownModel.loadRevision(controller.markdownRevision)
            markdownList.positionViewAtBeginning()
        }
    }

    /// The directory total arrives on the same signal the listing's folder
    /// sizes use; only the path this pane asked about is adopted.
    Connections {
        target: Workspace

        function onFolderSizesMeasured(sizes: string): void {
            if (!root.measuring)
                return
            root.measuring = false
            let entries = []
            try {
                entries = JSON.parse(sizes)
            } catch (error) {
                return
            }
            for (let index = 0; index < entries.length; ++index) {
                if (entries[index].path === root.directoryPath) {
                    root.directorySizeBytes = entries[index].size
                    root.directoryAllocatedBytes = entries[index].allocated === null
                        || entries[index].allocated === undefined
                        ? -1 : entries[index].allocated
                    return
                }
            }
        }
    }

    Connections {
        target: TagStore

        function onTagsChanged(paths: var): void {
            root.tagRevision += 1
        }

        function onDefinitionsChanged(): void {
            root.tagRevision += 1
        }
    }
}
