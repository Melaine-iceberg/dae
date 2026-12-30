pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import "Localize.js" as Localize

// The docked inspector (proposal §11.5).
//
// It is off by default and opens on Ctrl+I or the status bar button. With a
// selection it describes that selection; with none it describes the directory
// on screen, because an empty panel wastes the 300 dp it occupies. The three
// states are therefore directory, single and multiple — plus a recycle-bin row
// whose file no longer exists on disk and cannot be described by the
// previewCtrl.
//
// The pane sits on `chrome`, not on a raised plate: it is the fourth column of
// the window, not a card over it. Key/value rows are 12 px type separated by
// solid hairlines, and the preview well is the only inset inside the column.
Item {
    id: root

    final property list<string> paths: []
    /// The rows around the selection, in the order the shell expects to reach
    /// them. `showPaths` receives them from the listing model; the Space
    /// overlay has no model to ask and leaves them empty.
    final property list<string> neighbors: []
    /// One recycle-bin row, or null. The trash lists entries that no longer
    /// exist on disk, so the previewCtrl cannot describe them; the shell hands
    /// the row's strings over instead.
    final property var trashItem: null
    final property bool inTrash: false
    /// The listing on screen, or null outside a folder. The no-selection state
    /// reads the directory's own numbers from it rather than restating them in
    /// the shell.
    final property DirectoryListModel listing: null
    /// `selectionBreakdown()` of the list that produced `paths`: the folder and
    /// family counts for the multi-selection state. Empty when the shell has no
    /// model to ask (a history restore, a search result).
    final property string breakdown: ""
    /// Recycle-bin item count, for the no-selection state in trash.
    final property int trashCount: 0
    final property bool dark: true
    final property color accent: Theme.accent
    /// True when drawn on a plate of its own — the Space overlay — rather than
    /// as the window's fourth column. The column paints `chrome` and a left
    /// hairline; the plate is already `canvas` with a border and rounded
    /// corners, so the pane leaves both to it.
    final property bool plate: false
    /// Minimum height for the preview well (128 dp in the column, larger in
    /// the overlay). Content wells expand to use whatever space the pane has
    /// left below the metadata so a tall window shows more of the preview.
    final property int wellHeight: 128
    /// True when a modal, menu or overlay sits above the inspector; hides any
    /// native child HWND (`NativePreviewHost`) so airspace never bleeds over
    /// QML popups.
    final property bool occluded: false
    final readonly property real contentWellHeight: Math.max(root.wellHeight,
        root.plate && root.showsMedia && previewCtrl.mediaKind === "video"
            ? scroller.height - 28 - 108
            : scroller.height - 28 - singleDetails.height - 12)
    /// Bumped by the tag store so `currentTags`/`allTags` re-read after a
    /// write or a definition change.
    final property int tagRevision: 0
    /// Inline signature/checksum inspection state for single local files.
    final property bool verifyExpanded: false
    final property string expectedHash: ""
    final property string copiedAlgorithm: ""
    final readonly property string expectedMatch: {
        const known = [
            propsCtrl.hashMd5,
            propsCtrl.hashSha1,
            propsCtrl.hashSha256
        ]
        const labels = ["MD5", "SHA-1", "SHA-256"]
        const expected = root.expectedHash.trim().toLowerCase()
        if (expected === "" || !propsCtrl.hashDone)
            return ""
        for (let index = 0; index < known.length; index += 1) {
            if (known[index] !== "" && known[index] === expected)
                return labels[index]
        }
        return ""
    }
    final readonly property bool expectedMatches: root.expectedMatch !== ""

    final readonly property color panelColor: root.plate ? "transparent" : Theme.chrome
    /// One tone step away from the column's own `chrome`. The well used the
    /// same container tone as the pane, so a code preview had no edge at all
    /// and its first line read as if it floated on the inspector.
    final readonly property color wellColor: Theme.surfaceContainerLowest
    final readonly property color textColor: Theme.ink
    final readonly property color mutedColor: Theme.inkSecondary
    final readonly property color faintColor: Theme.inkTertiary
    final readonly property color hairline: Theme.hairline

    final readonly property bool single: paths.length === 1 && trashItem === null
    final readonly property bool multi: paths.length > 1 && trashItem === null
    final readonly property bool empty: paths.length === 0 && trashItem === null
    final readonly property bool directoryState: root.empty && !root.inTrash
    final readonly property bool trashState: root.empty && root.inTrash

    /// The directory's numbers. `listing` is a `DirectoryListModel`; the
    /// properties are read through bindings, so a finish after the rows stream
    /// in updates the pane without the shell forwarding each count.
    final readonly property int directoryItems: root.listing !== null ? root.listing.loaded : 0
    final readonly property int directoryFolders: root.listing !== null ? root.listing.folders : 0
    final readonly property int directoryFiles: root.listing !== null ? root.listing.files : 0
    final readonly property string directoryPath: root.listing !== null ? root.listing.path : ""
    final readonly property bool directoryLoading: root.listing !== null && !root.listing.finished
    /// The folder's counts are post-filter, so zero can mean "the chips hid
    /// everything" rather than "the folder is empty". Keep the two apart.
    final readonly property bool directoryFiltered: root.listing !== null
        && root.listing.entryFiltersActive
    final readonly property string directoryGitBranch: root.listing !== null ? root.listing.gitBranch : ""
    final readonly property string directoryGitRoot: root.listing !== null ? root.listing.gitRoot : ""
    final readonly property bool directoryRemote: root.listing !== null && root.listing.remote
    final readonly property string directoryName: {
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
    final readonly property var directoryFamilies: {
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
    final readonly property var selectionFamilies: {
        if (root.breakdown === "")
            return []
        try {
            const parsed = JSON.parse(root.breakdown)
            return parsed.families !== undefined ? parsed.families : []
        } catch (error) {
            return []
        }
    }
    final readonly property int selectionFolders: {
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
    final readonly property bool remote: previewCtrl.remote
    /// High-resolution preview source. Regular local images load directly from
    /// `file://` so vector SVGs stay razor sharp and photos keep their native
    /// resolution instead of being downsampled or served from low-res EXIF
    /// thumbnails; remote/cloud/special formats go through `image://thumbnail/`
    /// with `preview=1` and a DPR-aware stepped dimension up to 4096 px.
    final readonly property real previewDpr: Math.max(1, Screen.devicePixelRatio)
    final readonly property int previewThumbDim: {
        const edge = Math.max(root.width, root.contentWellHeight, 480)
        const px = Math.ceil(edge * root.previewDpr * 1.25)
        return Math.max(1024, Math.min(4096, Math.ceil(px / 256) * 256))
    }
    final readonly property string thumbnailSource: root.single && previewCtrl.hasThumbnail
        && previewCtrl.path !== "" && previewCtrl.thumbnailRevision !== ""
        ? "image://thumbnail/" + encodeURIComponent(previewCtrl.path)
          + "?size=" + root.previewThumbDim
          + "&preview=1"
          + "&v=" + encodeURIComponent(previewCtrl.thumbnailRevision)
        : ""
    final readonly property string imagePreviewSource: root.single && previewCtrl.imageUrl !== ""
        ? previewCtrl.imageUrl
        : root.thumbnailSource
    final property real imageZoom: 1.0
    final property bool forceOfficeText: false
    final property bool editingText: false
    final property bool editDirty: false
    final property bool loadingEditContent: false
    final property string structuredViewMode: "structured"
    final property var collapsedTreeIds: ({})
    final property string treeFilterText: ""
    final property string fontSampleText: "The quick brown fox jumps over the lazy dog · 永和九年岁在癸丑 0123456789"
    final property var parsedStructured: {
        if (!previewCtrl.structuredJson || previewCtrl.structuredJson === "")
            return null
        try {
            return JSON.parse(previewCtrl.structuredJson)
        } catch (err) {
            return null
        }
    }
    final property var parsedFontInfo: {
        if (!previewCtrl.fontInfoJson || previewCtrl.fontInfoJson === "")
            return null
        try {
            return JSON.parse(previewCtrl.fontInfoJson)
        } catch (err) {
            return null
        }
    }
    final readonly property var visibleTreeNodes: {
        if (previewCtrl.structuredKind !== "tree" || !root.parsedStructured || !Array.isArray(root.parsedStructured.nodes))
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
        if (!previewCtrl.canEdit)
            return
        root.editingText = true
        root.editDirty = false
        previewCtrl.loadForEdit()
        Qt.callLater(function () {
            if (root.editingText)
                structuredWell.focusEditor()
        })
    }

    function cancelEdit(): void {
        root.editingText = false
        root.editDirty = false
    }

    function saveCurrentEdit(): void {
        if (!root.editingText || previewCtrl.editSaving)
            return
        previewCtrl.saveEdit(structuredWell.editorText())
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
    final property bool slowOpening: false
    Timer {
        id: openDelayTimer
        interval: 160
        repeat: false
        running: previewCtrl.loading && root.single
        onTriggered: root.slowOpening = true
    }
    Connections {
        target: previewCtrl
        function onLoadingChanged(): void {
            if (!previewCtrl.loading)
                root.slowOpening = false
        }
        function onEditContentChanged(): void {
            if (root.editingText && !root.editDirty) {
                root.loadingEditContent = true
                structuredWell.setEditorText(previewCtrl.editContent)
                root.loadingEditContent = false
            }
        }
        function onEditSaved(ok: bool, message: string): void {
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
    final readonly property string plainSource: previewCtrl.content !== ""
        ? previewCtrl.content : qsTr("（空文件）")
    final readonly property list<string> plainLines: plainSource.split("\n")
    final readonly property bool plainCapped: plainLines.length > 500
    final readonly property string plainText: plainCapped
        ? plainLines.slice(0, 500).join("\n") : plainSource
    final readonly property string lineNumbers: {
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
    final readonly property bool nativeAvailableForCurrent: root.single && !root.remote
        && !previewCtrl.isDirectory && previewCtrl.path !== ""
        && nativeStageWrap.nativePreview.canPreview(previewCtrl.path)
    final readonly property string nativeTargetPath: root.nativeAvailableForCurrent
        && !root.forceOfficeText ? previewCtrl.path : ""
    final readonly property bool showsNativePreview: root.nativeTargetPath !== ""
        && !nativeStageWrap.nativePreview.failed

    /// Which kind of well the single state draws, in priority order. The
    /// thumbnail is skipped for clips the media player takes over, and the
    /// fallback marks a type that has no inner preview at all.
    final readonly property bool showsMedia: root.single && !root.showsNativePreview
        && previewCtrl.mediaKind !== "" && previewCtrl.mediaUrl !== ""
    final readonly property bool showsDocument: root.single && !root.showsNativePreview
        && previewCtrl.hasDocument && !root.forceOfficeText
    final readonly property bool showsDocumentError: root.single && !root.showsNativePreview
        && previewCtrl.documentError !== ""
        && !previewCtrl.hasDocument && !previewCtrl.documentLoading
    final readonly property bool showsThumbnail: root.single && !root.showsNativePreview
        && previewCtrl.hasThumbnail
        && previewCtrl.mediaKind === "" && !root.showsDocument && !root.showsDocumentError
    final readonly property bool showsOffice: root.single && !root.showsNativePreview
        && !root.showsDocument && !root.showsDocumentError
        && (previewCtrl.hasOffice || previewCtrl.officeError !== "")
    final readonly property bool showsTable: root.single && !root.editingText
        && previewCtrl.structuredKind === "table" && root.structuredViewMode === "structured"
        && root.parsedStructured !== null
    final readonly property bool showsTree: root.single && !root.editingText
        && previewCtrl.structuredKind === "tree" && root.structuredViewMode === "structured"
        && root.parsedStructured !== null
    final readonly property bool showsFont: root.single && !root.editingText && previewCtrl.hasFont
    final readonly property bool showsExtensionPreview: root.single && !root.editingText
        && !root.showsNativePreview
        && (previewCtrl.extensionPreviewKind === "plain"
            || previewCtrl.extensionPreviewKind === "html")
    final readonly property bool showsText: root.single && !root.editingText
        && !root.showsTable && !root.showsTree && previewCtrl.hasText
        && !previewCtrl.isMarkdown && previewCtrl.contentHtml === ""
    final readonly property bool showsMarkdown: root.single && !root.editingText && previewCtrl.hasText
        && previewCtrl.isMarkdown
    final readonly property bool showsRich: root.single && !root.editingText
        && !root.showsTable && !root.showsTree && previewCtrl.hasText
        && !previewCtrl.isMarkdown && previewCtrl.contentHtml !== ""
    final readonly property bool showsFolder: root.single && previewCtrl.isDirectory
    final readonly property bool showsArchive: root.single && previewCtrl.hasArchive
    final readonly property var archiveEntries: {
        if (!root.showsArchive || previewCtrl.archiveEntriesJson === "")
            return []
        try {
            const parsed = JSON.parse(previewCtrl.archiveEntriesJson)
            return Array.isArray(parsed) ? parsed : []
        } catch (error) {
            return []
        }
    }
    final readonly property bool showsFallback: root.single && !root.editingText && !root.showsMedia
        && !root.showsDocument && !root.showsDocumentError
        && !root.showsThumbnail && !root.showsOffice && !root.showsText
        && !root.showsMarkdown && !root.showsRich && !root.showsFolder
        && !root.showsArchive && !root.showsTable && !root.showsTree
        && !root.showsFont && !root.showsExtensionPreview && previewCtrl.path !== ""

    /// The directory total is only measured when asked: a deep tree is a
    /// minute of I/O, so the row starts as an action instead of a number.
    final property real directorySizeBytes: -1
    /// Allocated-block twin of the logical total; -1 until measured (or
    /// when the platform reports no block counts).
    final property real directoryAllocatedBytes: -1
    final property bool measuring: false

    implicitWidth: 300

    signal closeRequested()
    signal openRequested(string path, bool isDir)
    signal propertiesRequested(string path)
    signal escapePressed()
    signal spacePressed()
    // Typed forwarding wrappers avoid Qt 6.12.1 AOT validation failures on
    // cross-file composite signal lookups (`IsComposite::Yes`, `IsSignal::Yes`).
    function requestOpen(path: string, isDir: bool): void { openRequested(path, isDir) }
    function requestProperties(path: string): void { propertiesRequested(path) }
    function emitEscapePressed(): void { escapePressed() }
    function emitSpacePressed(): void { spacePressed() }

    onDarkChanged: previewCtrl.setDark(root.dark)
    onDirectoryPathChanged: {
        root.directorySizeBytes = -1
        root.directoryAllocatedBytes = -1
        root.measuring = false
    }
    /// A new single selection opens the preview and its details — the
    /// previewCtrl drops the previous hashes when it loads, so no digest can
    /// be attributed wrongly — and queues the neighbours for preload. The
    /// trigger lives here rather than in `showPaths` because the Space
    /// overlay binds `paths` directly instead of calling the function.
    /// Rapid selection changes (holding an arrow key, dragging a box) settle
    /// for one debounce interval instead of launching a read per row; an
    /// unchanged row does not reopen a preview that is already showing it.
    final property string previewPath: ""
    final property string pendingPreviewPath: ""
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
            propsCtrl.open(target)
            previewCtrl.deferDocumentConversion = nativeStageWrap.nativePreview.canPreview(target)
                && !root.forceOfficeText
            previewCtrl.open(target)
        }
    }
    onPathsChanged: {
        root.expectedHash = ""
        singleDetails.clearExpectedHash()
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
            previewCtrl.preload(root.neighbors)
            previewOpenTimer.restart()
        } else {
            previewOpenTimer.stop()
            root.pendingPreviewPath = ""
            root.previewPath = ""
            propsCtrl.cancelHashing()
            previewCtrl.clear()
        }
    }
    Component.onCompleted: {
        previewCtrl.setDark(root.dark)
        mdModel.loadRevision(previewCtrl.markdownRevision)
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

    function samePathList(left: var, right: var): bool {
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
            previewCtrl.clear()
            propsCtrl.cancelHashing()
        } else if (neighborsChanged && paths.length === 1) {
            previewCtrl.preload(neighbors)
        }
    }

    /// A one-line permission read-out. Unix keeps the mode in the low bits and
    /// resolves the names in the properties previewCtrl; Windows reports the
    /// DOS flags, which is the whole model it has.
    function permissionSummary(): string {
        if (propsCtrl.platformKind === "unix") {
            const mode = (propsCtrl.mode & 0o7777).toString(8)
            return "0" + ("000" + mode).slice(-4)
        }
        if (propsCtrl.platformKind === "windows") {
            const flags = []
            if (propsCtrl.readOnly)
                flags.push("R")
            if (propsCtrl.hidden)
                flags.push("H")
            if (propsCtrl.archive)
                flags.push("A")
            if (propsCtrl.system)
                flags.push("S")
            return flags.join(" ")
        }
        return ""
    }

    function ownerSummary(): string {
        if (propsCtrl.platformKind !== "unix")
            return ""
        if (propsCtrl.userName === "" && propsCtrl.groupName === "")
            return ""
        return propsCtrl.userName + ":" + propsCtrl.groupName
    }

    function signatureStatusText(): string {
        switch (propsCtrl.signatureStatus) {
        case "valid": return qsTr("有效")
        case "unsigned": return qsTr("未签名")
        case "untrusted": return qsTr("不受信任")
        case "invalid": return qsTr("无效")
        }
        return propsCtrl.signatureStatus
    }

    function signatureSummary(): string {
        if (!propsCtrl.signatureSupported || previewCtrl.isDirectory
                || previewCtrl.remote || propsCtrl.signatureStatus === "")
            return ""
        const status = root.signatureStatusText()
        if (propsCtrl.signatureSigner !== "")
            return status + " · " + propsCtrl.signatureSigner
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
        if (root.verifyExpanded && !propsCtrl.hashDone && !propsCtrl.hashing)
            propsCtrl.startHashing()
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
        previewCtrl.clear()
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
        if (previewCtrl.archiveEncrypted)
            return qsTr("已加密")
        if (previewCtrl.archiveError !== "")
            return qsTr("无法预览")
        const folders = previewCtrl.archiveFolderCount
        const files = previewCtrl.archiveFileCount
        if (folders === 0 && files === 0)
            return qsTr("空压缩包")
        const parts = []
        if (folders > 0)
            parts.push(qsTr("%n 个文件夹", "", folders))
        if (files > 0)
            parts.push(qsTr("%n 个文件", "", files))
        if (previewCtrl.archiveTotalText !== "")
            parts.push(previewCtrl.archiveTotalText)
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
        const inner = root.showsExtensionPreview ? textWell.extensionScroller
            : (root.showsMarkdown ? textWell.markdownList
                : (root.showsRich ? textWell.richScroller
                    : (root.showsText ? textWell.plainScroller
                        : (root.showsOffice ? officeCard.scroller
                            : (root.showsArchive ? containerWell.archiveList : null)))))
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
        id: previewCtrl
    }

    MarkdownModel {
        id: mdModel
    }

    /// Details is a second read of the same entry, and it is the properties
    /// previewCtrl rather than a copy: the created time, the mode and the owner
    /// are the answers the properties dialog already knows how to get.
    PropertiesController {
        id: propsCtrl
    }

    /// The tags of the selection: for one entry its own, for several the ones
    /// they all share. Re-read whenever a write lands, so a chip toggled here
    /// is reflected without reopening the pane.
    final readonly property var currentTags: {
        if (root.tagRevision >= 0 && root.paths.length > 0) {
            try {
                return JSON.parse(TagStore.commonTagsJson(root.paths))
            } catch (error) {
                return []
            }
        }
        return []
    }
    final readonly property var allTags: {
        try {
            return JSON.parse(TagStore.tagsJson)
        } catch (error) {
            return []
        }
    }
    final readonly property string multiSize: root.paths.length > 1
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
            visible: previewCtrl.loading && !root.empty
            spacing: 6

            M3Loader {
                anchors.verticalCenter: parent.verticalCenter
                width: 18
                height: 18
                contained: true
                running: previewCtrl.loading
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

                    InspectorMetaRow {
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

                    InspectorMetaRow {
                        width: content.width
                        visible: root.directoryFolders > 0
                        key: Localize.familyName("folder")
                        value: root.directoryFolders
                    }

                    Repeater {
                        model: root.directoryFamilies

                        InspectorMetaRow {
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

                    InspectorMetaRow {
                        width: content.width
                        key: qsTr("总大小")
                        value: root.measuring
                            ? qsTr("正在计算…")
                            : root.sizeText(root.directorySizeBytes)
                        actionLabel: !root.measuring && root.directorySizeBytes < 0
                            && !root.directoryRemote ? qsTr("计算") : ""
                        onActionClicked: root.measureDirectorySize()
                    }

                    InspectorMetaRow {
                        width: content.width
                        visible: !root.measuring && root.directoryAllocatedBytes >= 0
                        key: qsTr("实际占用")
                        value: root.sizeText(root.directoryAllocatedBytes)
                    }

                    /// Only when there is a repository: a key with no value
                    /// read as a row that had failed to load.
                    InspectorMetaRow {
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

                    InspectorMetaRow {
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

                        InspectorMetaRow {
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

                    InspectorMetaRow {
                        width: content.width
                        visible: root.selectionFolders > 0
                        key: Localize.familyName("folder")
                        value: root.selectionFolders
                    }

                    Repeater {
                        model: root.selectionFamilies

                        InspectorMetaRow {
                            width: content.width
                            required property var modelData
                            key: Localize.familyName(modelData.id)
                            value: modelData.count
                        }
                    }
                }

                InspectorTagFlow {
                    inspector: root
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
                    pdfPath: previewCtrl.documentPdfPath
                    documentKind: previewCtrl.documentKind
                    pageCount: previewCtrl.documentPageCount
                    pageSizesJson: previewCtrl.documentPageSizesJson
                    revision: previewCtrl.documentRevision
                    dark: root.dark
                    plate: root.plate
                    accent: root.accent
                    hasTextFallback: previewCtrl.hasOffice
                    docLoading: previewCtrl.documentLoading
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
                            category: propsCtrl.category !== ""
                                ? propsCtrl.category : "pdf"
                            path: previewCtrl.path
                            outline: Theme.inkTertiary
                        }

                        Text {
                            width: parent.width
                            horizontalAlignment: Text.AlignHCenter
                            text: Localize.message(previewCtrl.documentError)
                            color: root.mutedColor
                            font.pixelSize: Theme.typeCaption
                            wrapMode: Text.Wrap
                        }
                    }
                }

                InspectorImageWell {
                    id: thumbnailCard
                    inspector: root
                    controller: previewCtrl
                }

                InspectorOfficeWell {
                    id: officeCard
                    inspector: root
                    controller: previewCtrl
                }

                InspectorStructuredWell {
                    id: structuredWell
                    inspector: root
                    controller: previewCtrl
                }

                InspectorTextWell {
                    id: textWell
                    inspector: root
                    controller: previewCtrl
                    markdownModel: mdModel
                }

                InspectorContainerWell {
                    id: containerWell
                    inspector: root
                    controller: previewCtrl
                    detailsController: propsCtrl
                }

                Loader {
                    id: mediaLoader
                    width: content.width
                    height: active && item ? (item as MediaPreview).implicitHeight : 0
                    active: root.showsMedia && root.visible
                    source: active ? "MediaPreview.qml" : ""

                    onLoaded: {
                        const preview = item as MediaPreview
                        preview.mediaUrl = Qt.binding(function () { return previewCtrl.mediaUrl })
                        preview.mediaKind = Qt.binding(function () { return previewCtrl.mediaKind })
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

                InspectorDetailsSection {
                    id: singleDetails
                    inspector: root
                    controller: previewCtrl
                    detailsController: propsCtrl
                    mediaLoadError: mediaLoader.active && mediaLoader.status === Loader.Error
                }
            }
        }
    }

    InspectorNativeStage {
        id: nativeStageWrap
        inspector: root
        controller: previewCtrl
        detailsController: propsCtrl
        headerItem: header
        initialLoadingVisible: initialLoadingOverlay.visible
    }

    // Delayed Material 2026 Wrapped loading plate while a large file's
    // metadata or initial PDF structure is still opening.
    Item {
        id: initialLoadingOverlay
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: header.bottom
        anchors.bottom: parent.bottom
        visible: root.single && previewCtrl.loading && root.slowOpening
        z: 20

        Rectangle {
            anchors.centerIn: parent
            width: Math.min(parent.width - 32, 232)
            height: initialLoadCol.implicitHeight + 36
            radius: Theme.radiusXl
            color: Theme.glassTint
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
        target: previewCtrl

        function onPathChanged(): void {
            scroller.contentY = 0
        }

        function onMarkdownRevisionChanged(): void {
            mdModel.loadRevision(previewCtrl.markdownRevision)
            textWell.markdownList.positionViewAtBeginning()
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
