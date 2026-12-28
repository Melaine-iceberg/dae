pragma ComponentBehavior: Bound
import QtQuick
import Qt.labs.synchronizer
import dae 1.0
import "Shortcut.js" as ShortcutJS

// The Mod+K palette: commands, favorites, recents, projects and a progressive
// filename search in one keyboard-first surface. Filename and content search
// are local-only, so a network scope keeps commands and jumps but never starts
// a search walk.
//
// The row list is rebuilt from the shared models rather than kept in a second
// store: `OverviewModel` owns the landing page's rows, and the palette's own
// `SearchModel` owns the filename hits. A rebuild
// re-reads those models, ranks the flat candidate set, then buckets the matches
// back into sections so a section header never floats over an unrelated row.
//
// Geometry follows the prototype: 560 wide, 64 down from the top of the
// window, 12 px corners, a 44 px input band and 32 px rows. The older version
// was 680 wide with 40 px rows and a tinted plate behind every mark, which made
// a list of sixty one-line commands read like a grid of tiles.
Item {
    id: root

    property OverviewModel overviewModel: null
    property bool folderActive: false
    property bool remoteLocation: false
    property string scopePath: ""
    property bool dark: true
    property color accent: Theme.accent
    property color textColor: Theme.ink
    property color mutedColor: Theme.inkSecondary
    property color hairline: Theme.hairline
    /// The bindings from `settings.toml`, so a hint in the list is the key the
    /// user actually has to press. Commands without an entry keep their
    /// built-in hint because those keys are not part of the shared registry.
    property var shortcutMap: ({})
    property bool isMac: false
    readonly property real dpr: Screen.devicePixelRatio

    readonly property color panelColor: Theme.raised

    /// Read through the field, not a cached binding: `Synchronizer` writes
    /// `query` from the input on paste, and a `query.trim()` binding evaluated
    /// from `onQueryChanged` can still hold the previous text when the handler
    /// runs. A direct read is always the text the user sees.
    function trimmedQuery(): string { return root.query.trim() }
    function pathLike(): bool { return root.isPathLike(root.query.trim()) }
    readonly property bool searchingFiles: visible && !root.remoteLocation
        && root.query.trim().length >= 2 && !root.pathLike()
        && paletteSearchModel.busy

    visible: false
    z: 1200
    Accessible.ignored: true

    signal activated(string kind, string value)
    signal closed()

    property string query: ""
    property int activeIndex: -1
    property int resultCount: 0
    property var cachedCommands: []
    property bool commandsDirty: true
    property var cachedOverview: []
    property bool overviewDirty: true

    function openPalette(): void {
        if (root.visible) {
            input.forceActiveFocus()
            return
        }
        root.query = ""
        root.activeIndex = -1
        paletteSearchModel.cancel()
        searchTimer.stop()
        // Refresh the overview rather than trusting that its page was visited.
        if (root.overviewModel !== null)
            root.overviewModel.refresh()
        root.overviewDirty = true
        root.visible = true
        root.rebuild()
        modalFrame.activateModal()
        input.forceActiveFocus()
        Qt.callLater(function () {
            if (root.visible) {
                modalFrame.activateModal()
                input.forceActiveFocus()
            }
        })
    }

    function closePalette(): void {
        if (!root.visible)
            return
        root.visible = false
        root.query = ""
        root.activeIndex = -1
        paletteSearchModel.cancel()
        searchTimer.stop()
        root.closed()
    }

    function escapeHtml(text: string): string {
        return String(text)
            .replace(/&/g, "&amp;")
            .replace(/</g, "&lt;")
            .replace(/>/g, "&gt;")
            .replace(/"/g, "&quot;")
    }

    /// Basic `<b>` highlighting for the characters fuzzyMatch consumed. The
    /// label stays StyledText so QML's own eliding still applies.
    function styledLabel(label: string, indices: list<int>): string {
        const text = String(label)
        if (indices.length === 0)
            return root.escapeHtml(text)
        const marked = ({})
        for (let index = 0; index < indices.length; index += 1)
            marked[indices[index]] = true
        let output = ""
        for (let index = 0; index < text.length; index += 1) {
            const char = root.escapeHtml(text.charAt(index))
            output += marked[index] === true ? "<b>" + char + "</b>" : char
        }
        return output
    }

    /// Drive letter, home alias, UNC share or POSIX root. A path-shaped query
    /// is a jump target, not a filename to search for.
    function isPathLike(text: string): bool {
        return /^([a-zA-Z]:[\\/]|~(?=$|[\\/])|\\\\|\/)/.test(text)
    }

    function isWordStart(text: string, index: int): bool {
        if (index === 0)
            return true
        const previous = text.charAt(index - 1)
        if (/[\s\-_./\\:]/.test(previous))
            return true
        return previous === previous.toLowerCase()
            && text.charAt(index) !== text.charAt(index).toLowerCase()
    }

    /// Ordered subsequence matching, scored the way the React shell scored its
    /// palette: earlier matches, word starts and consecutive runs rank higher;
    /// shorter targets win otherwise-equal ties.
    function fuzzyMatch(queryText: string, target: string): var {
        const q = queryText.toLowerCase()
        if (q.length === 0)
            return { score: 0, indices: [] }
        const source = String(target)
        const lower = source.toLowerCase()
        const indices = []
        let score = 0
        let from = 0
        let previous = -1
        for (let index = 0; index < q.length; index += 1) {
            const found = lower.indexOf(q.charAt(index), from)
            if (found < 0)
                return null
            indices.push(found)
            score += 2
            if (found === 0)
                score += 8
            else if (root.isWordStart(source, found))
                score += 6
            if (previous >= 0)
                score += found === previous + 1 ? 4 : -1
            from = found + 1
            previous = found
        }
        score -= Math.floor(lower.length / 8)
        return { score: score, indices: indices }
    }

    /// Rows print the chord the user actually has, through the same formatter
    /// the menus use, so `Mod+K` reads `⌘K` on macOS and never `Meta+K`.
    function shortcutHint(id: string, fallback: string): string {
        const binding = root.shortcutMap ? root.shortcutMap[id] : undefined
        if (binding === undefined)
            return fallback === "" ? "" : ShortcutJS.display(fallback, root.isMac)
        return ShortcutJS.display(binding, root.isMac)
    }

    /// Chords the shell decides for itself instead of reading from
    /// `settings.toml` — new tab, close tab, new folder — still print through
    /// the shared formatter, so a macOS palette reads `⌘T` and not `Ctrl+T`.
    function chord(binding: string): string {
        return ShortcutJS.display(binding, root.isMac)
    }

    function command(id: string, label: string, hint: string, glyph: string, group: string): var {
        const py = Workspace.pinyinKeys(label)
        return {
            group: group,
            label: label,
            hint: hint,
            glyph: glyph,
            kind: "command",
            value: id,
            keywords: label + " " + id + (py !== "" ? " " + py : "")
        }
    }

    /// Commands that are always reachable. The file and view groups are
    /// appended only while a folder surface is active, because their ids are
    /// no-ops on the overview or the recycle bin.
    function navigationCommands() {
        const items = [
            root.command("overview", qsTr("概览"), "", "home", qsTr("导航")),
            root.command("trash", qsTr("回收站"), "", "trash", qsTr("导航")),
            root.command("new-tab", qsTr("新建标签页"), root.chord("Mod+T"), "plus", qsTr("导航")),
            // This one lost its button when the chrome bar became one row: the
            // strip is the window's drag handle now, so a permanent button in it
            // costs the only empty space there is.
            root.command("new-window", qsTr("新建窗口"),
                         root.shortcutHint("app.newWindow", "Ctrl+N"), "window", qsTr("导航")),
            root.command("close-tab", qsTr("关闭标签页"), root.chord("Mod+W"), "close", qsTr("导航")),
            root.command("manage-workspaces", qsTr("命名工作区…"),
                         root.shortcutHint("explorer.manageWorkspaces", ""), "window", qsTr("标签页")),
            root.command("settings", qsTr("设置"),
                         root.shortcutHint("app.openSettings", "Ctrl+,"),
                         "gear", qsTr("导航"))
        ]
        if (root.folderActive) {
            items.push(root.command("path-jump", qsTr("跳到路径…"),
                                    root.shortcutHint("app.pathJump", "Ctrl+L"),
                                    "chevron", qsTr("导航")))
            items.push(root.command("toggle-tab-lock", qsTr("锁定/解锁标签页根目录"),
                                    root.shortcutHint("explorer.toggleTabLock", ""),
                                    "star", qsTr("标签页")))
        }
        return items
    }

    function fileCommands() {
        const items = [
            root.command("new-folder", qsTr("新建文件夹"), root.chord("Mod+Shift+N"), "folder", qsTr("文件")),
            root.command("new-file", qsTr("新建文件"), "", "file", qsTr("文件")),
            root.command("rename", qsTr("重命名"), root.shortcutHint("explorer.rename", "F2"),
                         "", qsTr("文件")),
            root.command("trash-selection", qsTr("移到回收站"),
                         root.shortcutHint("explorer.trash", "Delete"), "trash", qsTr("文件")),
            root.command("copy", qsTr("复制"), root.shortcutHint("explorer.copy", "Ctrl+C"),
                         "", qsTr("文件")),
            root.command("cut", qsTr("剪切"), root.shortcutHint("explorer.cut", "Ctrl+X"),
                         "", qsTr("文件")),
            root.command("paste", qsTr("粘贴"), root.shortcutHint("explorer.paste", "Ctrl+V"),
                         "", qsTr("文件")),
            root.command("copy-path", qsTr("复制路径"), "", "link", qsTr("文件")),
            root.command("select-all", qsTr("全选"),
                         root.shortcutHint("explorer.selectAll", "Ctrl+A"),
                         "check", qsTr("文件")),
            root.command("invert-selection", qsTr("反选"), "", "check", qsTr("文件")),
            root.command("select-by-type", qsTr("按类型选择…"), "", "file", qsTr("文件")),
            root.command("select-pattern", qsTr("按通配符选中…"),
                         root.shortcutHint("explorer.selectPattern", ""), "check", qsTr("文件")),
            root.command("select-same-extension", qsTr("选中同扩展名"),
                         root.shortcutHint("explorer.selectSameExtension", ""), "file", qsTr("文件")),
            root.command("select-files-only", qsTr("仅选中文件"),
                         root.shortcutHint("explorer.selectFilesOnly", ""), "file", qsTr("文件")),
            root.command("select-dirs-only", qsTr("仅选中文件夹"),
                         root.shortcutHint("explorer.selectDirsOnly", ""), "folder", qsTr("文件")),
            root.command("refresh", qsTr("刷新"),
                         root.shortcutHint("explorer.refresh", "F5"),
                         "", qsTr("文件")),
            root.command("go-back", qsTr("后退"),
                         root.shortcutHint("explorer.goBack", "Alt+Left"),
                         "", qsTr("文件")),
            root.command("go-forward", qsTr("前进"),
                         root.shortcutHint("explorer.goForward", "Alt+Right"),
                         "", qsTr("文件")),
            root.command("go-up", qsTr("上一级"), "Alt+Up", "", qsTr("文件")),
            root.command("open-terminal", qsTr("在终端中打开"),
                         root.shortcutHint("explorer.openSystemTerminal", "Ctrl+`"),
                         "terminal", qsTr("文件")),
            root.command("toggle-favorite", qsTr("固定到侧边栏"), "", "star", qsTr("文件")),
            root.command("toggle-split", qsTr("切换分栏"), "", "column", qsTr("文件")),
            root.command("toggle-inspector", qsTr("切换检查器"),
                         root.shortcutHint("app.toggleInspector", "Ctrl+I"),
                         "panel", qsTr("文件")),
            root.command("toggle-sidebar", qsTr("切换侧栏"), root.chord("Mod+B"), "panel", qsTr("文件")),
            root.command("toggle-shelf", qsTr("显示/隐藏暂存篮"),
                         root.shortcutHint("explorer.toggleShelf", ""), "plus", qsTr("文件")),
            root.command("find-duplicates", qsTr("查找重复文件…"),
                         root.shortcutHint("explorer.findDuplicates", ""), "copy", qsTr("文件")),
            root.command("analyze-space", qsTr("空间占用分析…"),
                         root.shortcutHint("explorer.analyzeSpace", ""), "drive", qsTr("文件")),
            root.command("generate-checksums", qsTr("生成校验清单 (.sha256 / .md5)…"),
                         "", "check", qsTr("文件")),
            root.command("verify-checksum", qsTr("校验当前清单 (.sha256 / .md5 / .sha1)"),
                         "", "check", qsTr("文件")),
            root.command("compare-files", qsTr("对比选中文件 (Diff)"),
                         root.shortcutHint("explorer.compareFiles", ""), "split", qsTr("文件")),
            root.command("touch-entries", qsTr("修改时间戳 (Touch)…"),
                         "", "clock", qsTr("文件")),
            root.command("create-link", qsTr("创建链接 (Symlink / Hardlink)…"),
                         "", "link", qsTr("文件")),
            root.command("compress-advanced", qsTr("高级压缩选项…"),
                         "", "archive", qsTr("文件")),
            root.command("image-tools", qsTr("批量图片处理…"),
                         "", "image", qsTr("文件")),
            root.command("split-file", qsTr("分割大文件…"),
                         "", "split", qsTr("文件"))
        ]
        // Trash and terminal have no remote implementation, so neither row
        // should be offered on a network tab.
        return root.remoteLocation
            ? items.filter(function (item) {
                return item.value !== "trash-selection" && item.value !== "open-terminal"
                    && item.value !== "find-duplicates"
                    && item.value !== "analyze-space"
                    && item.value !== "generate-checksums"
                    && item.value !== "verify-checksum"
                    && item.value !== "touch-entries"
                    && item.value !== "create-link"
                    && item.value !== "compress-advanced"
                    && item.value !== "image-tools"
                    && item.value !== "split-file"
            })
            : items
    }

    function viewCommands() {
        return [
            root.command("view-list", qsTr("列表视图"),
                         root.shortcutHint("explorer.viewList", "Ctrl+1"),
                         "list", qsTr("视图")),
            root.command("view-grid", qsTr("网格视图"),
                         root.shortcutHint("explorer.viewGrid", "Ctrl+2"),
                         "grid", qsTr("视图")),
            root.command("view-column", qsTr("分栏视图"),
                         root.shortcutHint("explorer.viewColumn", "Ctrl+3"),
                         "column", qsTr("视图")),
            root.command("zoom-in", qsTr("放大图标"),
                         root.shortcutHint("explorer.zoomIn", "Ctrl+="),
                         "zoomIn", qsTr("视图")),
            root.command("zoom-out", qsTr("缩小图标"),
                         root.shortcutHint("explorer.zoomOut", "Ctrl+-"),
                         "zoomOut", qsTr("视图")),
            root.command("sort-name", qsTr("按名称排序"), "", "", qsTr("视图")),
            root.command("sort-modified", qsTr("按修改时间排序"), "", "", qsTr("视图")),
            root.command("sort-type", qsTr("按类型排序"), "", "", qsTr("视图")),
            root.command("sort-size", qsTr("按大小排序"), "", "", qsTr("视图")),
            root.command("sort-created", qsTr("按创建时间排序"), "", "", qsTr("视图")),
            root.command("sort-path", qsTr("按路径排序"), "", "", qsTr("视图")),
            root.command("sort-tag", qsTr("按标签排序"), "", "", qsTr("视图")),
            root.command("sort-order", qsTr("切换升降序"), "", "", qsTr("视图")),
            root.command("folders-first", qsTr("文件夹优先"), "", "folder", qsTr("视图")),
            root.command("group-off", qsTr("不分组"), "", "", qsTr("视图")),
            root.command("group-name", qsTr("按名称分组"), "", "", qsTr("视图")),
            root.command("group-modified", qsTr("按修改时间分组"), "", "", qsTr("视图")),
            root.command("group-created", qsTr("按创建时间分组"), "", "", qsTr("视图")),
            root.command("group-size", qsTr("按大小分组"), "", "", qsTr("视图")),
            root.command("group-type", qsTr("按类型分组"), "", "", qsTr("视图")),
            root.command("group-tag", qsTr("按标签分组"), "", "", qsTr("视图")),
            root.command("group-date-day", qsTr("日期分组：按日"), "", "", qsTr("视图")),
            root.command("columns-type", qsTr("显示/隐藏类型列"), "", "", qsTr("视图")),
            root.command("columns-size", qsTr("显示/隐藏大小列"), "", "", qsTr("视图")),
            root.command("columns-modified", qsTr("显示/隐藏修改时间列"), "", "", qsTr("视图")),
            root.command("columns-created", qsTr("显示/隐藏创建时间列"), "", "", qsTr("视图")),
            root.command("columns-tags", qsTr("显示/隐藏标签列"), "", "", qsTr("视图")),
            root.command("extensions-toggle", qsTr("显示/隐藏扩展名"), "", "", qsTr("视图")),
            root.command("clear-tags", qsTr("清除所选标签"), "", "star", qsTr("文件")),
            root.command("hidden-files", qsTr("显示隐藏文件"),
                         root.shortcutHint("explorer.toggleHidden", "Ctrl+H"),
                         "", qsTr("视图")),
            root.command("toggle-flatten", qsTr("压平视图（展开子目录）"),
                         root.shortcutHint("explorer.toggleFlatten", "Ctrl+Shift+B"),
                         "branch", qsTr("视图")),
            root.command("toggle-tree-in-list", qsTr("列表树形折叠展开"),
                         root.shortcutHint("explorer.toggleTreeInList", ""),
                         "branch", qsTr("视图")),
            root.command("toggle-sync-browsing", qsTr("双栏同步浏览"),
                         root.shortcutHint("explorer.toggleSyncBrowsing", ""),
                         "link", qsTr("视图")),
            root.command("compare-directories", qsTr("对比左右目录差异"),
                         root.shortcutHint("explorer.compareDirectories", ""),
                         "check", qsTr("视图")),
            root.command("filters-reset", qsTr("清除过滤"), "", "close", qsTr("视图"))
        ]
    }

    function refreshCommandCache() {
        const items = []
        items.push.apply(items, root.navigationCommands())
        if (root.folderActive) {
            items.push.apply(items, root.fileCommands())
            items.push.apply(items, root.viewCommands())
        }
        root.cachedCommands = items
        root.commandsDirty = false
    }

    function normalizeJumpKey(path: string): string {
        let p = String(path).trim()
        if (p.length > 3)
            p = p.replace(/[\\/]+$/, "")
        return Qt.platform.os === "windows" ? p.replace(/\//g, "\\").toLowerCase() : p
    }

    function refreshOverviewCache() {
        const items = []
        if (root.overviewModel === null) {
            root.cachedOverview = items
            root.overviewDirty = false
            return
        }
        const frecencyByPath = ({})
        let frecencyRows = []
        try {
            frecencyRows = JSON.parse(root.overviewModel.frecencyJson())
        } catch (error) {
            frecencyRows = []
        }
        for (let i = 0; i < frecencyRows.length; i += 1) {
            const entry = frecencyRows[i]
            const key = root.normalizeJumpKey(entry.path)
            const bonus = Math.min(48, Math.round(Math.log(1 + Math.max(0, entry.score || 0)) * 12))
            frecencyByPath[key] = {
                bonus: bonus,
                keywords: entry.keywords || "",
                score: entry.score || 0,
                entry: entry
            }
        }

        let rows = []
        try {
            rows = JSON.parse(root.overviewModel.rowsJson())
        } catch (error) {
            rows = []
        }
        const seenPaths = ({})
        for (let index = 0; index < rows.length; index += 1) {
            const row = rows[index]
            const kind = row.kind
            const name = row.name
            const path = row.path
            const detail = row.detail
            const isDir = row.isDir
            const py = Workspace.pinyinKeys(name)
            const fk = root.normalizeJumpKey(path)
            const fdata = frecencyByPath[fk]
            const fbonus = fdata !== undefined ? fdata.bonus : 0
            if (kind === "favorite") {
                seenPaths[fk] = true
                items.push({
                    group: qsTr("已固定"),
                    label: name,
                    hint: path,
                    glyph: "star",
                    kind: "navigate",
                    value: path,
                    frecencyBonus: fbonus + 6,
                    keywords: qsTr("已固定 固定 favorite ") + path + (py !== "" ? " " + py : "")
                })
            } else if (kind === "recent") {
                seenPaths[fk] = true
                items.push({
                    group: qsTr("最近"),
                    label: name,
                    hint: path,
                    glyph: isDir ? "folder" : "file",
                    kind: isDir ? "navigate" : "file",
                    value: path,
                    frecencyBonus: isDir ? fbonus : 0,
                    keywords: qsTr("最近 recent ") + path + (py !== "" ? " " + py : "")
                })
            } else if (kind === "project") {
                seenPaths[fk] = true
                items.push({
                    group: qsTr("项目"),
                    label: name,
                    hint: path,
                    glyph: "folder",
                    kind: "navigate",
                    value: path,
                    frecencyBonus: fbonus + 8,
                    keywords: qsTr("项目 project ") + detail + (py !== "" ? " " + py : "")
                })
            }
        }
        // Append high-frecency directories that aged out of the top recent slice
        for (let i = 0; i < frecencyRows.length; i += 1) {
            const entry = frecencyRows[i]
            const key = root.normalizeJumpKey(entry.path)
            if (seenPaths[key] === true)
                continue
            seenPaths[key] = true
            const fdata = frecencyByPath[key]
            items.push({
                group: qsTr("常去目录"),
                label: entry.name,
                hint: entry.path,
                glyph: "folder",
                kind: "navigate",
                value: entry.path,
                frecencyBonus: fdata !== undefined ? fdata.bonus : 0,
                keywords: qsTr("常去") + " frequent " + entry.path
                    + (entry.keywords ? " " + entry.keywords : "")
            })
        }
        root.cachedOverview = items
        root.overviewDirty = false
    }

    function overviewCandidates() {
        if (root.overviewDirty)
            root.refreshOverviewCache()
        return root.cachedOverview
    }

    function commandCandidates() {
        if (root.commandsDirty)
            root.refreshCommandCache()
        return root.cachedCommands
    }

    function fileCandidates() {
        const items = []
        if (root.remoteLocation || root.trimmedQuery().length < 2 || root.pathLike())
            return items
        if (paletteSearchModel.query !== root.trimmedQuery())
            return items
        const limit = Math.min(paletteSearchModel.loaded, 12)
        for (let index = 0; index < limit; index += 1) {
            const isDir = paletteSearchModel.isDirectoryAt(index)
            const path = paletteSearchModel.pathAt(index)
            const name = paletteSearchModel.nameAt(index)
            const py = Workspace.pinyinKeys(name)
            items.push({
                group: qsTr("文件"),
                label: name,
                hint: paletteSearchModel.relativePathAt(index),
                glyph: isDir ? "folder" : "file",
                kind: isDir ? "navigate" : "file",
                value: path,
                keywords: qsTr("文件 file search ") + path + (py !== "" ? " " + py : "")
            })
        }
        return items
    }

    function pathCandidate() {
        if (!root.pathLike())
            return null
        const target = root.trimmedQuery()
        return {
            group: qsTr("跳转"),
            label: qsTr("跳转到 “") + target + "”",
            hint: target,
            glyph: "chevron",
            kind: "path",
            value: target,
            keywords: qsTr("跳转 path jump ") + target
        }
    }

    /// The last row of a query that found nothing. Filename search answers
    /// "no such name"; this offers the one cheaper question left, which is
    /// whether the text is inside a file rather than in its name.
    function contentSearchCandidate() {
        if (root.remoteLocation || root.trimmedQuery().length < 2
                || root.pathLike() || !root.folderActive)
            return null
        return {
            group: qsTr("搜索"),
            label: qsTr("在文件内容中搜索 “") + root.trimmedQuery() + "”",
            hint: qsTr("内容搜索"),
            glyph: "search",
            kind: "content-search",
            value: root.trimmedQuery(),
            keywords: qsTr("内容 content grep 搜索 ") + root.trimmedQuery()
        }
    }

    /// §7.5 gives the palette exactly three sections: 文件 / 命令 / 位置.
    /// The candidate vocabulary is finer than that (favorites, recents,
    /// projects, jump, search), so the sections are derived from
    /// what a row *is* rather than from the group it was registered under.
    function displayGroup(item: var): string {
        if (item.kind === "command")
            return qsTr("命令")
        // The filename search is the only source that registers under 文件
        // without being a command.
        if (item.group === qsTr("文件"))
            return qsTr("文件")
        return qsTr("位置")
    }

    function groupRank(label: string): int {
        if (label === qsTr("文件"))
            return 0
        if (label === qsTr("命令"))
            return 1
        return 2
    }

    /// Updates the flat row list in place via `set` / tail `append` / single
    /// tail `remove`, avoiding `results.clear()` full-model resets while typing.
    /// Headers come from `groupLabel` and the ListView's section support, so
    /// the keyboard index space stays one row per result.
    function rebuild(): void {
        const candidates = []
        const direct = root.pathCandidate()
        if (direct !== null)
            candidates.push(direct)
        candidates.push.apply(candidates, root.commandCandidates())
        candidates.push.apply(candidates, root.overviewCandidates())
        candidates.push.apply(candidates, root.fileCandidates())
        const fallback = root.contentSearchCandidate()
        if (fallback !== null)
            candidates.push(fallback)

        let ordered = []
        const q = root.trimmedQuery()
        // Ranked or not, the rows are bucketed by section and the sections
        // keep the fixed order §7.5 asks for. Inside a bucket the registration
        // (or score) order is untouched.
        const buckets = []
        const byGroup = ({})
        if (q.length === 0) {
            // Registration order, but promote frequented directories inside 位置
            // so recent+frequent targets surface immediately.
            for (let index = 0; index < candidates.length; index += 1) {
                const item = candidates[index]
                const label = root.displayGroup(item)
                let bucket = byGroup[label]
                if (bucket === undefined) {
                    bucket = { group: label, entries: [], topScore: 0 }
                    byGroup[label] = bucket
                    buckets.push(bucket)
                }
                bucket.entries.push({ item: item, indices: [],
                                      bonus: item.frecencyBonus || 0, order: index })
            }
            for (let b = 0; b < buckets.length; b += 1) {
                if (buckets[b].group === qsTr("位置")) {
                    buckets[b].entries.sort(function (left, right) {
                        if (right.bonus !== left.bonus)
                            return right.bonus - left.bonus
                        return left.order - right.order
                    })
                }
            }
        } else {
            const ranked = []
            for (let index = 0; index < candidates.length; index += 1) {
                const item = candidates[index]
                const match = root.fuzzyMatch(q, item.label + " " + item.hint
                                               + " " + item.keywords)
                if (match === null)
                    continue
                const weightedScore = match.score + (item.frecencyBonus || 0)
                ranked.push({ item: item, score: weightedScore, indices: match.indices,
                              order: index })
            }
            ranked.sort(function (left, right) {
                if (right.score !== left.score)
                    return right.score - left.score
                return left.order - right.order
            })

            // Bucket by section; the score order survives inside each one.
            for (let index = 0; index < ranked.length; index += 1) {
                const entry = ranked[index]
                const label = root.displayGroup(entry.item)
                let bucket = byGroup[label]
                if (bucket === undefined) {
                    bucket = { group: label, entries: [], topScore: entry.score }
                    byGroup[label] = bucket
                    buckets.push(bucket)
                } else if (entry.score > bucket.topScore) {
                    bucket.topScore = entry.score
                }
                bucket.entries.push(entry)
            }
        }
        buckets.sort(function (left, right) {
            if (q.length > 0 && right.topScore !== left.topScore)
                return right.topScore - left.topScore
            return root.groupRank(left.group) - root.groupRank(right.group)
        })
        for (let index = 0; index < buckets.length; index += 1) {
            const bucket = buckets[index]
            for (let row = 0; row < bucket.entries.length; row += 1)
                ordered.push({ item: bucket.entries[row].item,
                               indices: bucket.entries[row].indices })
        }

        root.syncResultsModel(ordered)
        root.resultCount = results.count
        // `currentIndex` is an index into the model, not into the sectioned
        // rows: section headers are painted by the view and cost no index.
        list.currentIndex = results.count > 0 ? 0 : -1
        root.activeIndex = list.currentIndex
        if (list.currentIndex >= 0)
            list.positionViewAtBeginning()
    }

    function syncResultsModel(ordered: var): void {
        const existingCount = results.count
        const sharedCount = Math.min(existingCount, ordered.length)
        for (let index = 0; index < sharedCount; index += 1) {
            const item = ordered[index].item
            const indices = ordered[index].indices || []
            const groupLabel = root.displayGroup(item)
            const styledLabel = root.styledLabel(item.label, indices)
            const current = results.get(index)
            if (current.groupLabel !== groupLabel
                    || current.label !== item.label
                    || current.styledLabel !== styledLabel
                    || current.hint !== item.hint
                    || current.glyph !== item.glyph
                    || current.kind !== item.kind
                    || current.value !== item.value) {
                results.set(index, {
                    groupLabel: groupLabel,
                    label: item.label,
                    styledLabel: styledLabel,
                    hint: item.hint,
                    glyph: item.glyph,
                    kind: item.kind,
                    value: item.value
                })
            }
        }
        for (let index = sharedCount; index < ordered.length; index += 1) {
            const item = ordered[index].item
            const indices = ordered[index].indices || []
            results.append({
                groupLabel: root.displayGroup(item),
                label: item.label,
                styledLabel: root.styledLabel(item.label, indices),
                hint: item.hint,
                glyph: item.glyph,
                kind: item.kind,
                value: item.value
            })
        }
        if (existingCount > ordered.length)
            results.remove(ordered.length, existingCount - ordered.length)
    }

    function scheduleUpdate(): void {
        root.rebuild()
        const q = root.trimmedQuery()
        if (!root.remoteLocation && q.length >= 2 && !root.pathLike()) {
            searchTimer.restart()
        } else {
            searchTimer.stop()
            paletteSearchModel.cancel()
        }
    }

    function runFileSearch(): void {
        if (!root.visible || root.remoteLocation)
            return
        const q = root.trimmedQuery()
        if (q.length < 2 || root.pathLike())
            return
        const scope = root.scopePath !== "" ? root.scopePath : Workspace.homeDirectory
        if (scope === "")
            return
        // The palette searches one root (the current scope), so it uses the
        // explicit-path form of the scope rather than a volume walk.
        paletteSearchModel.search(scope, q, "current", "all", "any", "any")
    }

    function takeFocus(): void {
        input.forceActiveFocus()
    }

    function moveCurrent(delta: int): void {
        if (results.count === 0)
            return
        const next = (list.currentIndex + delta + results.count) % results.count
        list.currentIndex = next
        root.activeIndex = next
        list.positionViewAtIndex(next, ListView.Contain)
    }

    function activateCurrent(): void {
        if (list.currentIndex < 0 || list.currentIndex >= results.count)
            return
        const row = results.get(list.currentIndex)
        root.activated(row.kind, row.value)
    }

    SearchModel {
        id: paletteSearchModel
    }

    ListModel {
        id: results
    }

    Timer {
        id: searchTimer
        interval: 220
        repeat: false
        onTriggered: root.runFileSearch()
    }

    Connections {
        target: paletteSearchModel

        function onLoadedChanged() {
            if (root.visible)
                root.rebuild()
        }

        function onQueryChanged() {
            if (root.visible)
                root.rebuild()
        }
    }

    Connections {
        target: root.overviewModel

        function onModelReset() {
            root.overviewDirty = true
            if (root.visible)
                root.rebuild()
        }

        function onCountChanged() {
            root.overviewDirty = true
            if (root.visible)
                root.rebuild()
        }

        function onProjectBusyChanged() {
            root.overviewDirty = true
            if (root.visible)
                root.rebuild()
        }
    }

    onQueryChanged: root.scheduleUpdate()
    onOverviewModelChanged: root.overviewDirty = true
    onFolderActiveChanged: {
        root.commandsDirty = true
        if (root.visible)
            root.rebuild()
    }
    onRemoteLocationChanged: {
        root.commandsDirty = true
        if (root.visible)
            root.rebuild()
    }
    onShortcutMapChanged: root.commandsDirty = true
    onIsMacChanged: root.commandsDirty = true

    ModalOverlay {
        id: modalFrame
        anchors.fill: parent
        active: root.visible
        dark: root.dark
        accessibleTitle: qsTr("命令面板")
        panelWidth: Math.min(560, root.width - 32)
        topRatio: 0.15
        panelHeight: Math.min(430, root.height - Math.round(root.height * 0.15) - 96)
        radius: Theme.radiusXl
        animateIn: true
        onScrimCanceled: root.closePalette()
        onEscapePressed: root.closePalette()

        Item {
            id: panel
            anchors.fill: parent

        // Search bar: a 40 dp well with the small desktop corner, inset from
        // the panel's top edge. The palette's own chord is stated by the
        // footer; the band belongs to the query.
        Item {
            id: field

            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.topMargin: 10
            height: 40

            Rectangle {
                id: fieldWell

                anchors.left: parent.left
                anchors.right: parent.right
                anchors.leftMargin: 12
                anchors.rightMargin: 12
                anchors.verticalCenter: parent.verticalCenter
                height: parent.height
                radius: height / 2
                color: input.activeFocus ? Theme.toolbar : Theme.field
                border.width: input.activeFocus ? 2 : 0
                border.color: Theme.accent

                Behavior on color {
                    enabled: Theme.motion
                    ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                }
            }

            Glyph {
                x: 25
                width: 15
                height: 15
                anchors.verticalCenter: parent.verticalCenter
                kind: "search"
                tint: Theme.inkSecondary
            }

            TextInput {
                id: input

                anchors.left: parent.left
                anchors.leftMargin: 49
                anchors.right: escChip.left
                anchors.rightMargin: 12
                anchors.verticalCenter: parent.verticalCenter
                height: Theme.controlLg
                color: root.textColor
                selectionColor: root.accent
                selectedTextColor: Theme.inkOnAccent
                font.pixelSize: Theme.typeInput
                verticalAlignment: TextInput.AlignVCenter
                focus: true
                clip: true

                // The palette's field is its only text input, and it has no
                // visible label: the name and the hint have to come from here
                // or the field is announced as "text".
                Accessible.role: Accessible.EditableText
                Accessible.name: qsTr("命令面板搜索")
                Accessible.description: qsTr("搜索文件或命令")

                Synchronizer on text {
                    sourceObject: root
                    sourceProperty: "query"
                }

                Keys.onPressed: function (event) {
                    if (event.key === Qt.Key_Down) {
                        root.moveCurrent(1)
                        event.accepted = true
                    } else if (event.key === Qt.Key_Up) {
                        root.moveCurrent(-1)
                        event.accepted = true
                    } else if (event.key === Qt.Key_PageDown) {
                        root.moveCurrent(8)
                        event.accepted = true
                    } else if (event.key === Qt.Key_PageUp) {
                        root.moveCurrent(-8)
                        event.accepted = true
                    } else if (event.key === Qt.Key_Home) {
                        if (results.count > 0) {
                            list.currentIndex = 0
                            root.activeIndex = 0
                        }
                        event.accepted = true
                    } else if (event.key === Qt.Key_End) {
                        if (results.count > 0) {
                            list.currentIndex = results.count - 1
                            root.activeIndex = list.currentIndex
                        }
                        event.accepted = true
                    } else if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter) {
                        root.activateCurrent()
                        event.accepted = true
                    } else if (event.key === Qt.Key_Escape) {
                        root.closePalette()
                        event.accepted = true
                    }
                }
            }

            Text {
                anchors.left: parent.left
                anchors.leftMargin: 49
                anchors.verticalCenter: parent.verticalCenter
                visible: input.text.length === 0
                text: root.pathLike() ? qsTr("跳到路径…") : qsTr("搜索文件或命令")
                color: Theme.inkTertiary
                font.pixelSize: Theme.typeInput
            }

            // Clickable Esc keycap: states the shortcut and also lets pointer
            // users dismiss the palette with one click.
            Rectangle {
                id: escChip

                anchors.right: parent.right
                anchors.rightMargin: 22
                anchors.verticalCenter: parent.verticalCenter
                width: 30
                height: Theme.controlXs
                radius: escMouse.pressed ? Theme.radiusButtonPress : height / 2
                color: escMouse.containsMouse ? Theme.hover : "transparent"
                border.width: 1
                border.color: escMouse.containsMouse ? Theme.outline : Theme.outlineVariant

                Behavior on color {
                    enabled: Theme.motion
                    ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                }

                Accessible.role: Accessible.Button
                Accessible.name: qsTr("关闭命令面板")
                Accessible.onPressAction: root.closePalette()

                Text {
                    anchors.centerIn: parent
                    text: "Esc"
                    color: escMouse.containsMouse ? Theme.ink : Theme.inkTertiary
                    font.family: Theme.monoFamily
                    font.pixelSize: Theme.typeMicro
                    textFormat: Text.PlainText
                }

                ToolTip { text: qsTr("关闭 (Esc)") }

                MouseArea {
                    id: escMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: root.closePalette()
                }
            }
        }

        Rectangle {
            id: fieldRule

            anchors.left: parent.left
            anchors.right: parent.right
            anchors.leftMargin: 16
            anchors.rightMargin: 16
            anchors.top: field.bottom
            height: Theme.ruleWidth(Screen.devicePixelRatio)
            color: root.hairline
        }

        // Results. Section headers are painted by the view; `currentIndex` is
        // still the flat result index the keyboard moves in.
        ListView {
            id: list

            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: fieldRule.bottom
            anchors.bottom: footerBar.top
            anchors.leftMargin: 4
            anchors.rightMargin: 4
            anchors.topMargin: 4
            anchors.bottomMargin: 4
            clip: true
            focus: false
            model: results
            reuseItems: true
            boundsBehavior: Flickable.StopAtBounds
            cacheBuffer: 200

            /// The rows are the palette's answer to the query; the section
            /// headers painted between them are labels on a list, not entries.
            Accessible.role: Accessible.List
            Accessible.name: qsTr("命令面板结果")

            section.property: "groupLabel"
            section.criteria: ViewSection.FullString
            section.delegate: Item {
                id: sectionRow

                required property string section

                width: list.width
                height: 28

                Text {
                    x: 12
                    anchors.bottom: parent.bottom
                    anchors.bottomMargin: 4
                    text: sectionRow.section
                    color: Theme.inkSecondary
                    font.pixelSize: Theme.typeMicro
                    font.weight: Theme.weightEmphasis
                    textFormat: Text.PlainText
                }
            }

            delegate: Item {
                id: row

                required property int index
                required property string label
                required property string styledLabel
                required property string hint
                required property string glyph
                required property string kind
                required property string value

                width: list.width
                height: Theme.controlXl

                property bool reusing: false
                readonly property bool current: list.currentIndex === row.index

                ListView.onPooled: {
                    row.reusing = true
                    paletteRowRipple.release()
                }
                ListView.onReused: {
                    row.reusing = true
                    Qt.callLater(function () {
                        if (row !== null)
                            row.reusing = false
                    })
                }

                /// The chord is already drawn in the row, but it is text; the
                /// description carries it to a reader that never sees the plate.
                Accessible.role: Accessible.ListItem
                Accessible.name: row.label
                Accessible.description: row.hint
                Accessible.selectable: true
                Accessible.selected: row.current
                Accessible.onPressAction: {
                    list.currentIndex = row.index
                    root.activeIndex = row.index
                    root.activateCurrent()
                }

                // M3 Expressive selection: a `secondaryContainer` block, not a
                // wash plus a rail. The same block marks the row Enter will run.
                Rectangle {
                    id: paletteRowPlate
                    anchors.fill: parent
                    anchors.leftMargin: 4
                    anchors.rightMargin: 4
                    anchors.topMargin: 1
                    anchors.bottomMargin: 1
                    radius: Theme.radiusMd
                    color: row.current ? Theme.selection
                        : (rowMouse.containsMouse ? Theme.hover : "transparent")

                    Behavior on color {
                        enabled: Theme.motion && !row.reusing
                        ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                    }

                    InkRipple {
                        id: paletteRowRipple
                        radius: Theme.radiusMd
                    }
                }

                Glyph {
                    x: 13
                    width: 14
                    height: 14
                    anchors.verticalCenter: parent.verticalCenter
                    kind: row.glyph
                    dpr: root.dpr
                    tint: row.current ? Theme.selectionInk : Theme.inkTertiary
                }

                Text {
                    anchors.left: parent.left
                    anchors.leftMargin: 36
                    anchors.right: hintText.left
                    anchors.rightMargin: 12
                    anchors.verticalCenter: parent.verticalCenter
                    text: row.styledLabel
                    textFormat: Text.StyledText
                    color: row.current ? Theme.selectionInk : root.textColor
                    font.pixelSize: Theme.typeBody
                    font.weight: row.current ? Theme.weightStrong : Font.Normal
                    elide: Text.ElideRight
                }

                Text {
                    id: hintText

                    anchors.right: parent.right
                    anchors.rightMargin: 13
                    anchors.verticalCenter: parent.verticalCenter
                    width: Math.min(220, implicitWidth)
                    text: row.hint
                    color: row.current ? Theme.selectionInk : Theme.inkTertiary
                    font.pixelSize: Theme.typeMicro
                    font.family: Theme.monoFamily
                    textFormat: Text.PlainText
                    elide: Text.ElideMiddle
                    horizontalAlignment: Text.AlignRight
                }

                MouseArea {
                    id: rowMouse

                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onPressed: function (mouse) {
                        const pt = paletteRowPlate.mapFromItem(rowMouse, mouse.x, mouse.y)
                        paletteRowRipple.burst(pt.x, pt.y)
                    }
                    onReleased: paletteRowRipple.release()
                    onCanceled: paletteRowRipple.release()
                    onClicked: {
                        list.currentIndex = row.index
                        root.activeIndex = row.index
                        root.activateCurrent()
                    }
                }
            }
        }

        // Empty state: says whether the filename traversal is still running,
        // because "no results" while the scan continues would be a lie, and
        // names the two things that still work when it has stopped.
        Column {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: fieldRule.bottom
            anchors.bottom: footerBar.top
            anchors.leftMargin: 16
            anchors.rightMargin: 16
            anchors.topMargin: 16
            spacing: 6
            visible: results.count === 0

            M3Loader {
                anchors.horizontalCenter: parent.horizontalCenter
                visible: root.searchingFiles
                width: 32
                height: 32
                running: root.searchingFiles
            }

            Text {
                width: parent.width
                text: root.searchingFiles
                    ? qsTr("正在搜索文件…")
                    : (root.trimmedQuery().length === 0
                        ? qsTr("没有可用的入口")
                        : qsTr("没有匹配 “") + root.trimmedQuery() + "”")
                color: Theme.inkSecondary
                font.pixelSize: Theme.typeBody
                wrapMode: Text.Wrap
            }
        }

        ScrollBar {
            target: list
            anchors.right: parent.right
            anchors.rightMargin: 6
            anchors.top: fieldRule.bottom
            anchors.bottom: footerBar.top
        }

        Rectangle {
            id: footerBar

            anchors.left: parent.left
            anchors.right: parent.right
            anchors.bottom: parent.bottom
            height: Theme.controlLg
            color: "transparent"

            Rectangle {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: parent.top
                height: Theme.ruleWidth(Screen.devicePixelRatio)
                color: root.hairline
            }

            Text {
                x: 12
                anchors.verticalCenter: parent.verticalCenter
                text: qsTr("↑↓ 选择") + " · " + qsTr("↵ 执行") + " · " + qsTr("Esc 关闭")
                color: Theme.inkTertiary
                font.pixelSize: Theme.typeMicro
            }

            Text {
                anchors.right: parent.right
                anchors.rightMargin: 12
                anchors.verticalCenter: parent.verticalCenter
                text: root.searchingFiles ? qsTr("搜索文件…")
                    : qsTr("%n 个结果", "", root.resultCount)
                color: Theme.inkTertiary
                font.pixelSize: Theme.typeMicro
            }
        }
        }
    }
}
