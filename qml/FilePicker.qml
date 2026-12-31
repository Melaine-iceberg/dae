pragma ComponentBehavior: Bound
import QtQuick
import QtQml.Models
import dae 1.0
import "Localize.js" as Localize

// The Linux file/folder picker. Windows keeps the native dialogs: Explorer is
// part of the shell there, and its places and namespace are worth having.
// Linux has no required system picker (Qt falls back to an unthemed widget
// dialog when no portal is running), so this page browses with the same
// `DirectoryListModel` the shell uses and stays inside dae's own modal stack.
//
// The layout follows the mainstream desktop file dialogs (GTK file chooser,
// Dolphin, the Windows common item dialog, the macOS panels): places and
// mounted volumes on the left; back / forward / up and a breadcrumb path bar
// that turns into an editable location on the right (Ctrl+L); an in-folder
// search box; a sortable details list; and — in save mode — a file name field
// above the Cancel / Save row. New folder lives in the footer, hidden files and
// the file type filter sit above the list, and a replace or new-folder question
// is asked in a sheet inside this dialog instead of a second native window.
//
// One component covers the three verbs the shell asks for (open a file, save a
// file, choose a folder) so a call site picks options and receives a native
// path back; `FileDialog` remains the Windows implementation in the hosts.
FocusScope {
    id: root

    property bool dark: true
    property color accent: Theme.accent
    property string title: ""
    /// "open" selects one file, "save" names a file in the current folder,
    /// "folder" selects a directory.
    property string mode: "open"
    /// Qt FileDialog-style patterns: "Images (*.png *.jpg)". Empty shows every
    /// file. Directories are always listed so the user can navigate.
    property var nameFilters: []
    property string defaultSuffix: ""
    property string startFolder: ""
    /// Hidden rows are opt-in, as in the system dialogs.
    property bool showHidden: false
    /// Open mode only: Ctrl/Shift click builds a multi-file selection and the
    /// accepted result is an array instead of one path. Set by `pick()` for
    /// portal requests that allow multiple files.
    property bool multiple: false
    /// Initial name for save dialogs; its stem is selected on open.
    property string initialName: ""
    /// Caller-supplied accept label (the portal's `accept_label`), empty for
    /// the mode's own label.
    property string acceptLabel: ""
    /// Caller-supplied portal choices (`[{ id, label, options: [{ id, label }], initial }]`).
    property var portalChoices: []
    /// Live map of choice id -> selected string value while the picker is open.
    property var choiceValues: ({})
    /// Index into `portalChoices` whose option popup is open, or -1.
    property int openChoiceMenuIndex: -1
    property real choiceMenuX: 0
    property real choiceMenuY: 0
    property real choiceMenuWidth: 180

    property string current: ""
    property string selectedPath: ""
    /// Every selected row. `selectedPath` stays the primary/current row so
    /// the folder and save paths keep one meaning; in a multi-select open
    /// request this list is what the accept button returns.
    property var selectedPaths: []
    /// Where a Shift-click range starts.
    property string selectionAnchor: ""
    property bool suppressCursorSync: false
    property string errorText: ""
    property string searchText: ""
    property int filterIndex: 0
    property string sortKey: "name"
    property string sortOrder: "asc"
    property var historyBack: []
    property var historyForward: []
    property bool editingPath: false
    property bool filterMenuOpen: false
    property real filterMenuX: 0
    property real filterMenuY: 0
    property real filterMenuWidth: 180
    property bool newFolderOpen: false
    property string newFolderError: ""
    property bool folderCreatePending: false
    /// Extensions of the selected name filter, refreshed when the proxy
    /// invalidates. The filter runs once per row, so it reads this cache and
    /// never re-parses the pattern list.
    property var activeExtensions: []
    property string overwritePath: ""
    property string overwriteName: ""
    /// A path to select (or accept) once the next listing finishes.
    property string pendingPath: ""
    property bool pendingAccept: false
    property string pendingError: ""
    property string typeAhead: ""
    property double typeAheadAt: 0
    /// Set by `pick()`; cleared before it is invoked so a cancel or a second
    /// pick cannot deliver the previous request's answer.
    property var acceptCallback: null

    readonly property bool saving: root.mode === "save"
    readonly property bool folderMode: root.mode === "folder"
    readonly property bool sheetOpen: root.newFolderOpen || root.overwritePath !== ""
    readonly property string defaultTitle: root.saving
        ? qsTr("保存")
        : (root.folderMode ? qsTr("选择") : qsTr("打开"))
    readonly property string heading: root.title !== "" ? root.title : root.defaultTitle
    readonly property string confirmLabel: root.acceptLabel !== ""
        ? root.acceptLabel.replace(/_/g, "") : root.defaultTitle
    readonly property var parsedFilters: root.parseFilters(root.nameFilters)
    readonly property var openChoiceOptions: {
        const list = Array.isArray(root.portalChoices) ? root.portalChoices : []
        const index = root.openChoiceMenuIndex
        if (index < 0 || index >= list.length)
            return []
        const item = list[index]
        return item && Array.isArray(item.options) ? item.options : []
    }
    readonly property string openChoiceId: {
        const list = Array.isArray(root.portalChoices) ? root.portalChoices : []
        const index = root.openChoiceMenuIndex
        if (index < 0 || index >= list.length)
            return ""
        const item = list[index]
        return item && typeof item.id === "string" ? item.id : ""
    }
    readonly property int activeFilterIndex: {
        const list = root.parsedFilters
        if (list.length === 0)
            return 0
        return Math.max(0, Math.min(list.length - 1, root.filterIndex))
    }
    readonly property bool hasFilterChoice: root.parsedFilters.length > 1
    readonly property string activeFilterLabel: root.parsedFilters.length > 0
        ? root.parsedFilters[root.activeFilterIndex].label : ""
    readonly property var crumbs: root.buildCrumbs(root.current)

    /// DirectoryListModel's role ids (`crates/dae-qt/src/model.rs`) and
    /// SidebarModel's path id (`crates/dae-qt/src/sidebar_model.rs`): JS reads
    /// rows through `data(index, role)` for type-ahead and for the sidebars'
    /// keyboard cursors.
    readonly property int modelNameRole: 0x0100
    readonly property int modelPathRole: 0x0101
    readonly property int sidebarPathRole: 0x0202

    readonly property color textColor: Theme.ink
    readonly property color mutedColor: Theme.inkSecondary
    readonly property color fieldColor: Theme.field
    readonly property color hairline: Theme.hairline

    signal closed()

    visible: false
    z: 1008
    focus: visible

    Accessible.role: Accessible.Dialog
    Accessible.name: root.heading

    /// The entry point. `onAccepted` runs only for a confirmed choice; a
    /// canceled or replaced pick never calls it. In a multi-select open
    /// request the callback receives an array of paths; otherwise one path.
    function pick(options: var, onAccepted: var): void {
        const opts = options || {}
        root.title = String(opts.title || "")
        root.mode = opts.mode === "save" || opts.mode === "folder" ? String(opts.mode) : "open"
        root.multiple = opts.multiple === true && root.mode === "open"
        root.initialName = String(opts.fileName || "")
        root.acceptLabel = String(opts.acceptLabel || "")
        root.portalChoices = Array.isArray(opts.choices) ? opts.choices : []
        root.choiceValues = root.initChoiceValues(root.portalChoices)
        root.openChoiceMenuIndex = -1
        root.filterIndex = 0
        root.nameFilters = opts.nameFilters || []
        root.defaultSuffix = String(opts.defaultSuffix || "")
        root.startFolder = String(opts.startFolder || "")
        root.filterIndex = Math.max(0, Number(opts.filterIndex) || 0)
        root.acceptCallback = typeof onAccepted === "function" ? onAccepted : null
        root.showHidden = opts.showHidden === true
        root.present()
    }

    function present(): void {
        root.current = ""
        root.selectedPath = ""
        root.selectedPaths = []
        root.selectionAnchor = ""
        root.errorText = ""
        root.searchText = ""
        searchInput.text = ""
        root.sortKey = "name"
        root.sortOrder = "asc"
        root.editingPath = false
        root.filterMenuOpen = false
        root.openChoiceMenuIndex = -1
        root.newFolderOpen = false
        root.newFolderError = ""
        root.folderCreatePending = false
        root.overwritePath = ""
        root.overwriteName = ""
        root.pendingPath = ""
        root.pendingAccept = false
        root.pendingError = ""
        root.historyBack = []
        root.historyForward = []
        root.typeAhead = ""
        root.typeAheadAt = 0
        fileNameInput.text = root.initialName
        root.refreshVisibleFilter()
        root.visible = true
        root.browse(root.initialFolder())
        placesModel.refresh()
        modalFrame.activateModal()
        Qt.callLater(function () {
            if (!root.visible)
                return
            modalFrame.activateModal()
            if (root.saving) {
                fileNameInput.focusInput()
                root.selectFileNameStem()
            } else {
                fileList.forceActiveFocus()
            }
        })
    }

    function close(): void {
        if (!root.visible)
            return
        root.visible = false
        root.acceptCallback = null
        root.filterMenuOpen = false
        root.openChoiceMenuIndex = -1
        root.portalChoices = []
        root.choiceValues = ({})
        root.newFolderOpen = false
        root.folderCreatePending = false
        root.overwritePath = ""
        root.overwriteName = ""
        root.editingPath = false
        root.pendingPath = ""
        root.pendingAccept = false
        root.pendingError = ""
        fileNameInput.text = ""
        searchInput.text = ""
        root.searchText = ""
        root.closed()
    }

    /// Escape unwinds one layer: the filter popup, a sheet, the path editor,
    /// and only then the dialog itself.
    function dismiss(): void {
        if (root.filterMenuOpen) {
            root.filterMenuOpen = false
            return
        }
        if (root.openChoiceMenuIndex >= 0) {
            root.openChoiceMenuIndex = -1
            return
        }
        if (root.sheetOpen) {
            if (root.newFolderOpen)
                root.cancelNewFolder()
            else
                root.cancelOverwrite()
            return
        }
        if (root.editingPath) {
            root.endPathEdit(true)
            return
        }
        root.close()
    }

    function finish(path: var): void {
        const callback = root.acceptCallback
        const choices = root.collectChoices()
        root.acceptCallback = null
        root.close()
        if (callback !== null)
            callback(path, choices)
    }

    function initChoiceValues(choices: var): var {
        const values = {}
        const list = Array.isArray(choices) ? choices : []
        for (let index = 0; index < list.length; index += 1) {
            const item = list[index]
            if (!item || typeof item.id !== "string")
                continue
            const opts = Array.isArray(item.options) ? item.options : []
            let initial = String(item.initial || "")
            if (opts.length === 0) {
                initial = initial === "true" ? "true" : "false"
            } else if (initial === "") {
                const first = opts[0]
                initial = first && first.id !== undefined ? String(first.id) : ""
            }
            values[item.id] = initial
        }
        return values
    }

    function setChoiceValue(id: string, value: string): void {
        const next = Object.assign({}, root.choiceValues)
        next[id] = value
        root.choiceValues = next
    }

    function choiceValue(id: string, fallback: string): string {
        const values = root.choiceValues || {}
        if (Object.prototype.hasOwnProperty.call(values, id))
            return String(values[id])
        return fallback
    }

    function choiceOptionLabel(choice: var, selectedId: string): string {
        const opts = choice && Array.isArray(choice.options) ? choice.options : []
        for (let index = 0; index < opts.length; index += 1) {
            const opt = opts[index]
            if (opt && String(opt.id) === selectedId)
                return String(opt.label || opt.id).replace(/_/g, "")
        }
        if (opts.length > 0 && opts[0])
            return String(opts[0].label || opts[0].id || "").replace(/_/g, "")
        return ""
    }

    function collectChoices(): var {
        const out = []
        const list = Array.isArray(root.portalChoices) ? root.portalChoices : []
        for (let index = 0; index < list.length; index += 1) {
            const item = list[index]
            if (!item || typeof item.id !== "string")
                continue
            out.push([item.id, root.choiceValue(item.id, String(item.initial || ""))])
        }
        return out
    }

    function toggleChoiceMenu(index: int, anchorItem: Item): void {
        if (root.openChoiceMenuIndex === index) {
            root.openChoiceMenuIndex = -1
            return
        }
        root.filterMenuOpen = false
        const list = Array.isArray(root.portalChoices) ? root.portalChoices : []
        if (index < 0 || index >= list.length)
            return
        const item = list[index]
        const opts = item && Array.isArray(item.options) ? item.options : []
        if (opts.length === 0)
            return
        const mapped = anchorItem.mapToItem(contentRoot, 0, 0)
        const menuWidth = Math.max(160, Math.min(260, anchorItem.width))
        const menuHeight = opts.length * 27 + 8
        root.choiceMenuWidth = menuWidth
        root.choiceMenuX = Math.max(0, Math.min(mapped.x,
                                                contentRoot.width - menuWidth))
        root.choiceMenuY = Math.max(0, mapped.y - menuHeight - 4)
        root.openChoiceMenuIndex = index
    }

    function initialFolder(): string {
        if (root.startFolder !== "") {
            const start = root.expand(root.startFolder)
            if (start !== "" && Workspace.pathIsDirectory(start))
                return start
        }
        const home = root.normalize(String(Workspace.homeDirectory || ""))
        if (home !== "" && Workspace.pathIsDirectory(home))
            return home
        return "/"
    }

    /// Expands a leading `~` (the system dialogs do it; a typed path in dae
    /// should too) and drops trailing separators so `browse("/a/")` and a
    /// selected row at `/a` name the same directory.
    function expand(path: string): string {
        let text = String(path || "").trim()
        if (text === "~" || text.indexOf("~/") === 0) {
            const home = String(Workspace.homeDirectory || "").replace(/[\\/]+$/, "")
            if (home !== "")
                text = home + text.substring(1)
        }
        return root.normalize(text)
    }

    function normalize(path: string): string {
        let next = String(path || "").trim()
        while (next.length > 1 && /[\\/]$/.test(next)
               && !/^[A-Za-z]:[\\/]$/.test(next))
            next = next.substring(0, next.length - 1)
        return next
    }

    function parentOf(path: string): string {
        if (path === "/" || path === "")
            return path
        const index = Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\"))
        if (index <= 0)
            return "/"
        if (index === 2 && /^[A-Za-z]:/.test(path))
            return path.substring(0, 3)
        return path.substring(0, index)
    }

    /// Joins a folder and an entry name the way `DirectoryListModel` spells
    /// `filePath`: `/` itself takes no second slash, every other base does.
    function joinPath(directory: string, name: string): string {
        const base = root.normalize(directory)
        if (base === "/" || /^[A-Za-z]:[\\/]$/.test(base))
            return base + name
        return base + "/" + name
    }

    function basename(path: string): string {
        const text = root.normalize(path)
        if (text === "" || text === "/" || /^[A-Za-z]:[\\/]$/.test(text))
            return text
        const index = Math.max(text.lastIndexOf("/"), text.lastIndexOf("\\"))
        return index >= 0 ? text.substring(index + 1) : text
    }

    function samePath(left: string, right: string): bool {
        if (left === "" || right === "")
            return false
        return root.normalize(left) === root.normalize(right)
    }

    /// Pulls the label and extensions out of the same `Name (*.ext *.ext2)`
    /// syntax the native dialogs take, so call sites keep one filter string
    /// per verb. A filter with no `*.` token (for example `All (*)`) means
    /// every file. Each entry stays separate so a caller with several types
    /// gets a real selector instead of a union of all of them.
    function parseFilters(filters: var): var {
        const result = []
        const list = filters || []
        for (let index = 0; index < list.length; index += 1) {
            const spec = String(list[index] || "")
            if (spec === "")
                continue
            const match = spec.match(/\(([^)]*)\)/)
            const label = (match
                ? spec.substring(0, match.index) : spec).trim() || spec
            const extensions = []
            if (match) {
                const tokens = match[1].split(/\s+/)
                for (let token = 0; token < tokens.length; token += 1) {
                    if (tokens[token].indexOf("*.") !== 0)
                        continue
                    const extension = tokens[token].substring(2).toLowerCase()
                    if (extension !== "" && extensions.indexOf(extension) < 0)
                        extensions.push(extension)
                }
            }
            result.push({ label: label, extensions: extensions })
        }
        return result
    }

    /// Crumbs for the path bar. Built here rather than from the model's
    /// `breadcrumbNames` because the bar must move with `current` the moment
    /// a folder is entered, before the listing reports its own breadcrumbs.
    function buildCrumbs(path: string): var {
        const text = root.normalize(path)
        const crumbs = []
        if (text === "")
            return crumbs
        let rest = ""
        let current = ""
        if (/^[A-Za-z]:[\\/]/.test(text)) {
            current = text.substring(0, 3)
            rest = text.substring(3)
            crumbs.push({ name: current, path: current })
        } else if (text.charAt(0) === "/") {
            current = "/"
            rest = text.substring(1)
            crumbs.push({ name: "/", path: "/" })
        } else {
            crumbs.push({ name: text, path: text })
            return crumbs
        }
        const parts = rest.split(/[\\/]+/)
        for (let index = 0; index < parts.length; index += 1) {
            const part = parts[index]
            if (part === "")
                continue
            if (current === "/")
                current = "/" + part
            else if (/^[A-Za-z]:[\\/]$/.test(current))
                current = current + part
            else
                current = current + "/" + part
            crumbs.push({ name: part, path: current })
        }
        return crumbs
    }

    function visibleRowPath(row: int): string {
        if (row < 0 || row >= visibleModel.rowCount())
            return ""
        return String(visibleModel.data(visibleModel.index(row, 0),
                                        root.modelPathRole) || "")
    }

    function visibleIndexForPath(path: string): int {
        if (path === "")
            return -1
        const count = visibleModel.rowCount()
        for (let row = 0; row < count; row += 1) {
            if (root.visibleRowPath(row) === path)
                return row
        }
        return -1
    }

    /// Keeps the dialog's own state consistent after the proxy's input
    /// changed (hidden toggle, filter choice, search text). The list cursor
    /// is dropped first so a row that slid into its old index cannot become
    /// selected behind the user's back.
    function refreshVisibleFilter(): void {
        const list = root.parseFilters(root.nameFilters)
        const index = list.length === 0 ? 0
            : Math.max(0, Math.min(list.length - 1, root.filterIndex))
        root.activeExtensions = list.length === 0 ? [] : list[index].extensions
        visibleModel.invalidate()
        // The list cursor is dropped while the model shifts, then put back on
        // the selected row if it is still visible; a stale index would
        // otherwise select whichever row slid under it.
        root.setCurrentRow(-1)
        const kept = []
        for (let index = 0; index < root.selectedPaths.length; index += 1) {
            const path = String(root.selectedPaths[index] || "")
            if (path !== "" && (root.visibleIndexForPath(path) >= 0
                    || (root.folderMode && path === root.current)))
                kept.push(path)
        }
        if (kept.length !== root.selectedPaths.length)
            root.selectedPaths = kept
        if (root.selectedPath !== "" && kept.indexOf(root.selectedPath) < 0)
            root.selectedPath = kept.length > 0 ? kept[kept.length - 1] : ""
        if (root.selectionAnchor !== ""
                && root.visibleIndexForPath(root.selectionAnchor) < 0)
            root.selectionAnchor = root.selectedPath
        const keep = root.selectedPath !== ""
            ? root.visibleIndexForPath(root.selectedPath) : -1
        if (keep >= 0)
            root.setCurrentRow(keep)
    }

    function setSearchText(value: string): void {
        const next = String(value || "")
        if (searchInput.text !== next)
            searchInput.text = next
        if (root.searchText === next)
            return
        root.searchText = next
        root.errorText = ""
    }

    function browse(path: string): void {
        root.openDirectory(path, true)
    }

    function openDirectory(path: string, record: bool): void {
        const target = root.expand(path)
        if (target === "")
            return
        if (!Workspace.pathIsDirectory(target)) {
            root.errorText = qsTr("文件夹不存在")
            return
        }
        if (record && root.current !== "" && root.current !== target) {
            root.historyBack = root.historyBack.concat([root.current])
            root.historyForward = []
        }
        root.errorText = ""
        root.editingPath = false
        root.filterMenuOpen = false
        root.openChoiceMenuIndex = -1
        root.newFolderOpen = false
        root.newFolderError = ""
        root.overwritePath = ""
        root.overwriteName = ""
        root.pendingPath = ""
        root.pendingAccept = false
        root.pendingError = ""
        if (root.searchText !== "") {
            searchInput.text = ""
            root.searchText = ""
        }
        root.current = target
        root.selectedPath = root.folderMode ? target : ""
        root.selectedPaths = root.folderMode ? [target] : []
        root.selectionAnchor = root.selectedPath
        root.typeAhead = ""
        pathInput.text = target
        // Clear the cursor before the model resets: a same-family row at the
        // old index would otherwise become current in the new folder and
        // `onCurrentItemChanged` would select it behind the user's back.
        root.setCurrentRow(-1)
        browser.setOrder(root.sortKey, root.sortOrder, "foldersFirst")
        browser.load(target)
    }

    function goBack(): void {
        if (root.historyBack.length === 0)
            return
        const target = root.historyBack[root.historyBack.length - 1]
        root.historyBack = root.historyBack.slice(0, root.historyBack.length - 1)
        if (root.current !== "")
            root.historyForward = root.historyForward.concat([root.current])
        root.openDirectory(target, false)
        fileList.forceActiveFocus()
    }

    function goForward(): void {
        if (root.historyForward.length === 0)
            return
        const target = root.historyForward[root.historyForward.length - 1]
        root.historyForward = root.historyForward.slice(0, root.historyForward.length - 1)
        if (root.current !== "")
            root.historyBack = root.historyBack.concat([root.current])
        root.openDirectory(target, false)
        fileList.forceActiveFocus()
    }

    function goUp(): void {
        if (root.current === "")
            return
        const parent = root.parentOf(root.current)
        if (parent !== root.current)
            root.browse(parent)
    }

    function beginPathEdit(): void {
        if (root.current === "")
            return
        root.filterMenuOpen = false
        root.editingPath = true
        pathInput.text = root.current
        Qt.callLater(function () {
            if (root.visible && root.editingPath) {
                pathInput.forceActiveFocus()
                pathInput.selectAll()
            }
        })
    }

    function endPathEdit(restoreFocus: bool): void {
        if (!root.editingPath)
            return
        root.editingPath = false
        pathInput.text = root.current
        if (restoreFocus)
            fileList.forceActiveFocus()
    }

    /// Enter in the location field. A folder navigates; a file path is picked
    /// in open mode (a pasted path is how people use an editable location),
    /// and in save mode its folder becomes current with the name filled in.
    function submitPath(): void {
        const raw = String(pathInput.text || "")
        if (raw.trim() === "")
            return
        const target = root.expand(String(Workspace.expandTypedPath(raw)))
        if (target === "")
            return
        if (Workspace.pathIsDirectory(target)) {
            root.browse(target)
            fileList.forceActiveFocus()
            return
        }
        const parent = root.parentOf(target)
        if (root.mode === "open" && parent !== target
                && Workspace.pathIsDirectory(parent)) {
            if (parent === root.current) {
                const row = browser.indexOfPath(target)
                if (row >= 0 && !browser.isDirectoryAt(row)) {
                    root.editingPath = false
                    pathInput.text = root.current
                    root.selectPath(target)
                    root.accept()
                    return
                }
                root.errorText = qsTr("文件不存在")
                pathInput.forceActiveFocus()
                pathInput.selectAll()
                return
            }
            root.browse(parent)
            root.pendingPath = target
            root.pendingAccept = true
            root.pendingError = qsTr("文件不存在")
            fileList.forceActiveFocus()
            return
        }
        if (root.saving && parent !== target && Workspace.pathIsDirectory(parent)) {
            const name = root.basename(target)
            if (name !== "") {
                if (parent !== root.current)
                    root.browse(parent)
                root.setFileNameFromRow(name)
                fileNameInput.focusInput()
                return
            }
        }
        root.errorText = qsTr("文件夹不存在")
        pathInput.forceActiveFocus()
        pathInput.selectAll()
    }

    function sortBy(key: string): void {
        if (root.sortKey === key)
            root.sortOrder = root.sortOrder === "asc" ? "desc" : "asc"
        else {
            root.sortKey = key
            root.sortOrder = "asc"
        }
        root.setCurrentRow(-1)
        browser.setOrder(root.sortKey, root.sortOrder, "foldersFirst")
    }

    function reloadListing(): void {
        if (root.current === "" || !Workspace.pathIsDirectory(root.current))
            return
        root.setCurrentRow(-1)
        browser.reload()
    }

    function toggleFilterMenu(): void {
        if (root.filterMenuOpen) {
            root.filterMenuOpen = false
            return
        }
        root.openFilterMenu()
    }

    function openFilterMenu(): void {
        if (!root.hasFilterChoice)
            return
        root.openChoiceMenuIndex = -1
        const point = filterButton.mapToItem(contentRoot, 0, 0)
        const rows = root.parsedFilters.length
        const height = rows * 27 + 7
        root.filterMenuWidth = Math.max(160, Math.min(280, filterButton.width))
        root.filterMenuX = Math.max(0, Math.min(point.x,
                                               contentRoot.width - root.filterMenuWidth))
        root.filterMenuY = Math.max(0, point.y - height - 4)
        root.filterMenuOpen = true
    }

    function setFilter(index: int): void {
        root.filterMenuOpen = false
        if (index === root.filterIndex)
            return
        root.filterIndex = index
        root.errorText = ""
        fileList.forceActiveFocus()
    }

    function beginNewFolder(): void {
        if (root.current === "")
            return
        root.filterMenuOpen = false
        root.editingPath = false
        root.errorText = ""
        root.newFolderError = ""
        root.overwritePath = ""
        root.overwriteName = ""
        root.newFolderOpen = true
        newFolderInput.text = ""
        Qt.callLater(function () {
            if (root.newFolderOpen)
                newFolderInput.focusInput()
        })
    }

    function cancelNewFolder(): void {
        root.newFolderOpen = false
        root.newFolderError = ""
        Qt.callLater(function () {
            if (root.visible && !root.sheetOpen)
                fileList.forceActiveFocus()
        })
    }

    function submitNewFolder(): void {
        if (!root.newFolderOpen)
            return
        const name = String(newFolderInput.text || "").trim()
        if (name === "") {
            root.newFolderError = qsTr("名称不能为空")
            return
        }
        if (name === "." || name === ".." || name.indexOf("/") >= 0
                || name.indexOf("\\") >= 0) {
            root.newFolderError = qsTr("文件夹名称无效")
            return
        }
        const target = root.joinPath(root.current, name)
        if (browser.indexOfPath(target) >= 0) {
            root.newFolderError = qsTr("已存在同名文件夹")
            return
        }
        root.newFolderOpen = false
        root.newFolderError = ""
        root.folderCreatePending = true
        root.pendingPath = target
        root.pendingAccept = false
        root.pendingError = ""
        Workspace.createFolder(root.current, name)
    }

    function cancelOverwrite(): void {
        root.overwritePath = ""
        root.overwriteName = ""
        root.errorText = ""
        Qt.callLater(function () {
            if (root.visible && !root.sheetOpen) {
                fileNameInput.focusInput()
                fileNameInput.selectAll()
            }
        })
    }

    function confirmOverwrite(): void {
        const target = root.overwritePath
        if (target === "")
            return
        root.overwritePath = ""
        root.overwriteName = ""
        root.finish(target)
    }

    /// Runs when the listing finishes after a pending create or typed path.
    function applyPending(): void {
        if (!browser.finished || root.pendingPath === "")
            return
        const target = root.pendingPath
        const accept = root.pendingAccept
        const missing = root.pendingError
        root.pendingPath = ""
        root.pendingAccept = false
        root.pendingError = ""
        const sourceRow = browser.indexOfPath(target)
        if (sourceRow < 0) {
            if (missing !== "")
                root.errorText = missing
            return
        }
        root.selectPath(target)
        const visibleRow = root.visibleIndexForPath(target)
        if (visibleRow >= 0) {
            root.setCurrentRow(visibleRow)
            fileList.positionViewAtIndex(visibleRow, ListView.Contain)
        }
        if (accept && !browser.isDirectoryAt(sourceRow))
            root.accept()
    }

    function handleOperationFinished(kind: string, focus: string): void {
        if (!root.visible || kind !== "create" || !root.folderCreatePending)
            return
        root.folderCreatePending = false
        const target = String(focus || root.pendingPath)
        if (target === "" || root.current === ""
                || root.parentOf(target) !== root.current)
            return
        root.pendingPath = target
        root.pendingAccept = false
        root.pendingError = ""
        browser.reload()
    }

    function handleOperationFailed(kind: string, message: string): void {
        if (!root.visible || kind !== "create" || !root.folderCreatePending)
            return
        root.folderCreatePending = false
        root.pendingPath = ""
        root.pendingAccept = false
        root.pendingError = ""
        root.errorText = Localize.message(String(message))
    }

    /// Shortcuts common to the desktop file dialogs live here, on the keys
    /// the modal frame does not consume itself.
    function handleKey(event: var): void {
        if (root.sheetOpen)
            return
        const ctrl = (event.modifiers & Qt.ControlModifier) !== 0
        const alt = (event.modifiers & Qt.AltModifier) !== 0
        const meta = (event.modifiers & Qt.MetaModifier) !== 0
        const shift = (event.modifiers & Qt.ShiftModifier) !== 0
        if (ctrl && !alt && event.key === Qt.Key_A
                && root.multiple && root.mode === "open") {
            const count = visibleModel.rowCount()
            const list = []
            for (let row = 0; row < count; row += 1) {
                const path = root.visibleRowPath(row)
                if (path !== "")
                    list.push(path)
            }
            root.selectedPaths = list
            root.selectedPath = list.length > 0 ? list[list.length - 1] : ""
            root.selectionAnchor = list.length > 0 ? list[0] : ""
            root.errorText = ""
            event.accepted = true
            return
        }
        if (ctrl && !alt && event.key === Qt.Key_L) {
            root.beginPathEdit()
            event.accepted = true
            return
        }
        if (ctrl && !alt && event.key === Qt.Key_F) {
            searchInput.focusInput()
            searchInput.selectAll()
            event.accepted = true
            return
        }
        if (ctrl && !alt && event.key === Qt.Key_H) {
            root.showHidden = !root.showHidden
            event.accepted = true
            return
        }
        if (ctrl && shift && !alt && event.key === Qt.Key_N) {
            root.beginNewFolder()
            event.accepted = true
            return
        }
        if (event.key === Qt.Key_F5) {
            root.reloadListing()
            event.accepted = true
            return
        }
        if (alt && event.key === Qt.Key_Left) {
            root.goBack()
            event.accepted = true
            return
        }
        if (alt && event.key === Qt.Key_Right) {
            root.goForward()
            event.accepted = true
            return
        }
        if (alt && event.key === Qt.Key_Up) {
            root.goUp()
            event.accepted = true
            return
        }
        if (root.editingPath || root.sheetOpen || root.filterMenuOpen)
            return
        if (!fileList.activeFocus || ctrl || alt || meta)
            return
        if (event.key === Qt.Key_Backspace) {
            root.goUp()
            event.accepted = true
            return
        }
        const text = String(event.text || "")
        if (text.length === 0 || text.charCodeAt(0) < 32)
            return
        const now = Date.now()
        if (now - root.typeAheadAt > 900)
            root.typeAhead = ""
        root.typeAheadAt = now
        root.typeAhead += text
        root.jumpToPrefix(root.typeAhead)
        event.accepted = true
    }

    /// Type-ahead: selects the first visible row whose name starts with the
    /// accumulated keystrokes. Runs over the proxy so a hidden or filtered
    /// row is never selected.
    function jumpToPrefix(needle: string): void {
        const count = visibleModel.rowCount()
        if (count <= 0 || needle === "")
            return
        const query = needle.toLowerCase()
        const start = fileList.currentIndex >= 0
            ? fileList.currentIndex % count : 0
        for (let offset = 0; offset < count; offset += 1) {
            const index = (start + offset) % count
            const modelIndex = visibleModel.index(index, 0)
            const name = String(visibleModel.data(modelIndex, root.modelNameRole) || "")
            if (name.toLowerCase().indexOf(query) !== 0)
                continue
            const path = String(visibleModel.data(modelIndex, root.modelPathRole) || "")
            if (path === "")
                continue
            root.selectPath(path)
            root.setCurrentRow(index)
            fileList.positionViewAtIndex(index, ListView.Contain)
            if (root.saving && !Workspace.pathIsDirectory(path))
                root.setFileNameFromRow(name)
            return
        }
    }

    /// Sets the list cursor without letting `onCurrentItemChanged` treat the
    /// move as a keyboard navigation that should collapse a multi-selection.
    function setCurrentRow(index: int): void {
        root.suppressCursorSync = true
        fileList.currentIndex = index
        root.suppressCursorSync = false
    }

    /// Arrow keys move the list's current item; selection follows it. Reads
    /// the delegate's required properties, which are not declared on Item.
    function syncCurrentRow(): void {
        if (root.suppressCursorSync)
            return
        const item = fileList.currentItem
        if (item === null)
            return
        // qmllint disable missing-property
        const path = String(item.filePath || "")
        const name = String(item.fileName || "")
        const isDirectory = Boolean(item.isDir)
        // qmllint enable missing-property
        if (path === "" || path === root.selectedPath)
            return
        root.selectPath(path)
        if (!isDirectory && root.saving)
            root.setFileNameFromRow(name)
    }

    function selectPath(path: string): void {
        root.selectedPath = path
        root.selectedPaths = path === "" ? [] : [path]
        root.selectionAnchor = path
        root.errorText = ""
    }

    function toggleSelection(path: string): void {
        const list = root.selectedPaths.slice()
        const at = list.indexOf(path)
        if (at >= 0)
            list.splice(at, 1)
        else
            list.push(path)
        root.selectedPaths = list
        root.selectionAnchor = path
        root.selectedPath = list.indexOf(path) >= 0
            ? path
            : (list.length > 0 ? list[list.length - 1] : "")
        root.errorText = ""
    }

    function selectRange(path: string, additive: bool): void {
        const anchorIndex = root.visibleIndexForPath(root.selectionAnchor)
        const targetIndex = root.visibleIndexForPath(path)
        if (anchorIndex < 0 || targetIndex < 0) {
            root.selectPath(path)
            return
        }
        const first = Math.min(anchorIndex, targetIndex)
        const last = Math.max(anchorIndex, targetIndex)
        const list = additive ? root.selectedPaths.slice() : []
        for (let row = first; row <= last; row += 1) {
            const entry = root.visibleRowPath(row)
            if (entry !== "" && list.indexOf(entry) < 0)
                list.push(entry)
        }
        root.selectedPaths = list
        root.selectedPath = path
        root.errorText = ""
    }

    /// Mirrors the save dialogs' file field: the row's name fills the field
    /// and the stem is selected so typing replaces the name, not the suffix.
    function selectFileNameStem(): void {
        const text = String(fileNameInput.text || "")
        const dot = text.lastIndexOf(".")
        const end = dot > 0 ? dot : text.length
        fileNameInput.select(0, end)
    }

    function setFileNameFromRow(name: string): void {
        root.overwritePath = ""
        root.overwriteName = ""
        fileNameInput.text = name
        root.selectFileNameStem()
    }

    function withSuffix(name: string): string {
        if (root.defaultSuffix === "")
            return name
        // A dot in the name means the user chose their own extension, or a
        // dotfile that already carries the suffix.
        if (name.lastIndexOf(".") >= 0)
            return name
        return name + "." + root.defaultSuffix
    }

    function accept(): void {
        if (root.folderMode) {
            const target = root.selectedPath !== "" ? root.selectedPath : root.current
            if (target !== "" && Workspace.pathIsDirectory(target))
                root.finish(target)
            else
                root.errorText = qsTr("请选择文件夹")
            return
        }
        if (!browser.finished) {
            root.errorText = qsTr("正在读取文件夹…")
            return
        }
        if (root.mode === "open") {
            const chosen = root.selectedPaths.length > 0
                ? root.selectedPaths.slice()
                : (root.selectedPath !== "" ? [root.selectedPath] : [])
            if (chosen.length === 0) {
                root.errorText = qsTr("请选择一个文件")
                return
            }
            if (chosen.length === 1 && Workspace.pathIsDirectory(chosen[0])) {
                root.browse(chosen[0])
                return
            }
            const files = chosen.filter(function (path) {
                return path !== "" && !Workspace.pathIsDirectory(path)
            })
            if (files.length === 0) {
                root.errorText = qsTr("请选择一个文件")
                return
            }
            root.finish(root.multiple ? files : files[0])
            return
        }
        // Save mode: the target is the current folder plus the typed name.
        const typed = String(fileNameInput.text || "").trim()
        if (typed === "") {
            root.errorText = qsTr("请输入文件名")
            fileNameInput.focusInput()
            return
        }
        if (typed === "." || typed === ".." || typed.indexOf("/") >= 0
                || typed.indexOf("\\") >= 0) {
            root.errorText = qsTr("文件名无效")
            fileNameInput.focusInput()
            return
        }
        const name = root.withSuffix(typed)
        const target = root.joinPath(root.current, name)
        const row = browser.indexOfPath(target)
        if (row >= 0) {
            if (browser.isDirectoryAt(row)) {
                root.errorText = qsTr("已存在同名文件夹")
                return
            }
            root.errorText = ""
            root.overwritePath = target
            root.overwriteName = name
            Qt.callLater(function () {
                if (root.overwritePath !== "")
                    sheetConfirmButton.forceActiveFocus()
            })
            return
        }
        root.finish(target)
    }

    /// Sidebar rows: the model carries English names for the system places;
    /// the picker translates them in its own context, like the shell sidebar.
    function placeLabel(name: string): string {
        switch (name) {
        case "Home": return qsTr("主目录")
        case "Desktop": return qsTr("桌面")
        case "Documents": return qsTr("文档")
        case "Downloads": return qsTr("下载")
        case "Pictures": return qsTr("图片")
        case "Music": return qsTr("音乐")
        case "Videos": return qsTr("视频")
        default: return name
        }
    }

    function placeGlyph(icon: string): string {
        switch (icon) {
        case "home": return "home"
        case "desktop": return "desktop"
        case "documents": return "documents"
        case "downloads": return "downloads"
        case "pictures": return "pictures"
        case "music": return "music"
        case "videos": return "videos"
        case "star": return "star"
        case "disk": return "drive"
        default: return "folder"
        }
    }

    function sectionLabel(value: string): string {
        switch (value) {
        case "Pinned": return qsTr("位置")
        case "Disks": return qsTr("磁盘")
        default: return value
        }
    }

    function activatePlace(index: int): void {
        if (index < 0 || index >= placesVisible.rowCount())
            return
        const path = String(placesVisible.data(placesVisible.index(index, 0),
                                               root.sidebarPathRole) || "")
        if (path !== "")
            root.browse(path)
    }

    DirectoryListModel {
        id: browser

        // A pending selection or typed path runs once the listing lands.
        onFinishedChanged: root.applyPending()
    }

    SortFilterProxyModel {
        id: visibleModel
        sourceModel: browser
        filters: [
            FunctionFilter {
                function filter(fileName: string, isDir: bool, hidden: bool,
                                extension: string): bool {
                    if (!root.showHidden && hidden)
                        return false
                    if (root.folderMode && !isDir)
                        return false
                    const extensions = root.activeExtensions
                    if (!isDir && extensions.length > 0
                            && extensions.indexOf(String(extension).toLowerCase()) < 0)
                        return false
                    const query = String(root.searchText || "").trim().toLowerCase()
                    if (query !== ""
                            && String(fileName).toLowerCase().indexOf(query) < 0)
                        return false
                    return true
                }
            }
        ]
    }

    SidebarModel {
        id: placesModel
    }

    // Places, favourites and mounted volumes only: network/cloud rows need
    // their own dialogs, and action rows are noise inside a picker.
    SortFilterProxyModel {
        id: placesVisible
        sourceModel: placesModel
        filters: [
            FunctionFilter {
                function filter(kind: string, mounted: bool): bool {
                    return kind === "place" || kind === "favorite"
                        || (kind === "volume" && mounted)
                }
            }
        ]
    }

    onShowHiddenChanged: root.refreshVisibleFilter()
    onNameFiltersChanged: {
        root.filterIndex = 0
        root.refreshVisibleFilter()
    }
    onFilterIndexChanged: root.refreshVisibleFilter()
    onSearchTextChanged: root.refreshVisibleFilter()

    Connections {
        target: Workspace

        function onFavoritesChanged(): void {
            if (root.visible)
                placesModel.refresh()
        }

        function onPlacesChanged(): void {
            if (root.visible)
                placesModel.refresh()
        }

        function onVolumesChanged(): void {
            if (root.visible)
                placesModel.refresh()
        }

        function onOperationFinished(kind: string, focus: string): void {
            root.handleOperationFinished(String(kind), String(focus))
        }

        function onOperationFailed(kind: string, message: string): void {
            root.handleOperationFailed(String(kind), String(message))
        }
    }

    ModalOverlay {
        id: modalFrame
        anchors.fill: parent
        active: root.visible
        dark: root.dark
        accessibleTitle: root.heading
        panelWidth: Math.min(760, root.width - 40)
        panelHeight: Math.min(560, root.height - 48)
        radius: Theme.radiusXl

        onScrimCanceled: root.dismiss()
        onEscapePressed: root.dismiss()
        onKeyPressed: function (event) { root.handleKey(event) }

        Item {
            id: contentRoot
            anchors.fill: parent
            anchors.margins: 18
            enabled: !root.sheetOpen

            DialogHeader {
                id: header
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: parent.top
                title: root.heading
                onCloseRequested: root.dismiss()
            }

            Item {
                id: body
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: header.bottom
                anchors.topMargin: 10
                anchors.bottom: footer.top
                anchors.bottomMargin: 12

                // Places and volumes: the left column every desktop file
                // dialog starts with.
                Rectangle {
                    id: sidebar
                    anchors.left: parent.left
                    anchors.top: parent.top
                    anchors.bottom: parent.bottom
                    width: 168
                    radius: Theme.radiusSm
                    color: Theme.surfaceContainerLow
                    border.width: 1
                    border.color: root.hairline
                    clip: true

                    ListView {
                        id: placesList
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: parent.top
                        anchors.bottom: rootPlace.top
                        anchors.topMargin: 4
                        anchors.bottomMargin: 2
                        clip: true
                        model: placesVisible
                        boundsBehavior: Flickable.StopAtBounds
                        spacing: 1
                        activeFocusOnTab: true
                        keyNavigationEnabled: true
                        currentIndex: -1
                        section.property: "section"
                        section.criteria: ViewSection.FullString

                        Keys.onReturnPressed: function (event) {
                            root.activatePlace(placesList.currentIndex)
                            event.accepted = true
                        }
                        Keys.onEnterPressed: function (event) {
                            root.activatePlace(placesList.currentIndex)
                            event.accepted = true
                        }
                        // A ListView swallows Alt+Up as "move the cursor up";
                        // the folder-navigation chord has to be answered here.
                        Keys.onPressed: function (event) {
                            if ((event.modifiers & Qt.AltModifier) === 0)
                                return
                            if (event.key === Qt.Key_Left) {
                                root.goBack()
                                event.accepted = true
                            } else if (event.key === Qt.Key_Right) {
                                root.goForward()
                                event.accepted = true
                            } else if (event.key === Qt.Key_Up) {
                                root.goUp()
                                event.accepted = true
                            }
                        }

                        onActiveFocusChanged: {
                            if (!placesList.activeFocus
                                    || placesList.currentIndex >= 0
                                    || placesList.count === 0)
                                return
                            for (let row = 0; row < placesVisible.rowCount(); row += 1) {
                                const path = String(placesVisible.data(
                                    placesVisible.index(row, 0),
                                    root.sidebarPathRole) || "")
                                if (path !== "" && root.samePath(path, root.current)) {
                                    placesList.currentIndex = row
                                    return
                                }
                            }
                            placesList.currentIndex = 0
                        }

                        section.delegate: Item {
                            id: placeSection

                            required property string section

                            width: ListView.view.width
                            height: 24

                            Text {
                                anchors.left: parent.left
                                anchors.leftMargin: 8
                                anchors.bottom: parent.bottom
                                anchors.bottomMargin: 3
                                text: root.sectionLabel(placeSection.section)
                                color: Theme.inkTertiary
                                font.pixelSize: Theme.typeMicro
                                font.weight: Theme.weightStrong
                                textFormat: Text.PlainText
                            }
                        }

                        delegate: Item {
                            id: placeRow

                            required property int index
                            required property string name
                            required property string path
                            required property string icon

                            readonly property bool active: placeRow.path !== ""
                                && root.samePath(placeRow.path, root.current)
                            readonly property bool focused: placesList.activeFocus
                                && placesList.currentIndex === placeRow.index

                            width: placesList.width
                            height: 28

                            Rectangle {
                                anchors.fill: parent
                                anchors.leftMargin: 4
                                anchors.rightMargin: 4
                                radius: Theme.radiusSm
                                color: placeRow.active ? Theme.selection
                                    : (placeMouse.containsMouse ? Theme.hover : "transparent")
                                border.width: placeRow.focused ? 1 : 0
                                border.color: root.accent
                            }

                            Glyph {
                                x: 12
                                anchors.verticalCenter: parent.verticalCenter
                                width: 14
                                height: 14
                                kind: root.placeGlyph(placeRow.icon)
                                tint: placeRow.active ? root.textColor : root.mutedColor
                            }

                            Text {
                                anchors.left: parent.left
                                anchors.leftMargin: 34
                                anchors.right: parent.right
                                anchors.rightMargin: 8
                                anchors.verticalCenter: parent.verticalCenter
                                text: root.placeLabel(placeRow.name)
                                color: placeRow.active ? Theme.ink : root.textColor
                                font.pixelSize: Theme.typeCaption
                                elide: Text.ElideRight
                                textFormat: Text.PlainText
                            }

                            MouseArea {
                                id: placeMouse
                                anchors.fill: parent
                                hoverEnabled: true

                                Accessible.role: Accessible.ListItem
                                Accessible.name: root.placeLabel(placeRow.name)

                                onClicked: root.browse(placeRow.path)
                            }
                        }
                    }

                    // The filesystem root is always one click away, where the
                    // desktop dialogs put "Other Locations" / "Computer".
                    Item {
                        id: rootPlace
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.bottom: parent.bottom
                        height: 32

                        Rectangle {
                            anchors.fill: parent
                            anchors.leftMargin: 4
                            anchors.rightMargin: 4
                            anchors.topMargin: 2
                            anchors.bottomMargin: 4
                            radius: Theme.radiusSm
                            color: root.samePath("/", root.current)
                                ? Theme.selection
                                : (rootPlaceMouse.containsMouse ? Theme.hover : "transparent")
                        }

                        Glyph {
                            x: 12
                            anchors.verticalCenter: parent.verticalCenter
                            width: 14
                            height: 14
                            kind: "drive"
                            tint: root.samePath("/", root.current)
                                ? root.textColor : root.mutedColor
                        }

                        Text {
                            anchors.left: parent.left
                            anchors.leftMargin: 34
                            anchors.right: parent.right
                            anchors.rightMargin: 8
                            anchors.verticalCenter: parent.verticalCenter
                            text: qsTr("根目录")
                            color: root.samePath("/", root.current)
                                ? Theme.ink : root.textColor
                            font.pixelSize: Theme.typeCaption
                            elide: Text.ElideRight
                            textFormat: Text.PlainText
                        }

                        MouseArea {
                            id: rootPlaceMouse
                            anchors.fill: parent
                            hoverEnabled: true

                            Accessible.role: Accessible.ListItem
                            Accessible.name: qsTr("根目录")

                            onClicked: root.browse("/")
                        }
                    }

                    ScrollBar {
                        target: placesList
                        anchors.right: parent.right
                        anchors.rightMargin: 1
                        anchors.top: parent.top
                        anchors.bottom: rootPlace.top
                    }
                }

                Item {
                    id: mainArea
                    anchors.left: sidebar.right
                    anchors.leftMargin: 12
                    anchors.right: parent.right
                    anchors.top: parent.top
                    anchors.bottom: parent.bottom

                    Row {
                        id: navRow
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: parent.top
                        height: Theme.controlMd
                        spacing: 6

                        IconButton {
                            id: backButton
                            width: 28
                            height: 28
                            icon: "arrowLeft"
                            label: qsTr("后退")
                            enabled: root.historyBack.length > 0
                            onClicked: root.goBack()
                        }

                        IconButton {
                            id: forwardButton
                            width: 28
                            height: 28
                            icon: "arrowRight"
                            label: qsTr("前进")
                            enabled: root.historyForward.length > 0
                            onClicked: root.goForward()
                        }

                        IconButton {
                            id: upButton
                            width: 28
                            height: 28
                            icon: "arrowUp"
                            label: qsTr("上一级")
                            enabled: root.current !== ""
                                && root.parentOf(root.current) !== root.current
                            onClicked: root.goUp()
                        }

                        Rectangle {
                            id: pathField
                            width: parent.width - backButton.width - forwardButton.width
                                - upButton.width - searchInput.width - 24
                            height: parent.height
                            radius: Theme.radiusSm
                            color: root.fieldColor
                            border.width: root.editingPath ? 1.5 : 1
                            border.color: root.editingPath ? root.accent : root.hairline

                            Item {
                                id: crumbArea
                                anchors.left: parent.left
                                anchors.leftMargin: 4
                                anchors.right: editPathButton.left
                                anchors.rightMargin: 2
                                anchors.top: parent.top
                                anchors.bottom: parent.bottom
                                visible: !root.editingPath
                                clip: true

                                // Clicking the empty part of the bar edits the
                                // location, the same gesture as Explorer's
                                // address bar and Dolphin's path bar.
                                MouseArea {
                                    anchors.fill: parent
                                    onClicked: root.beginPathEdit()

                                    Accessible.role: Accessible.Button
                                    Accessible.name: qsTr("编辑路径")
                                }

                                Row {
                                    id: crumbRow
                                    anchors.verticalCenter: parent.verticalCenter
                                    x: Math.min(0, crumbArea.width - crumbRow.width)

                                    Repeater {
                                        model: root.crumbs

                                        delegate: Item {
                                            id: crumb
                                            required property var modelData
                                            required property int index

                                            width: crumbChip.width
                                                + (crumb.index < root.crumbs.length - 1
                                                   ? crumbChevron.width : 0)
                                            height: 24

                                            Rectangle {
                                                id: crumbChip
                                                width: crumbText.implicitWidth + 14
                                                height: 22
                                                anchors.verticalCenter: parent.verticalCenter
                                                radius: Theme.radiusXs
                                                color: crumbMouse.containsMouse
                                                    ? Theme.hover : "transparent"

                                                Text {
                                                    id: crumbText
                                                    anchors.centerIn: parent
                                                    text: String(crumb.modelData.name)
                                                    color: root.textColor
                                                    font.pixelSize: Theme.typeCaption
                                                    textFormat: Text.PlainText
                                                }

                                                MouseArea {
                                                    id: crumbMouse
                                                    anchors.fill: parent
                                                    hoverEnabled: true
                                                    onClicked: root.browse(
                                                        String(crumb.modelData.path))

                                                    Accessible.role: Accessible.Button
                                                    Accessible.name: qsTr("前往 %1")
                                                        .arg(String(crumb.modelData.name))
                                                }
                                            }

                                            Glyph {
                                                id: crumbChevron
                                                anchors.left: crumbChip.right
                                                anchors.verticalCenter: parent.verticalCenter
                                                width: 12
                                                height: 12
                                                visible: crumb.index < root.crumbs.length - 1
                                                kind: "chevronRight"
                                                tint: Theme.inkTertiary
                                            }
                                        }
                                    }
                                }
                            }

                            TextInput {
                                id: pathInput
                                objectName: "filePickerPath"
                                anchors.left: parent.left
                                anchors.right: parent.right
                                anchors.top: parent.top
                                anchors.bottom: parent.bottom
                                anchors.leftMargin: 9
                                anchors.rightMargin: 9
                                visible: root.editingPath
                                verticalAlignment: TextInput.AlignVCenter
                                color: root.textColor
                                selectionColor: root.accent
                                selectedTextColor: Theme.inkOnAccent
                                font.pixelSize: Theme.typeCaption
                                selectByMouse: true
                                activeFocusOnTab: true
                                clip: true

                                Accessible.role: Accessible.EditableText
                                Accessible.name: qsTr("当前文件夹")

                                onTextEdited: root.errorText = ""
                                onAccepted: root.submitPath()
                                onActiveFocusChanged: {
                                    if (!activeFocus && root.editingPath)
                                        root.endPathEdit(false)
                                }
                                Keys.onEscapePressed: function (event) {
                                    root.endPathEdit(true)
                                    event.accepted = true
                                }
                            }

                            IconButton {
                                id: editPathButton
                                anchors.right: parent.right
                                anchors.rightMargin: 2
                                anchors.verticalCenter: parent.verticalCenter
                                width: 24
                                height: 24
                                visible: !root.editingPath
                                icon: "pencil"
                                label: qsTr("编辑路径")
                                onClicked: root.beginPathEdit()
                            }
                        }

                        M3TextField {
                            id: searchInput
                            width: 150
                            fieldHeight: parent.height
                            leadingGlyph: "search"
                            clearable: true
                            inputObjectName: "filePickerSearch"
                            placeholder: qsTr("搜索")
                            accessibleName: qsTr("搜索当前文件夹")

                            onEdited: {
                                root.searchText = searchInput.text
                                root.errorText = ""
                            }
                            onAccepted: fileList.forceActiveFocus()
                            Keys.onEscapePressed: function (event) {
                                if (searchInput.text !== "") {
                                    root.setSearchText("")
                                    searchInput.focusInput()
                                } else {
                                    root.dismiss()
                                }
                                event.accepted = true
                            }
                        }
                    }

                    Text {
                        id: errorLabel
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: navRow.bottom
                        anchors.topMargin: root.errorText !== "" ? 4 : 0
                        height: root.errorText !== "" ? 16 : 0
                        visible: root.errorText !== ""
                        text: root.errorText
                        color: Theme.danger
                        font.pixelSize: Theme.typeMicro
                        elide: Text.ElideRight
                        Accessible.role: Accessible.StaticText
                        Accessible.name: text
                        Accessible.ignored: !visible
                    }

                    Item {
                        id: toolbar
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: errorLabel.bottom
                        anchors.topMargin: 6
                        height: Theme.controlSm

                        PickerButton {
                            id: hiddenButton
                            anchors.left: parent.left
                            anchors.verticalCenter: parent.verticalCenter
                            label: qsTr("隐藏文件")
                            active: root.showHidden
                            onClicked: root.showHidden = !root.showHidden
                        }

                        PickerButton {
                            id: filterButton
                            anchors.right: parent.right
                            anchors.verticalCenter: parent.verticalCenter
                            visible: root.hasFilterChoice
                            label: root.activeFilterLabel
                            showChevron: true
                            onClicked: root.toggleFilterMenu()
                        }
                    }

                    Rectangle {
                        id: listFrame
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: toolbar.bottom
                        anchors.topMargin: 8
                        anchors.bottom: bottomArea.top
                        anchors.bottomMargin: bottomArea.visible ? 8 : 0
                        radius: Theme.radiusSm
                        color: root.fieldColor
                        border.width: 1
                        border.color: root.hairline
                        clip: true

                        Rectangle {
                            id: columnHeader
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.top: parent.top
                            anchors.leftMargin: 1
                            anchors.rightMargin: 1
                            anchors.topMargin: 1
                            height: 26
                            color: Theme.surfaceContainerLow

                            ColumnHeader {
                                id: nameHeader
                                anchors.left: parent.left
                                anchors.right: sizeHeader.left
                                anchors.top: parent.top
                                anchors.bottom: parent.bottom
                                anchors.leftMargin: 4
                                anchors.rightMargin: 4
                                label: qsTr("名称")
                                sortKey: "name"
                                onClicked: root.sortBy("name")
                            }

                            ColumnHeader {
                                id: sizeHeader
                                anchors.right: modifiedHeader.left
                                anchors.rightMargin: 4
                                anchors.top: parent.top
                                anchors.bottom: parent.bottom
                                width: 70
                                label: qsTr("大小")
                                sortKey: "size"
                                alignRight: true
                                onClicked: root.sortBy("size")
                            }

                            ColumnHeader {
                                id: modifiedHeader
                                anchors.right: parent.right
                                anchors.rightMargin: 4
                                anchors.top: parent.top
                                anchors.bottom: parent.bottom
                                width: 116
                                label: qsTr("修改时间")
                                sortKey: "modified"
                                onClicked: root.sortBy("modified")
                            }
                        }

                        ListView {
                            id: fileList
                            objectName: "filePickerList"
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.top: columnHeader.bottom
                            anchors.bottom: parent.bottom
                            anchors.leftMargin: 4
                            anchors.rightMargin: 4
                            anchors.topMargin: 2
                            anchors.bottomMargin: 4
                            model: visibleModel
                            clip: true
                            reuseItems: true
                            cacheBuffer: 400
                            spacing: 1
                            boundsBehavior: Flickable.StopAtBounds
                            activeFocusOnTab: true
                            keyNavigationEnabled: true
                            currentIndex: -1
                            onCurrentItemChanged: root.syncCurrentRow()

                            Keys.onReturnPressed: function (event) {
                                root.accept()
                                event.accepted = true
                            }
                            Keys.onEnterPressed: function (event) {
                                root.accept()
                                event.accepted = true
                            }
                            // ListView's key navigation would take Alt+Up as a
                            // row move; the folder chord answers first.
                            Keys.onPressed: function (event) {
                                if ((event.modifiers & Qt.AltModifier) === 0)
                                    return
                                if (event.key === Qt.Key_Left) {
                                    root.goBack()
                                    event.accepted = true
                                } else if (event.key === Qt.Key_Right) {
                                    root.goForward()
                                    event.accepted = true
                                } else if (event.key === Qt.Key_Up) {
                                    root.goUp()
                                    event.accepted = true
                                }
                            }

                            delegate: Item {
                                id: row

                                required property int index
                                required property string fileName
                                required property string filePath
                                required property string sizeText
                                required property string modifiedText
                                required property bool isDir
                                required property string category

                                width: fileList.width
                                height: 30

                                Rectangle {
                                    anchors.fill: parent
                                    radius: Theme.radiusSm
                                    color: root.selectedPaths.indexOf(row.filePath) >= 0
                                        ? Theme.selection
                                        : (rowMouse.containsMouse ? Theme.hover : "transparent")
                                }

                                FileIcon {
                                    x: 8
                                    anchors.verticalCenter: parent.verticalCenter
                                    width: 18
                                    height: 18
                                    edge: 18
                                    category: row.category
                                    path: row.filePath
                                }

                                Text {
                                    anchors.left: parent.left
                                    anchors.leftMargin: 34
                                    anchors.right: sizeColumn.left
                                    anchors.rightMargin: 8
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: row.fileName
                                    color: root.textColor
                                    font.pixelSize: Theme.typeCaption
                                    textFormat: Text.PlainText
                                    elide: Text.ElideRight
                                }

                                Text {
                                    id: sizeColumn
                                    anchors.right: modifiedColumn.left
                                    anchors.rightMargin: 8
                                    anchors.verticalCenter: parent.verticalCenter
                                    width: 70
                                    horizontalAlignment: Text.AlignRight
                                    text: row.sizeText
                                    color: root.mutedColor
                                    font.pixelSize: Theme.typeMicro
                                    elide: Text.ElideRight
                                }

                                Text {
                                    id: modifiedColumn
                                    anchors.right: parent.right
                                    anchors.rightMargin: 8
                                    anchors.verticalCenter: parent.verticalCenter
                                    width: 116
                                    text: row.modifiedText
                                    color: root.mutedColor
                                    font.pixelSize: Theme.typeMicro
                                    elide: Text.ElideRight
                                }

                                MouseArea {
                                    id: rowMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    acceptedButtons: Qt.LeftButton

                                    Accessible.role: Accessible.ListItem
                                    Accessible.name: row.fileName

                                    onClicked: function (mouse) {
                                        fileList.forceActiveFocus()
                                        const ctrl = (mouse.modifiers
                                                      & Qt.ControlModifier) !== 0
                                        const shift = (mouse.modifiers
                                                       & Qt.ShiftModifier) !== 0
                                        if (root.multiple && shift
                                                && root.selectionAnchor !== "") {
                                            root.selectRange(row.filePath, ctrl)
                                        } else if (root.multiple && ctrl) {
                                            root.toggleSelection(row.filePath)
                                        } else {
                                            root.selectPath(row.filePath)
                                        }
                                        root.setCurrentRow(row.index)
                                        if (!row.isDir && root.saving)
                                            root.setFileNameFromRow(row.fileName)
                                    }
                                    onDoubleClicked: {
                                        fileList.forceActiveFocus()
                                        root.selectPath(row.filePath)
                                        root.setCurrentRow(row.index)
                                        if (row.isDir) {
                                            root.browse(row.filePath)
                                            return
                                        }
                                        if (root.saving)
                                            root.setFileNameFromRow(row.fileName)
                                        root.accept()
                                    }
                                }
                            }
                        }

                        ScrollBar {
                            target: fileList
                            anchors.right: parent.right
                            anchors.rightMargin: 1
                            anchors.top: columnHeader.bottom
                            anchors.bottom: parent.bottom
                        }

                        Text {
                            anchors.horizontalCenter: parent.horizontalCenter
                            anchors.top: columnHeader.bottom
                            anchors.topMargin: 56
                            width: parent.width - 32
                            horizontalAlignment: Text.AlignHCenter
                            wrapMode: Text.WordWrap
                            visible: fileList.count === 0
                            text: {
                                if (!browser.finished)
                                    return qsTr("读取中…")
                                if (root.searchText !== "")
                                    return qsTr("没有匹配的项目")
                                if (browser.loaded === 0)
                                    return browser.status !== ""
                                        && !/^\d+ items?$/.test(browser.status)
                                        ? Localize.message(browser.status)
                                        : qsTr("这个文件夹是空的")
                                return qsTr("没有匹配的项目")
                            }
                            color: root.mutedColor
                            font.pixelSize: Theme.typeCaption
                        }
                    }

                    Column {
                        id: bottomArea
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.bottom: parent.bottom
                        visible: root.saving || root.portalChoices.length > 0
                        spacing: 8

                        Flow {
                            id: choicesFlow
                            width: parent.width
                            visible: root.portalChoices.length > 0
                            spacing: 10

                            Repeater {
                                model: root.portalChoices

                                delegate: Item {
                                    id: choiceDelegate
                                    required property var modelData
                                    required property int index

                                    readonly property var choiceItem: choiceDelegate.modelData
                                    readonly property string choiceId: String(
                                        choiceItem && choiceItem.id ? choiceItem.id : "")
                                    readonly property string choiceLabel: String(
                                        choiceItem && choiceItem.label ? choiceItem.label : choiceId)
                                        .replace(/_/g, "")
                                    readonly property var choiceOptions:
                                        choiceItem && Array.isArray(choiceItem.options)
                                            ? choiceItem.options : []
                                    readonly property bool isToggle: choiceOptions.length === 0
                                    readonly property string currentVal: root.choiceValue(
                                        choiceId, String(choiceItem && choiceItem.initial || ""))

                                    height: Theme.controlSm
                                    width: isToggle
                                        ? choiceCheck.implicitWidth
                                        : Math.min(choicesFlow.width, choiceComboRow.implicitWidth)

                                    M3CheckBox {
                                        id: choiceCheck
                                        anchors.verticalCenter: parent.verticalCenter
                                        visible: choiceDelegate.isToggle
                                        label: choiceDelegate.choiceLabel
                                        checked: choiceDelegate.currentVal === "true"
                                        onToggled: root.setChoiceValue(
                                            choiceDelegate.choiceId,
                                            choiceDelegate.currentVal === "true" ? "false" : "true")
                                    }

                                    Row {
                                        id: choiceComboRow
                                        anchors.verticalCenter: parent.verticalCenter
                                        visible: !choiceDelegate.isToggle
                                        spacing: 6

                                        Text {
                                            anchors.verticalCenter: parent.verticalCenter
                                            text: choiceDelegate.choiceLabel
                                            color: root.mutedColor
                                            font.pixelSize: Theme.typeCaption
                                            textFormat: Text.PlainText
                                            elide: Text.ElideRight
                                        }

                                        PickerButton {
                                            id: choiceButton
                                            anchors.verticalCenter: parent.verticalCenter
                                            label: root.choiceOptionLabel(
                                                choiceDelegate.choiceItem,
                                                choiceDelegate.currentVal)
                                            showChevron: true
                                            onClicked: root.toggleChoiceMenu(
                                                choiceDelegate.index, choiceButton)
                                        }
                                    }
                                }
                            }
                        }

                        Row {
                            id: filenameRow
                            width: parent.width
                            visible: root.saving
                            height: root.saving ? Theme.controlMd : 0
                            spacing: 8

                            Text {
                                width: 48
                                anchors.verticalCenter: parent.verticalCenter
                                text: qsTr("文件名")
                                color: root.mutedColor
                                font.pixelSize: Theme.typeCaption
                            }

                            M3TextField {
                                id: fileNameInput
                                width: parent.width - 48 - 8
                                anchors.verticalCenter: parent.verticalCenter
                                fieldHeight: Theme.controlMd
                                inputObjectName: "filePickerName"
                                placeholder: qsTr("文件名")
                                accessibleName: qsTr("文件名")

                                onEdited: {
                                    root.overwritePath = ""
                                    root.overwriteName = ""
                                    root.errorText = ""
                                }
                                onAccepted: root.accept()
                            }
                        }
                    }
                }
            }

            Item {
                id: footer
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                height: Theme.controlLg

                PickerButton {
                    id: newFolderButton
                    anchors.left: parent.left
                    anchors.verticalCenter: parent.verticalCenter
                    height: Theme.controlMd
                    visible: root.current !== ""
                    label: qsTr("新建文件夹")
                    onClicked: root.beginNewFolder()
                }

                Row {
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 8

                    DialogButton {
                        label: qsTr("取消")
                        tone: "quiet"
                        onClicked: root.dismiss()
                    }

                    DialogButton {
                        id: confirmButton
                        label: root.confirmLabel
                        tone: "primary"
                        onClicked: root.accept()
                    }
                }
            }

            // File-type selector: one entry per nameFilters pattern, opened
            // above the footer like a desktop combo popup.
            Item {
                id: filterPopupLayer
                anchors.fill: parent
                visible: root.filterMenuOpen
                z: 30

                MouseArea {
                    anchors.fill: parent
                    onClicked: root.filterMenuOpen = false
                    Accessible.ignored: true
                }

                Rectangle {
                    id: filterMenu
                    x: root.filterMenuX
                    y: root.filterMenuY
                    width: root.filterMenuWidth
                    height: filterMenuColumn.implicitHeight + 8
                    radius: Theme.radiusMd
                    color: Theme.raised
                    border.width: 1
                    border.color: root.hairline

                    Column {
                        id: filterMenuColumn
                        anchors.fill: parent
                        anchors.margins: 4
                        spacing: 1

                        Repeater {
                            model: root.parsedFilters

                            delegate: Rectangle {
                                id: filterRow
                                required property var modelData
                                required property int index

                                readonly property bool active: root.activeFilterIndex
                                    === filterRow.index

                                width: filterMenuColumn.width
                                height: 26
                                radius: Theme.radiusSm
                                color: filterRow.active ? Theme.selection
                                    : (filterMouse.containsMouse ? Theme.hover : "transparent")

                                Text {
                                    anchors.left: parent.left
                                    anchors.leftMargin: 8
                                    anchors.right: parent.right
                                    anchors.rightMargin: 8
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: String(filterRow.modelData.label)
                                    color: root.textColor
                                    font.pixelSize: Theme.typeCaption
                                    elide: Text.ElideRight
                                    textFormat: Text.PlainText
                                }

                                MouseArea {
                                    id: filterMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    onClicked: root.setFilter(filterRow.index)

                                    Accessible.role: Accessible.Button
                                    Accessible.name: String(filterRow.modelData.label)
                                    Accessible.checkable: true
                                    Accessible.checked: filterRow.active
                                }
                            }
                        }
                    }
                }
            }

            // Portal choice selector popup, opened above the choices row.
            Item {
                id: choicePopupLayer
                anchors.fill: parent
                visible: root.openChoiceMenuIndex >= 0 && root.openChoiceOptions.length > 0
                z: 31

                MouseArea {
                    anchors.fill: parent
                    onClicked: root.openChoiceMenuIndex = -1
                    Accessible.ignored: true
                }

                Rectangle {
                    id: choiceMenu
                    x: root.choiceMenuX
                    y: root.choiceMenuY
                    width: root.choiceMenuWidth
                    height: choiceMenuColumn.implicitHeight + 8
                    radius: Theme.radiusMd
                    color: Theme.raised
                    border.width: 1
                    border.color: root.hairline

                    Column {
                        id: choiceMenuColumn
                        anchors.fill: parent
                        anchors.margins: 4
                        spacing: 1

                        Repeater {
                            model: root.openChoiceOptions

                            delegate: Rectangle {
                                id: choiceOptionRow
                                required property var modelData
                                required property int index

                                readonly property string optId: String(
                                    modelData && modelData.id !== undefined ? modelData.id : "")
                                readonly property string optLabel: String(
                                    modelData && modelData.label ? modelData.label : optId)
                                    .replace(/_/g, "")
                                readonly property bool active: root.choiceValue(
                                    root.openChoiceId, "") === optId

                                width: choiceMenuColumn.width
                                height: 26
                                radius: Theme.radiusSm
                                color: choiceOptionRow.active ? Theme.selection
                                    : (choiceOptionMouse.containsMouse ? Theme.hover : "transparent")

                                Text {
                                    anchors.left: parent.left
                                    anchors.leftMargin: 8
                                    anchors.right: parent.right
                                    anchors.rightMargin: 8
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: choiceOptionRow.optLabel
                                    color: root.textColor
                                    font.pixelSize: Theme.typeCaption
                                    elide: Text.ElideRight
                                    textFormat: Text.PlainText
                                }

                                MouseArea {
                                    id: choiceOptionMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    onClicked: {
                                        root.setChoiceValue(root.openChoiceId, choiceOptionRow.optId)
                                        root.openChoiceMenuIndex = -1
                                    }

                                    Accessible.role: Accessible.Button
                                    Accessible.name: choiceOptionRow.optLabel
                                    Accessible.checkable: true
                                    Accessible.checked: choiceOptionRow.active
                                }
                            }
                        }
                    }
                }
            }
        }

        // Replace / new-folder questions are sheets inside this dialog, with
        // the same card-on-dimmed-panel shape as the other confirmations, so
        // no second OS window can fall behind this one.
        Item {
            id: sheetLayer
            anchors.fill: parent
            visible: root.sheetOpen
            z: 50

            Rectangle {
                anchors.fill: parent
                color: Theme.scrim
            }

            MouseArea {
                anchors.fill: parent
                acceptedButtons: Qt.AllButtons
                Accessible.ignored: true
                onClicked: {}
            }

            Rectangle {
                id: sheetCard
                anchors.centerIn: parent
                width: Math.min(340, parent.width - 40)
                height: sheetColumn.implicitHeight + 32
                radius: Theme.radiusLg
                color: Theme.surfaceBright
                border.width: 1
                border.color: root.hairline

                Column {
                    id: sheetColumn
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.top: parent.top
                    anchors.leftMargin: 16
                    anchors.rightMargin: 16
                    anchors.topMargin: 16
                    spacing: 10

                    Text {
                        width: parent.width
                        text: root.newFolderOpen ? qsTr("新建文件夹") : qsTr("文件已存在")
                        color: root.textColor
                        font.pixelSize: Theme.typeBody
                        font.weight: Theme.weightStrong
                    }

                    M3TextField {
                        id: newFolderInput
                        visible: root.newFolderOpen
                        width: parent.width
                        fieldHeight: Theme.controlMd
                        accessibleName: qsTr("新建文件夹")
                        errorText: root.newFolderError

                        onEdited: root.newFolderError = ""
                        onAccepted: root.submitNewFolder()
                    }

                    Text {
                        width: parent.width
                        visible: !root.newFolderOpen && root.overwritePath !== ""
                        height: visible ? implicitHeight : 0
                        text: qsTr("“%1”已存在。要替换它吗？").arg(root.overwriteName)
                        color: root.mutedColor
                        font.pixelSize: Theme.typeBody
                        lineHeight: Theme.leadingBody
                        wrapMode: Text.Wrap
                    }

                    Item {
                        width: parent.width
                        height: Theme.controlLg

                        Row {
                            anchors.right: parent.right
                            anchors.verticalCenter: parent.verticalCenter
                            spacing: 8

                            DialogButton {
                                label: qsTr("取消")
                                tone: "quiet"
                                onClicked: {
                                    if (root.newFolderOpen)
                                        root.cancelNewFolder()
                                    else
                                        root.cancelOverwrite()
                                }
                            }

                            DialogButton {
                                id: sheetConfirmButton
                                label: root.newFolderOpen ? qsTr("创建") : qsTr("替换")
                                tone: root.newFolderOpen ? "primary" : "danger"
                                onClicked: {
                                    if (root.newFolderOpen)
                                        root.submitNewFolder()
                                    else
                                        root.confirmOverwrite()
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    component IconButton: Rectangle {
        id: button

        property string icon: ""
        property string label: ""
        signal clicked()

        width: 28
        height: 28
        radius: Theme.radiusSm
        opacity: button.enabled ? 1 : 0.35
        color: buttonMouse.containsMouse ? Theme.hover : "transparent"

        Glyph {
            anchors.centerIn: parent
            width: 14
            height: 14
            kind: button.icon
            tint: button.enabled ? Theme.inkSecondary : Theme.inkTertiary
        }

        MouseArea {
            id: buttonMouse
            anchors.fill: parent
            enabled: button.enabled
            hoverEnabled: true
            onClicked: button.clicked()

            Accessible.role: Accessible.Button
            Accessible.name: button.label
            Accessible.onPressAction: button.clicked()
        }

        ToolTip {
            text: button.label
        }
    }

    component PickerButton: Rectangle {
        id: button

        property string label: ""
        property bool active: false
        property bool showChevron: false
        signal clicked()

        activeFocusOnTab: true
        width: Math.min(220, buttonLabel.implicitWidth
                         + (button.showChevron ? 30 : 20))
        height: Theme.controlSm
        radius: Theme.radiusSm
        color: button.active
            ? Theme.selection
            : (buttonMouse.containsMouse || button.activeFocus
               ? Theme.hover : "transparent")
        border.width: 1
        border.color: button.activeFocus ? root.accent : root.hairline

        Keys.onReturnPressed: button.clicked()
        Keys.onEnterPressed: button.clicked()
        Keys.onSpacePressed: button.clicked()

        Text {
            id: buttonLabel
            anchors.left: parent.left
            anchors.leftMargin: 10
            anchors.right: button.showChevron ? chevron.left : parent.right
            anchors.rightMargin: button.showChevron ? 2 : 10
            anchors.verticalCenter: parent.verticalCenter
            text: button.label
            color: root.textColor
            font.pixelSize: Theme.typeMicro
            elide: Text.ElideRight
            textFormat: Text.PlainText
        }

        Glyph {
            id: chevron
            anchors.right: parent.right
            anchors.rightMargin: 8
            anchors.verticalCenter: parent.verticalCenter
            width: 10
            height: 10
            visible: button.showChevron
            kind: "chevronDown"
            tint: Theme.inkTertiary
        }

        MouseArea {
            id: buttonMouse
            anchors.fill: parent
            hoverEnabled: true
            onClicked: button.clicked()

            Accessible.role: Accessible.Button
            Accessible.name: button.label
            Accessible.checkable: button.active || button.showChevron
            Accessible.checked: button.active
            Accessible.onPressAction: button.clicked()
        }
    }

    component ColumnHeader: Item {
        id: cell

        property string label: ""
        property string sortKey: ""
        property bool alignRight: false
        signal clicked()

        readonly property bool active: cell.sortKey === root.sortKey

        height: 24

        Rectangle {
            anchors.fill: parent
            anchors.leftMargin: -2
            anchors.rightMargin: -2
            radius: Theme.radiusXs
            color: cellMouse.containsMouse ? Theme.hover : "transparent"
        }

        Text {
            anchors.fill: parent
            anchors.leftMargin: 4
            anchors.rightMargin: 4
            verticalAlignment: Text.AlignVCenter
            horizontalAlignment: cell.alignRight ? Text.AlignRight : Text.AlignLeft
            text: cell.label + (cell.active
                ? (root.sortOrder === "asc" ? " \u2191" : " \u2193") : "")
            color: cell.active ? root.textColor : root.mutedColor
            font.pixelSize: Theme.typeMicro
            font.weight: cell.active ? Theme.weightStrong : Font.Normal
            elide: Text.ElideRight
            textFormat: Text.PlainText
        }

        MouseArea {
            id: cellMouse
            anchors.fill: parent
            hoverEnabled: true
            onClicked: cell.clicked()

            Accessible.role: Accessible.Button
            Accessible.name: qsTr("按 %1 排序").arg(cell.label)
        }
    }
}
