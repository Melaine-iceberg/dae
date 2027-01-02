pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Dialogs
import dae 1.0
import dae.activation 1.0
import "Localize.js" as Localize
import "Shell.js" as ShellState
import "Shortcut.js" as ShortcutJS

// One top-level window and its tabs.
//
// Gate 4 measured the second window on the same native path as the first:
// `WindowController.attach()` writes the frame, backdrop and hit test for
// whatever HWND this window got. Tear-off is therefore "create another
// ShellWindow, hand it the tab object"; there is no pool, and the tab's model
// (and its rows) moves without being copied.
//
// This file also owns every command that needs a dialog or a menu: the
// listing itself only selects rows and emits intent, so a second view of the
// same model (a future details pane) would not have to duplicate the policy.
Window {
    id: root

    property string token: "dae-main"
    property bool firstWindow: false
    property string startupPath: ""
    property var initialTabs: []
    property int initialActive: 0
    // Theme follows the appearance preference first and the OS only when the
    // preference asks for it. `dark` stays a binding so a change in the panel
    // repaints every window, not just the one that made the change.
    final property bool dark: Appearance.theme === "dark"
        || (Appearance.theme === "system" && Workspace.systemDark)
    /// The material the native window actually drew, which may be `none` even
    /// when the user asked for a material this machine cannot composite.
    /// Children read this to choose solid or translucent chrome.
    readonly property string material: chrome.appliedMaterial
    /// Cmd on macOS, Ctrl elsewhere; also how a recorded binding is written.
    readonly property bool isMac: Qt.platform.os === "osx"
    readonly property bool isLinux: Qt.platform.os === "linux"
    readonly property bool useSystemTitlebar: isLinux && Appearance.systemTitlebar
    readonly property real dpr: Screen.devicePixelRatio

    /// Right-to-left locales mirror the whole shell: Qt resolves the direction
    /// from the translator, and children inherit because QML does not mirror by
    /// default. Glyphs that encode a direction (chevrons, the back arrow) stay
    /// as drawn; their semantics follow the mirrored anchors.
    // Note: qmllint cannot see `layoutDirection` on its `Qt.application` stub;
    // it is a real QGuiApplication property.
    // qmllint disable missing-property
    LayoutMirroring.enabled: Qt.application.layoutDirection === Qt.RightToLeft
    // qmllint enable missing-property
    LayoutMirroring.childrenInherit: true

    objectName: token
    width: 1180
    height: 780
    minimumWidth: 640
    minimumHeight: 420
    visible: false
    title: root.activeTab !== null ? root.activeTab.title : "dae"
    color: "transparent"
    flags: Qt.Window | Qt.FramelessWindowHint
        | Qt.WindowMinimizeButtonHint | Qt.WindowMaximizeButtonHint
        | Qt.WindowCloseButtonHint

    final property var tabs: []
    /// Tabs closed in this window, oldest first. Reopening pops the newest;
    /// the cap keeps a session's undo from growing without bound.
    final property var closedTabs: []
    readonly property int closedTabLimit: 16
    /// Toolbar action ids in display order. The defaults match the components
    /// declared in the path bar; `syncToolbarOrder` reconciles a stored value.
    property list<string> toolbarLeadingItems: ["back", "forward", "up", "refresh"]
    property list<string> toolbarTrailingItems: ["search", "trash", "view", "more"]
    property list<string> toolbarExtraItems: []
    /// The tab the open tab menu belongs to.
    property int tabMenuIndex: -1
    property int activeIndex: 0
    property bool closingDisposed: false
    /// Set after the first window has built its starting tab. An activation
    /// that arrives before this stays in the native pending list.
    property bool activationReady: false
    /// The portal FileChooser request currently shown in `filePickerLayer`,
    /// empty when none. `portalPickerAccepted` separates a confirm from a
    /// cancel when the picker's `closed` arrives before its accept callback.
    property string portalPickerId: ""
    property bool portalPickerAccepted: false
    property string portalParentWindow: ""
    property bool terminalActive: false
    /// The terminal panel is built the first time the terminal is opened;
    /// nothing in the window needs it before that. This is not a startup win
    /// by itself (docs/qml-aot.md §14): the one-time font work its first
    /// `TerminalItem` used to pay simply moved to the first other text item.
    property bool terminalLoaded: false
    property bool sidebarVisible: true
    /// Session-only drawer state used while the window is narrower than `bpExpanded`.
    property bool narrowSidebarOpen: false
    /// §B1: the width-class automation only runs until the user says
    /// otherwise in this window. An explicit switch is session state and never
    /// a preference, so it cannot fight `ExplorerPrefs`.
    property bool sidebarUserToggled: false
    /// The inspector is off by default (proposal §11.5): it describes a
    /// selection, and an always-on panel spends 300 dp on "nothing selected".
    /// Ctrl+I or the status bar button opens it, per window.
    property bool inspectorVisible: false
    /// Set when the user closes the inspector in this window: an extra-large
    /// window stops opening it for a selection.
    property bool inspectorUserClosed: false
    /// The second pane's own tabs (§11.4): the pane has a strip and a history
    /// of its own, so it behaves like a second window docked to the right
    /// rather than a preview of the first. Created the first time split view
    /// is enabled and disposed when it is turned off, so an unused pane never
    /// holds a watcher.
    final property var splitTabs: []
    property int splitActiveIndex: 0
    final readonly property Tab splitTab: (splitActiveIndex >= 0
        && splitActiveIndex < splitTabs.length) ? splitTabs[splitActiveIndex] : null
    property real splitRatio: 0.5
    final property bool splitFocused: false
    property bool syncNavigating: false
    final property Tab archivePendingTab: null
    /// True while the second pane's locator shows its editor instead of the
    /// breadcrumb trail. The pane owns its own path, so it owns its own mode.
    property bool splitPathEditing: false
    /// True while the path bar shows its editor instead of the breadcrumb
    /// trail. Only the editor has a path to type into; the trail is the bar's
    /// normal shape.
    property bool pathEditing: false
    final property string searchQuery: ""
    property string searchMode: "name"
    /// Whether the search field is out. It stays out while a query is live, so
    /// the results and the field that produced them never separate.
    property bool searchOpen: false
    property bool searchRegex: false
    property bool searchCase: false
    property bool searchWholeWord: false
    property bool searchGlobBarOpen: false
    property bool searchReplaceBarOpen: false
    /// The content query's file filter, as the glob list the backend takes.
    property string searchFilter: ""
    /// Custom include / exclude globs typed in the ContentResults filter bar.
    property string searchIncludeGlob: ""
    property string searchExcludeGlob: ""
    /// Which category produced `searchFilter`. The bar paints the label; the
    /// shell keeps the id so a language change or a mode switch cannot lose
    /// the selection.
    property string searchType: "all"
    /// Where a name search looks: `here` (this folder only), `subfolders`
    /// (this folder and everything under it) or `all` (every volume). A tag
    /// click switches this to `all` for its one query, because a tag is a fact
    /// about files across the disk rather than about this folder.
    property string searchScope: "subfolders"
    /// Name search reuses the listing's buckets: one filter vocabulary, one
    /// menu, one place to explain what "images" means.
    readonly property string searchKind: ExplorerPrefs.kindFilter
    readonly property string searchModified: ExplorerPrefs.modifiedFilter
    readonly property string searchSize: ExplorerPrefs.sizeFilter
    readonly property var searchHistoryEntries: {
        try {
            return JSON.parse(ExplorerPrefs.searchHistory)
        } catch (error) {
            return []
        }
    }
    /// Named searches, as the preference singleton stores them. The sidebar
    /// draws the rows; this is what a click resolves an id against.
    readonly property var savedSearches: {
        try {
            const entries = JSON.parse(ExplorerPrefs.savedSearches)
            return Array.isArray(entries) ? entries : []
        } catch (error) {
            return []
        }
    }
    property string promptMode: ""
    property string promptPath: ""
    /// The template a "template" prompt will instantiate into `promptPath`.
    property string promptTemplate: ""
    property string contextPath: ""
    /// The folder whose empty area the menu belongs to (`contextKind: "empty"`).
    /// It is both the shell item the extensions run on and the directory the
    /// rest of the menu creates entries in.
    property string contextBackgroundPath: ""
    /// Whether that background folder refuses writes (a remote pane, or a
    /// read-only archive); the menu is rebuilt in place when extensions land.
    property bool contextBackgroundReadOnly: false
    /// The block device an unmounted volume menu acts on; empty for menus that
    /// address a mount point instead.
    property string contextDevice: ""
    /// The current folder's display name, captured with the bar menu so
    /// "copy name" copies what the crumb showed, not a re-derived basename.
    property string contextName: ""
    property bool contextIsDir: false
    /// Which menu is open: `row`, `empty`, `trash`, `sidebar`, `breadcrumb`
    /// (the folded ancestors) or `breadcrumbBar` (a right-click on the trail).
    /// The shell commands answer asynchronously, and only the row menu is
    /// rebuilt when they arrive.
    property string contextKind: ""
    /// The breadcrumb segment whose child-directory menu is currently open.
    property string expandedCrumbPath: ""
    property bool expandedCrumbSplit: false
    /// The row menu's second page is open (see `rowMoreMenuItems`). The page is
    /// part of the menu rather than a flyout, so the installed apps' commands
    /// and the archive/space submenus keep working one level deep.
    property bool rowMenuMore: false
    property string contextTrashId: ""
    property string contextTrashParent: ""
    property string confirmMode: ""
    final property list<string> confirmTrashIds: []
    property string archiveMode: ""
    property string archiveTarget: ""
    property string archiveDestination: ""
    property string archiveFormat: ""
    property list<string> archivePaths: []
    /// True while the cloud dialog owns an in-flight browser round trip. If the
    /// user dismisses the dialog first, a late success only refreshes the
    /// sidebar instead of navigating away from what they are doing.
    property bool cloudPending: false

    final readonly property Tab activeTab: (activeIndex >= 0 && activeIndex < tabs.length)
        ? tabs[activeIndex] : null
    final readonly property string activePath: activeTab !== null ? activeTab.listing.path : ""
    /// The primary pane's Git view. The status bar and branch panel bind to the
    /// listing model because that model owns the repository the pane shows.
    final readonly property DirectoryListModel gitListing: activeTab !== null ? activeTab.listing : null
    final readonly property bool trashActive: activeTab !== null && activeTab.trash
    final readonly property bool overviewActive: activeTab !== null && activeTab.overview
    final readonly property bool settingsActive: activeTab !== null && activeTab.settings
    final readonly property bool folderActive: activeTab !== null && activeTab.folder
    /// §B1: the M3 width class of this window, and the panel rules that hang
    /// off it. Compact and medium fold the sidebar away; extra-large has the
    /// room for the inspector and for a wider column.
    readonly property string widthClass: Theme.widthClass(root.width)
    final readonly property bool narrowWindow: root.width < Theme.bpExpanded
    readonly property bool extraLargeWindow: root.width >= Theme.bpExtraLarge
    readonly property bool sidebarModalMode: root.narrowWindow && !root.settingsActive
    readonly property bool sidebarShown: root.narrowWindow
        ? root.narrowSidebarOpen : root.sidebarVisible
    readonly property bool sidebarModalOpen: root.sidebarModalMode && root.narrowSidebarOpen
    onNarrowWindowChanged: if (!root.narrowWindow) root.narrowSidebarOpen = false
    /// §B1: whether a selection may open the inspector on its own. An
    /// extra-large window has the room for it — unless the user closed the
    /// pane in this window, which is session state and not a preference.
    readonly property bool inspectorAutoOpens: root.extraLargeWindow
        && !root.inspectorUserClosed
    /// The column's width. At extra-large the default grows from 240 to 280 dp;
    /// a width the user dragged stays theirs.
    readonly property int sidebarTargetWidth: (root.extraLargeWindow
        && Math.round(ExplorerPrefs.sidebarWidth) === Theme.sidebarWidth)
        ? 280 : ExplorerPrefs.sidebarWidth
    /// The bar's label for the non-folder surfaces. A folder tab keeps
    /// using the breadcrumb trail or the path editor.
    readonly property string surfaceTitle: {
        if (trashActive)
            return qsTr("回收站")
        if (overviewActive)
            return qsTr("概览")
        if (settingsActive)
            return qsTr("设置")
        return ""
    }
    readonly property bool gitVisible: folderActive && gitListing !== null
        && gitListing.gitRoot !== "" && gitListing.gitBranch !== ""
    /// True while the tab is browsing a network backend. Local-only actions
    /// (terminal, recycle bin, name/content search, OS open/reveal) are gated
    /// on this instead of failing after the click.
    final readonly property bool remoteLocation: folderActive
        && (activeTab.listing.remote || root.isRemotePath(activeTab.listing.path))
    property bool currentFavorite: false
    function syncFavorite(): void {
        root.currentFavorite = root.folderActive && root.activePath !== ""
            ? Workspace.isFavorite(root.activePath) : false
    }
    onActivePathChanged: syncFavorite()
    onFolderActiveChanged: syncFavorite()
    /// §B1: growing into extra-large with something selected opens the
    /// inspector, unless the user closed it in this window.
    onExtraLargeWindowChanged: root.syncInspectorForWidth()
    final readonly property bool searchActive: folderActive && searchQuery.trim().length > 0
    readonly property bool contentSearchActive: searchActive && searchMode === "content"
    final readonly property bool splitActive: ExplorerPrefs.splitEnabled
        && folderActive && !searchActive
    final readonly property bool flattenActive: activeTab !== null
        && activeTab.listing !== null && activeTab.listing.flattened
    /// Built on first use so single-pane windows pay no second FileList/Locator.
    property bool splitLoaded: splitActive
    onSplitActiveChanged: if (splitActive) splitLoaded = true
    final readonly property FileList splitList: splitPaneLoader.item !== null
        ? (splitPaneLoader.item as ShellSplitPane).list
        : null
    final readonly property Locator splitLocator: splitPaneLoader.item !== null
        ? (splitPaneLoader.item as ShellSplitPane).locator
        : null
    /// §11.4: F5/F6 only mean "send to the other pane" while both panes show a
    /// folder and no editor or dialog owns the keyboard. While they do, the
    /// configured refresh key stands down if it is one of those two keys.
    readonly property bool splitTransferActive: splitActive && !modalOpen
        && !pathEditing && !splitPathEditing
    /// The listing the footer's action bar acts on: the focused pane when
    /// split view is on, the primary one otherwise — the same rule a
    /// window-level shortcut follows.
    final readonly property FileList actionList: (splitActive && splitFocused && splitList !== null)
        ? splitList : fileList
    final readonly property int actionCount: actionList !== null ? actionList.selectionCount : 0
    /// The status strip stays pinned at `Theme.shellStatus`; selection actions
    /// float above the listing in `FloatingActionBar` so counts, Git branch,
    /// filters, transfers, and pane toggles never disappear when selecting.
    readonly property bool actionActive: folderActive && actionCount > 0
    readonly property int footerHeight: Theme.shellStatus
    /// The tab and list a context menu was opened from. `null` means the
    /// primary pane, which is also the only pane when split view is off.
    final property Tab contextTab: null
    final property FileList contextList: null
    final readonly property bool searchBusy: activeTab === null ? false
        : (searchMode === "content" ? activeTab.contentSearch.busy : activeTab.nameSearch.busy)
    /// What the filter row reports on the right. Name search counts rows;
    /// content search counts the files that hold a match, because one file can
    /// answer with a dozen lines and "12 项匹配" would then be a lie about the
    /// number of files the user is about to see.
    readonly property int searchMatchCount: {
        if (activeTab === null || !searchActive)
            return 0
        return searchMode === "content" ? activeTab.contentSearch.fileCount
                                        : activeTab.nameSearch.loaded
    }
    readonly property string mod: Qt.platform.os === "osx" ? "Meta" : "Ctrl"
    /// `Theme.accent` already resolves the preference (`system` reads the
    /// desktop accent, `brand` keeps the app's teal), so the shell passes the
    /// same colour down rather than deciding a second time.
    readonly property color accent: Theme.accent
    /// Whether the active tab has somewhere to go back or forward to. The
    /// stacks live on the tab, so a torn-off window keeps its own.
    /// One switch for every Behavior in the shell. Qt 6 has no system-wide
    /// reduced-motion query, so the preference lives in `explorer.ini`.
    readonly property bool reduceMotion: ExplorerPrefs.reduceMotion
    final readonly property bool canGoBack: activeTab !== null && activeTab.canGoBack
    final readonly property bool canGoForward: activeTab !== null && activeTab.canGoForward
    /// §6.2: a focused column header resizes with Alt+←/→, which is the
    /// history chord on Windows and Linux. The window's shortcuts stand down
    /// while one holds focus, so the header's own keys are what answer.
    readonly property bool headerResizeFocused: fileList.headerFocused
    readonly property bool instantFilterVisible: fileList.instantFilterVisible
        || (root.splitList !== null && root.splitList.instantFilterVisible)
        || (splitList !== null && splitList.headerFocused)
    /// `settings.toml` arrives as JSON because QML has no typed map property.
    /// Empty values are deliberate unbinds and therefore stay empty.
    readonly property var shortcutMap: {
        try {
            return JSON.parse(Workspace.shortcutsJson)
        } catch (error) {
            return ({})
        }
    }
    function shortcutBinding(id: string): string {
        const value = root.shortcutMap ? root.shortcutMap[id] : undefined
        return value !== undefined ? String(value) : ""
    }
    function shortcutDisplay(id: string): string {
        return ShortcutJS.display(root.shortcutBinding(id), root.isMac)
    }
    /// A chord the shell fixes itself, with no row in `settings.toml`. It
    /// prints through the same formatter, so `Mod+Shift+N` reads `⇧⌘N` on
    /// macOS instead of leaking the internal `Meta` spelling into a menu.
    function chord(binding: string): string {
        return ShortcutJS.display(binding, root.isMac)
    }
    function shortcutSequence(id: string): string {
        return ShortcutJS.qtSequence(root.shortcutBinding(id), root.isMac)
    }
    function shortcutMatches(event: var, id: string): bool {
        return ShortcutJS.matches(event, root.shortcutBinding(id))
    }

    /// §6.2: the grid's zoom writes the one preference every zoom input reads
    /// — the wheel with Ctrl, the pinch, the chords and the ± buttons beside
    /// the scroll field all end here, so the four can never disagree.
    function zoomIconSize(delta: int): void {
        const next = Math.max(24, Math.min(96, ExplorerPrefs.iconSize + delta))
        if (next !== ExplorerPrefs.iconSize)
            ExplorerPrefs.setNumber("iconSize", next)
    }

    /// A few status lines are formatted in Rust, where the shared model code
    /// also feeds the Tauri shell. Translate the fixed shapes here rather than
    /// making the backend pick a language; anything unrecognised is passed
    /// through untouched.
    function localizeBackend(text: string): string {
        if (!text)
            return text
        let match = /^Items: (\d+) · (.+)$/.exec(text)
        if (match)
            return qsTr("%1 项 · %2").arg(match[1]).arg(match[2])
        match = /^(?:Items: )?(\d+)$/.exec(text)
        if (match)
            return qsTr("%n 项", "", Number(match[1]))
        match = /^(\d+) items?$/.exec(text)
        if (match)
            return qsTr("%n 项", "", Number(match[1]))
        match = /^Results: (\d+)( · Truncated)?$/.exec(text)
        if (match)
            return qsTr("%n 项结果", "", Number(match[1]))
                + (match[2] ? " · " + qsTr("已截断") : "")
        match = /^Files: (\d+) · Matches: (\d+)( · Truncated)?$/.exec(text)
        if (match)
            return qsTr("%1 个文件 · %2 处匹配").arg(match[1]).arg(match[2])
                + (match[3] ? " · " + qsTr("已截断") : "")
        match = /^(\d+) changes?$/.exec(text)
        if (match)
            return qsTr("%n 项变更", "", Number(match[1]))
        match = /^(Copy|Move) (\d+) items? → (.+)$/.exec(text)
        if (match)
            return qsTr("%1 %2 项 → %3")
                .arg(match[1] === "Copy" ? qsTr("复制") : qsTr("移动"))
                .arg(match[2]).arg(match[3])
        match = /^Switched to branch (.+)$/.exec(text)
        if (match)
            return qsTr("已切换到分支 %1").arg(match[1])
        match = /^Created branch (.+)$/.exec(text)
        if (match)
            return qsTr("已创建分支 %1").arg(match[1])
        match = /^Could not create log directory: (.+)$/.exec(text)
        if (match)
            return qsTr("无法创建日志目录：%1").arg(match[1])
        // Workspace status and progress lines are built in shared Rust code.
        // Their fixed vocabulary is translated here; a current file name in a
        // progress label is user data and falls through unchanged.
        switch (text) {
        case "No matches": return qsTr("没有匹配项")
        case "No matching content": return qsTr("没有匹配内容")
        case "Invalid search query": return qsTr("搜索表达式无效")
        case "Loading…": return qsTr("读取中…")
        case "Loading Trash…": return qsTr("读取回收站…")
        case "Loading folder…": return qsTr("读取文件夹…")
        case "Searching…": return qsTr("搜索中…")
        case "Searching file contents…": return qsTr("搜索文件内容…")
        case "Trash is empty": return qsTr("回收站是空的")
        case "Creating…": return qsTr("新建中…")
        case "Renaming…": return qsTr("重命名中…")
        case "Moving to Trash…": return qsTr("移到回收站…")
        case "Deleting…": return qsTr("删除中…")
        case "Duplicating…": return qsTr("创建副本…")
        case "Creating shortcut…": return qsTr("创建快捷方式…")
        case "Copying…": return qsTr("复制中…")
        case "Moving…": return qsTr("移动中…")
        case "Copying as administrator…": return qsTr("以管理员身份复制中…")
        case "Moving as administrator…": return qsTr("以管理员身份移动中…")
        case "Compressing…": return qsTr("压缩中…")
        case "Extracting…": return qsTr("解压中…")
        case "Undoing…": return qsTr("撤销中…")
        case "Redoing…": return qsTr("重做中…")
        case "Restoring…": return qsTr("恢复中…")
        case "Deleting permanently…": return qsTr("永久删除中…")
        case "Emptying Trash…": return qsTr("清空回收站…")
        case "Opening…": return qsTr("正在打开…")
        case "Setting as default…": return qsTr("正在设为默认打开方式…")
        case "Calculating…": return qsTr("计算中…")
        case "Created": return qsTr("已创建")
        case "Renamed": return qsTr("已重命名")
        case "Moved to Trash": return qsTr("已移到回收站")
        case "Permanently deleted": return qsTr("已永久删除")
        case "Duplicated": return qsTr("已创建副本")
        case "Shortcut created": return qsTr("已创建快捷方式")
        case "Copied": return qsTr("已复制")
        case "Moved": return qsTr("已移动")
        case "Transfer cancelled": return qsTr("传输已取消")
        case "Compressed": return qsTr("已压缩")
        case "Extracted": return qsTr("已解压")
        case "Undone": return qsTr("已撤销")
        case "Redone": return qsTr("已重做")
        case "Opened": return qsTr("已打开")
        case "Restored": return qsTr("已恢复")
        case "The templates folder does not exist": return qsTr("模板文件夹不存在")
        case "Could not read settings": return qsTr("无法读取设置")
        case "Trash emptied": return qsTr("已清空回收站")
        case "Done": return qsTr("完成")
        case "Opened in system terminal": return qsTr("已在系统终端中打开")
        case "Added to favorites": return qsTr("已固定")
        case "Removed from favorites": return qsTr("已取消固定")
        case "Connection removed": return qsTr("已移除连接")
        case "Cloud account removed": return qsTr("已移除云盘账户")
        case "Connection test succeeded": return qsTr("连接测试成功")
        case "Synced with remote": return qsTr("已同步远程仓库")
        case "Pulled remote updates": return qsTr("已拉取远程更新")
        case "Pushed to remote": return qsTr("已推送到远程")
        case "Fetched remote updates": return qsTr("已获取远程更新")
        case "Closed": return qsTr("已关闭")
        case "Shortcuts saved": return qsTr("快捷键已保存")
        case "Terminal settings saved": return qsTr("终端设置已保存")
        case "Opened log directory": return qsTr("已打开日志目录")
        default: return Localize.message(text)
        }
    }

    /// The strip's line while the shell runs a command that is not a transfer.
    /// The measure leads and the label follows because the strip elides from the
    /// right: a file name is the one part of this line that may be cut, the
    /// number is the part that says how much is left. Until the operation knows
    /// its size — a trash purge is still listing the bin — `progressTotal` is 0,
    /// and printing "0/0" would be worse than printing nothing.
    function operationProgressText(): string {
        const titleRaw = Workspace.progressTitle !== ""
            ? Workspace.progressTitle : Workspace.progressLabel
        const label = root.localizeBackend(titleRaw)
        const total = Workspace.progressTotal
        if (total <= 0)
            return label
        const done = Workspace.progressDone
        // A delete and the size walk count entries, so the count is the honest
        // number to print. Compressing and extracting count bytes, where
        // "1048576/52428800" would read as an item count and be wrong by six
        // orders of magnitude; a move is either — it copies bytes across
        // volumes and counts entries when it only re-links them — so both get
        // the percentage, which is right either way.
        const kind = Workspace.progressKind
        if (kind === "delete" || kind === "properties")
            return Math.round(done) + "/" + Math.round(total) + " · " + label
        return Math.round(done * 100 / total) + "% · " + label
    }

    /// §7.3.3's left-hand sentence: `58 项 · 2 个文件夹 · 56 个文件`. The two
    /// counts come from the same single pass that already fills the type
    /// breakdown, so this line costs no extra walk. A listing that ended in an
    /// error has no counts to show and keeps its status message instead.
    function listingSummary(listing: DirectoryListModel): string {
        if (!listing.finished)
            return listing.loaded + qsTr(" 项 · 读取中…")
        if (!/^\d+ items?$/.test(listing.status))
            return root.localizeBackend(listing.status)
        let text = qsTr("%n 项", "", listing.loaded)
        if (listing.folders > 0)
            text += " · " + qsTr("%n 个文件夹", "", listing.folders)
        if (listing.files > 0)
            text += " · " + qsTr("%n 个文件", "", listing.files)
        return text
    }
    readonly property string sourceLabel: config === null ? ""
        : config.startupSource === "deepLink" ? qsTr("深链")
        : config.startupSource === "recent" ? qsTr("最近访问")
        : config.startupSource === "commandLine" ? qsTr("命令行") : qsTr("主目录")
    readonly property string profileText: config === null ? ""
        : qsTr("启动: ") + sourceLabel
          + " · " + (config.settingsFound ? "settings.toml" : qsTr("默认设置"))
          + " · " + (config.configDir !== "" ? config.configDir : qsTr("配置目录不可用"))

    /// The nav / path / status bands are solid; the material lives only in the
    /// tab bar, which paints its own translucent veil (TopBar.chromeColor).
    readonly property color chromeColor: Theme.chrome
    readonly property color textColor: Theme.ink
    readonly property color mutedColor: Theme.inkSecondary
    readonly property color hairline: Theme.hairline

    /// A word-and-glyph chip in the 24 dp status strip. §7.3.3 puts tags,
    /// filters and the sidebar here, and they speak the one chip's language
    Loader {
        id: configLoader
        active: root.firstWindow
        sourceComponent: Component {
            AppConfig {}
        }
    }

    readonly property AppConfig config: configLoader.item as AppConfig
    /// Active role owned by the shared lazy `Menu` host:
    /// "" | "context" | "more" | "tags" | "searchHistory" | "new" | "searchType"
    final property string activeMenuKind: ""
    final readonly property Menu sharedMenu: sharedMenuSurface.content as Menu
    final readonly property bool sharedMenuShown: sharedMenu !== null && sharedMenu.shown
    final readonly property bool contextMenuShown: sharedMenuShown && activeMenuKind === "context"
    final readonly property DisplayMenu displayMenu: displayMenuSurface.content as DisplayMenu
    final readonly property bool displayMenuShown: displayMenu !== null && displayMenu.shown
    final readonly property FilterMenu filterMenu: filterMenuSurface.content as FilterMenu
    final readonly property bool filterMenuShown: filterMenu !== null && filterMenu.shown
    final readonly property bool filterActive: ExplorerPrefs.kindFilter !== "all"
        || ExplorerPrefs.modifiedFilter !== "any"
        || ExplorerPrefs.sizeFilter !== "any"
        || ExplorerPrefs.nameFilter !== ""
        || !ExplorerPrefs.showHiddenFiles
    final readonly property bool modalOpen: dialogs.anyShown
        || root.sharedMenuShown || root.displayMenuShown || root.filterMenuShown
        || root.sidebarModalOpen

    function extraToolbarRepeater(): Repeater {
        return pathBar.extraToolbarRepeater
    }

    function clearConfirmState(): void {
        root.confirmMode = ""
        root.confirmTrashIds = []
    }

    function clearCloudPending(): void {
        root.cloudPending = false
    }

    function reloadActiveTab(): void {
        if (root.activeTab !== null)
            root.activeTab.listing.reload()
    }

    function reloadVisiblePanes(): void {
        if (root.activeTab !== null && root.activeTab.listing !== null)
            root.activeTab.listing.reload()
        if (root.splitTab !== null && root.splitTab.listing !== null)
            root.splitTab.listing.reload()
    }

    function reloadAfterSpaceRemoval(): void {
        if (root.activeTab !== null && root.activeTab.listing !== null && root.folderActive)
            root.activeTab.listing.reload()
        if (root.splitTab !== null && root.splitTab.listing !== null && root.splitActive)
            root.splitTab.listing.reload()
        trashModel.refresh()
    }

    function openSelectedProperties(): void {
        const list = root.splitActive && root.splitFocused && root.splitList !== null
            ? root.splitList : fileList
        const path = list.currentPath()
        if (path !== "")
            root.openProperties(path)
    }

    function dismissTopMenu(): void {
        if (root.sharedMenuShown)
            root.sharedMenu.close()
        else if (root.displayMenuShown)
            root.displayMenu.close()
        else if (root.filterMenuShown)
            root.filterMenu.close()
        else if (root.sidebarModalOpen)
            root.narrowSidebarOpen = false
    }

    Timer {
        id: searchTimer
        interval: root.searchMode === "content" ? 350 : 180
        repeat: false
        onTriggered: root.runSearch()
    }

    // One silent feed check per launch, after the window has settled. Deployed
    // builds only: `Updater.supported` is false when running from `target/` or
    // from any layout without the deployed Qt runtime, and this startup check
    // never puts a network error in front of the user.
    Timer {
        id: updateCheck
        interval: 4000
        repeat: false
        running: root.firstWindow && Updater.supported && !Updater.checked
        onTriggered: Updater.check(false)
    }

    // `scripts/opt/pgo.mjs train` only. The harness sets
    // `DAE_PERF_TRAIN_QUIT_MS`, which `WindowController.trainingRun` reports;
    // a shipped launch leaves the timer stopped. The corpus prepared by
    // `scripts/opt/lib.mjs::prepareCorpus` covers a 6,000-entry unsorted
    // natural/CJK directory (`huge-natural/`), real PNGs (`media/`), a
    // project tree for previews/search (`workspace/`), and `bundle.zip`.
    // One full cycle is 28 * 900 ms = ~25.2 s, so a 45-60 s run covers ~2
    // realistic interaction passes.
    property int trainingStep: 0
    property string trainingViewMode: "list"
    property string trainingSortKey: "name"
    property string trainingSortOrder: "asc"
    property bool trainingInspectorVisible: false
    property string trainingCorpusRoot: ""
    property string trainingHugeDir: ""
    Timer {
        id: trainingDriver
        interval: 900
        repeat: true
        running: chrome.trainingRun() && root.firstWindow && root.folderActive
        onTriggered: {
            const tab = root.activeTab
            if (tab === null)
                return
            const step = root.trainingStep
            root.trainingStep = step + 1
            const corpusRoot = root.trainingCorpusRoot
            switch (step % 28) {
            case 0: {
                // Remember the preferences the run started from; the final
                // step restores them so a local training run does not rewrite
                // the user's own settings.
                if (step === 0) {
                    root.trainingViewMode = ExplorerPrefs.viewMode
                    root.trainingSortKey = ExplorerPrefs.sortKey
                    root.trainingSortOrder = ExplorerPrefs.sortOrder
                    root.trainingInspectorVisible = root.inspectorVisible
                    const startPath = tab.listing.path
                    root.trainingHugeDir = startPath
                    const normalized = startPath.replace(/\\/g, "/").replace(/\/+$/, "")
                    const slash = normalized.lastIndexOf("/")
                    root.trainingCorpusRoot = slash > 0 ? normalized.substring(0, slash) : ""
                }
                root.fileListScroll(0.35)
                break
            }
            case 1:
                root.fileListScroll(0.75)
                break
            case 2:
                root.fileListScroll(0)
                break
            case 3:
                tab.listing.setInstantFilter("IMG_1")
                break
            case 4:
                tab.listing.setInstantFilter("文档")
                break
            case 5:
                tab.listing.setInstantFilter("")
                break
            case 6:
                ExplorerPrefs.setString("sortKey", "size")
                ExplorerPrefs.setString("sortOrder", "desc")
                break
            case 7:
                ExplorerPrefs.setString("sortKey", "modified")
                ExplorerPrefs.setString("sortOrder", "desc")
                break
            case 8:
                ExplorerPrefs.setString("sortKey", "type")
                ExplorerPrefs.setString("sortOrder", "asc")
                break
            case 9:
                ExplorerPrefs.setString("sortKey", "name")
                ExplorerPrefs.setString("sortOrder", "desc")
                break
            case 10:
                ExplorerPrefs.setString("sortKey", "name")
                ExplorerPrefs.setString("sortOrder", "asc")
                break
            case 11:
                root.searchMode = "name"
                root.searchQuery = "IMG_42"
                root.runSearch()
                break
            case 12:
                root.fileListScroll(0.5)
                root.searchQuery = ""
                root.runSearch()
                break
            case 13:
                if (corpusRoot !== "")
                    root.navigate(corpusRoot + "/media")
                ExplorerPrefs.setString("viewMode", "grid")
                break
            case 14:
                root.fileListScroll(0.5)
                break
            case 15:
                if (corpusRoot !== "") {
                    root.inspectorVisible = true
                    inspector.showPaths([corpusRoot + "/media/photo_01.png"])
                }
                break
            case 16:
                root.fileListScroll(0.9)
                break
            case 17:
                ExplorerPrefs.setString("viewMode", "list")
                if (corpusRoot !== "") {
                    root.navigate(corpusRoot + "/workspace")
                    root.inspectorVisible = true
                    inspector.showPaths([corpusRoot + "/workspace/src/engine.rs"])
                }
                break
            case 18:
                if (corpusRoot !== "")
                    inspector.showPaths([corpusRoot + "/workspace/docs/architecture.md"])
                break
            case 19:
                if (corpusRoot !== "")
                    inspector.showPaths([corpusRoot + "/workspace/config/settings.json"])
                break
            case 20:
                root.searchMode = "name"
                root.searchQuery = "entry"
                root.runSearch()
                break
            case 21:
                root.searchMode = "content"
                root.searchQuery = "DirectoryListModel"
                root.runSearch()
                break
            case 22:
                root.searchMode = "name"
                root.searchQuery = ""
                root.runSearch()
                break
            case 23:
                ExplorerPrefs.setString("viewMode", "column")
                break
            case 24:
                ExplorerPrefs.setString("viewMode", "list")
                if (corpusRoot !== "")
                    root.navigate("archive:" + corpusRoot + "/bundle.zip!")
                break
            case 25:
                root.inspectorVisible = false
                inspector.showPaths([])
                if (root.trainingHugeDir !== "")
                    root.navigate(root.trainingHugeDir)
                break
            case 26:
                root.fileListScroll(0.6)
                break
            case 27:
                ExplorerPrefs.setString("viewMode", root.trainingViewMode)
                ExplorerPrefs.setString("sortKey", root.trainingSortKey)
                ExplorerPrefs.setString("sortOrder", root.trainingSortOrder)
                root.inspectorVisible = root.trainingInspectorVisible
                if (!root.trainingInspectorVisible)
                    inspector.showPaths([])
                break
            }
        }
    }

    onActiveIndexChanged: {
        root.resetSearchState()
        inspector.showPaths([])
        root.applyRemotePolicy()
        if (root.trashActive)
            trashModel.refresh()
        else if (root.overviewActive)
            // The landing page's recents change as folders are visited; an
            // already-open overview tab must re-read them when it comes back.
            overviewModelInstance.refresh()
        else if (root.settingsActive)
            Qt.callLater(settingsView.takeFocus)
    }

    onActiveChanged: {
        ShellState.noteActive(root.token, active)
        // Files may have been copied in Explorer while this window was in the
        // background; make the paste affordances follow the system clipboard.
        // Deferred to avoid re-entering Workspace while a COM/OLE call pumps
        // WM_ACTIVATE during startup.
        if (active)
            Qt.callLater(Workspace.refreshClipboard)
    }

    property bool backdropAppliedBeforeShow: false
    function applyBackdrop(): void {
        chrome.applyMaterial(Appearance.windowMaterial, Appearance.blurEnabled, root.dark)
    }

    onDarkChanged: {
        if (chrome && chrome.attached)
            root.applyBackdrop()
    }

    // A hidden window may not have its native view yet (and macOS needs the
    // window to exist before the effect view can be inserted), so apply once
    // more when the window first becomes visible. On Windows the initial
    // apply above already configured the attached HWND.
    onVisibleChanged: {
        if (visible && chrome && chrome.attached) {
            if (root.backdropAppliedBeforeShow) {
                root.backdropAppliedBeforeShow = false
                return
            }
            root.applyBackdrop()
        }
    }

    Connections {
        target: Appearance
        function onBlurEnabledChanged(): void {
            if (chrome && chrome.attached)
                root.applyBackdrop()
        }
        function onWindowMaterialChanged(): void {
            if (chrome && chrome.attached)
                root.applyBackdrop()
        }
        function onSystemTitlebarChanged(): void {
            if (root.isLinux && chrome && chrome.attached) {
                Qt.callLater(function () {
                    if (root && root.closingDisposed === false && root.visible
                            && chrome && chrome.attached)
                        chrome.applySystemTitlebar(root.useSystemTitlebar)
                })
            }
        }
    }

    WindowController {
        id: chrome
        token: root.objectName
    }

    // Mirror both progress surfaces onto the Windows taskbar: the transfer
    // queue uses Rust-aggregated byte-weighted totals, while other operations
    // use their shared Workspace counters.
    // QStringList exposes `.length` to QML; qmllint's type model does not.
    // qmllint disable missing-property
    readonly property int taskbarQueuedCount: Workspace.queuedTransfers.length
    // qmllint enable missing-property
    readonly property bool taskbarHasTransfers: Workspace.transferCount > 0
        || taskbarQueuedCount > 0
    readonly property bool taskbarTransfersPaused: taskbarHasTransfers
        && taskbarQueuedCount === 0
        && Workspace.transferRunningCount > 0
        && Workspace.transferRunningCount === Workspace.transferCount
        && Workspace.transferPausedCount === Workspace.transferRunningCount
    readonly property string taskbarState: {
        if (taskbarTransfersPaused)
            return "paused"
        if (taskbarHasTransfers)
            return Workspace.transferTotalBytes > 0
                || (Workspace.operationActive && Workspace.progressTotal > 0) ? "normal" : "indeterminate"
        if (!Workspace.operationActive)
            return "none"
        return Workspace.progressTotal > 0 ? "normal" : "indeterminate"
    }
    readonly property real taskbarFraction: {
        let fraction = 0
        if (Workspace.transferTotalBytes > 0) {
            fraction = Workspace.transferDoneBytes / Workspace.transferTotalBytes
        } else {
            fraction = Workspace.progressTotal > 0
                ? Workspace.progressDone / Workspace.progressTotal : 0
        }
        return Math.max(0, Math.min(1, fraction))
    }

    function syncTaskbarProgress(): void {
        if (chrome && chrome.attached)
            chrome.setTaskbarProgress(root.taskbarState, root.taskbarFraction)
    }

    onTaskbarStateChanged: root.syncTaskbarProgress()
    onTaskbarFractionChanged: root.syncTaskbarProgress()

    /// One bin per window. The bin itself is process-wide, but a window that
    /// tears a tab off refreshes its own snapshot rather than sharing rows
    /// across windows.
    TrashModel {
        id: trashModel
    }
    Timer {
        id: deferredStartupRefresh
        interval: 250
        repeat: false
        onTriggered: {
            if (!root.trashActive)
                trashModel.refresh()
            Workspace.refreshClipboard()
        }
    }
    /// The landing page is per-window so its git scan and refresh lifetime
    /// follow the window; the command palette reads the same instance.
    OverviewModel {
        id: overviewModelInstance
    }

    /// The landing page reads the hidden-section list; the model drops names
    /// it does not know, so a stale preference cannot blank the page.
    Connections {
        target: ExplorerPrefs

        function onHiddenHomeSectionsChanged(): void {
            overviewModelInstance.setHiddenSections(ExplorerPrefs.hiddenHomeSections)
        }
        function onToolbarLeadingChanged(): void {
            root.syncToolbarOrder()
        }
        function onToolbarTrailingChanged(): void {
            root.syncToolbarOrder()
        }
        function onToolbarExtrasChanged(): void {
            root.syncToolbarOrder()
        }
    }

    Component {
        id: tabComponent
        Tab {}
    }

    function createWindow(properties: var): var { return tabController.createWindow(properties) }

    function createTab(path: string): Tab { return tabController.createTab(path) }

    function insertTab(tab: Tab): void { tabController.insertTab(tab) }

    function focusActiveSurface(): void {
        if (root.folderActive)
            Qt.callLater(fileList.takeFocus)
        else if (root.overviewActive)
            Qt.callLater(overviewView.takeFocus)
        else if (root.settingsActive)
            Qt.callLater(settingsView.takeFocus)
    }

    function addTab(path: var): void { tabController.addTab(path) }

    function addTabHere(): void { tabController.addTabHere() }

    function addSurfaceTab(kind: string): void { tabController.addSurfaceTab(kind) }

    /// Handles an external `dae://` open (or a second launch with paths).
    ///
    /// The window is brought back first, together with every tab it already
    /// had. Each target then either restores an existing tab (in any window)
    /// or becomes a new tab here; it never replaces what the user was viewing.
    function receiveActivation(paths: var, reveals: var, newWindows: var): void {
        const hasTabs = (paths && paths.length > 0) || (reveals && reveals.length > 0)
        const hasNewWindows = newWindows && newWindows.length > 0
        if (hasTabs || !hasNewWindows) {
            if (!Shell.focusWindow(root.token)) {
                if (root.visibility === Window.Minimized)
                    root.showNormal()
                else if (!root.visible)
                    root.show()
                root.raise()
                root.requestActivate()
            }
        }

        if (paths) {
            for (let index = 0; index < paths.length; index += 1)
                root.openActivationPath(paths[index])
        }
        if (reveals) {
            for (let index = 0; index < reveals.length; index += 1)
                root.openRevealTarget(reveals[index])
        }
        if (hasNewWindows) {
            for (let index = 0; index < newWindows.length; index += 1) {
                const sibling = root.newWindowAt(newWindows[index])
                // Branch on result: qtbridge 0.4.1 requires non-null AOT return storage.
                if (sibling !== null && Shell.focusWindow(sibling.token)) {}
            }
        }
    }

    function openActivationPath(path: string): void {
        if (!path)
            return

        const existing = ShellState.findOpenTab(path)
        if (existing !== null) {
            const existingWindow = ShellState.windowFor(existing.token)
            if (existingWindow !== null) {
                existingWindow.activeIndex = existing.index
                if (Shell.focusWindow(existingWindow.token)) {}
                return
            }
        }

        root.addTab(path)
        Workspace.recordRecent(path, true, false)
    }

    /// A `dae reveal` target: show the directory with one entry selected, the
    /// way a shell's "show in folder" does. The tab rules are the open ones —
    /// restore a tab that already shows the directory, in any window, else add
    /// one here — and the selection waits for the row to stream in. A target
    /// from `FileManager1.ShowItemProperties` also opens the inspector.
    function openRevealTarget(entry: var): void {
        if (!entry || !entry.directory)
            return

        const existing = ShellState.findOpenTab(entry.directory)
        if (existing !== null) {
            const existingWindow = ShellState.windowFor(existing.token)
            if (existingWindow !== null) {
                existingWindow.activeIndex = existing.index
                existingWindow.revealSelection(entry.select)
                if (entry.properties)
                    existingWindow.openInspectorFor(entry.select)
                if (Shell.focusWindow(existingWindow.token)) {}
                return
            }
        }

        root.addTab(entry.directory)
        root.revealSelection(entry.select)
        if (entry.properties)
            root.openInspectorFor(entry.select)
        Workspace.recordRecent(entry.directory, true, false)
    }

    /// Shows the inspector for a path that the activation pipeline named
    /// before its row necessarily arrived. `Inspector.showPaths` reads the
    /// path itself, so the selection does not have to resolve first.
    function openInspectorFor(path: string): void {
        if (!path)
            return
        root.inspectorVisible = true
        inspector.showPaths([path])
    }

    function revealSelection(select: string): void {
        if (select)
            fileList.focusPath(select)
    }

    /// Pulls what the native side buffered. `focusAlways` is for the signal:
    /// a second launch with no openable argument still raises the window.
    function consumePendingActivation(focusAlways: bool): void {
        if (ShellState.activationTarget() !== root)
            return
        const paths = Activation.takePending()
        let reveals = []
        try {
            reveals = JSON.parse(Activation.takePendingReveals())
        } catch (error) {
            reveals = []
        }
        if (!Array.isArray(reveals))
            reveals = []
        const newWindows = Activation.takePendingNewWindows()
        if (paths.length > 0 || reveals.length > 0 || newWindows.length > 0 || focusAlways)
            root.receiveActivation(paths, reveals, newWindows)
    }

    /// Shows the next waiting XDG portal FileChooser request (Linux only; the
    /// Rust singleton returns an empty string elsewhere) in this window's
    /// picker. The D-Bus call stays open until `FileChooser.respond` or
    /// `FileChooser.cancel` answers it.
    function clearPortalParent(): void {
        if (root.portalParentWindow === "")
            return
        root.portalParentWindow = ""
        Shell.clearExternalParent(root.token)
    }

    function servePortalRequest(): void {
        if (!root.activationReady || ShellState.activationTarget() !== root)
            return
        if (root.portalPickerId !== "" || dialogs.filePickerShown)
            return
        const raw = FileChooser.takeRequest()
        if (!raw)
            return
        let request = null
        try {
            request = JSON.parse(raw)
        } catch (error) {
            return
        }
        if (!request || typeof request.id !== "string" || request.id === "")
            return
        const id = request.id
        const mode = request.mode === "save" || request.mode === "folder"
            ? request.mode : "open"
        root.portalPickerId = id
        root.portalPickerAccepted = false
        root.portalParentWindow = String(request.parentWindow || "")
        if (!Shell.focusWindow(root.token)) {
            if (root.visibility === Window.Minimized)
                root.showNormal()
            else if (!root.visible)
                root.show()
            root.raise()
            root.requestActivate()
        }
        if (root.portalParentWindow !== ""
                && Shell.setExternalParent(root.token, root.portalParentWindow)) {}
        dialogs.pick({
            title: String(request.title || ""),
            mode: mode,
            multiple: request.multiple === true,
            nameFilters: Array.isArray(request.nameFilters) ? request.nameFilters : [],
            startFolder: String(request.currentFolder || ""),
            fileName: String(request.currentName || ""),
            filterIndex: typeof request.filterIndex === "number" ? request.filterIndex : 0,
            acceptLabel: String(request.acceptLabel || ""),
            choices: Array.isArray(request.choices) ? request.choices : []
        }, function (result, choices) {
            root.portalPickerAccepted = true
            let paths = []
            if (Array.isArray(result))
                paths = result.map(function (value) { return String(value) })
            else if (typeof result === "string" && result !== "")
                paths = [String(result)]
            FileChooser.respond(id, JSON.stringify({
                paths: paths,
                choices: Array.isArray(choices) ? choices : []
            }))
        })
    }

    /// The file picker closed: either an in-window pick or a portal request.
    /// `FilePicker.finish()` emits `closed` before running its accept
    /// callback, so the portal decision waits one event-loop turn; by then an
    /// accepted request has called `FileChooser.respond`.
    function onFilePickerClosed(): void {
        root.modalClosed()
        Qt.callLater(function () {
            if (root.portalPickerId !== "") {
                const id = root.portalPickerId
                root.portalPickerId = ""
                if (!root.portalPickerAccepted)
                    FileChooser.cancel(id)
                root.portalPickerAccepted = false
                root.clearPortalParent()
            }
            root.servePortalRequest()
        })
    }

    function tabState(tab: var): var { return tabController.tabState(tab) }

    function historyEntryFor(path: string): var { return tabController.historyEntryFor(path) }

    function restoreTabState(tab: var, state: var): void { tabController.restoreTabState(tab, state) }

    function rememberClosed(tab: var): void { tabController.rememberClosed(tab) }

    function reopenClosedTab(): void { tabController.reopenClosedTab() }

    function duplicateTab(index: int): void { tabController.duplicateTab(index) }

    function toggleTabPin(index: int): void { tabController.toggleTabPin(index) }

    function toggleTabLock(index: int): void { tabController.toggleTabLock(index) }

    function closeOtherTabs(index: int): void { tabController.closeOtherTabs(index) }

    function closeTabsBeside(index: int, direction: int): void { tabController.closeTabsBeside(index, direction) }

    function showTabSwitcherMenu(x: real, y: real): void { tabController.showTabSwitcherMenu(x, y) }

    function showTabMenu(index: int, x: real, y: real): void { tabController.showTabMenu(index, x, y) }

    function showTabStripMenu(x: real, y: real): void { tabController.showTabStripMenu(x, y) }

    function sessionRecord(): var { return tabController.sessionRecord() }

    function restoreSessionWindows(): bool { return tabController.restoreSessionWindows() }

    function closeTab(index: int): void { tabController.closeTab(index) }

    function moveTab(from: int, to: int): void { tabController.moveTab(from, to) }

    function tabLabelOf(tab: Tab): string { return tabController.tabLabelOf(tab) }

    function cycleTab(delta: int): void { tabController.cycleTab(delta) }

    function adoptTab(tab: Tab, localX: real, slot: var): void { tabController.adoptTab(tab, localX, slot) }

    function detachTab(index: int, globalX: real, globalY: real): void { tabController.detachTab(index, globalX, globalY) }

    function dropTabOnWindow(index: int, token: string, targetLocalX: real, slot: var): void { tabController.dropTabOnWindow(index, token, targetLocalX, slot) }

    function newWindowAt(path: string): var { return tabController.newWindowAt(path) }

    function isRemotePath(path: string): bool {
        // `archive:` has no `//` of its own, so it gets its own test: the
        // container is local, but the view inside is read-only and rides the
        // remote gating.
        return /^(smb|sftp|ftp|ftps|webdav|webdavs|cloud|s3):\/\//i.test(path || "")
            || /^archive:/i.test(path || "")
    }

    /// Local-only surfaces are switched off when the active tab moves to a
    /// network backend. An already running terminal is hidden, not killed:
    /// hiding was never closing, and it keeps its local working directory.
    /// Name search stays enabled on remote and archive views.
    function applyRemotePolicy(): void {
        if (!root.remoteLocation)
            return
        root.terminalActive = false
        if (root.searchMode === "content")
            root.searchMode = "name"
        if (root.searchScope === "all" || root.searchScope === "volumes")
            root.searchScope = "subfolders"
    }

    function syncOppositePane(prevPath: string, nextPath: string, targetTab: var): void { tabController.syncOppositePane(prevPath, nextPath, targetTab) }

    function syncCompareToModels(): void { tabController.syncCompareToModels() }

    function refreshCompareIfActive(force: bool): void { tabController.refreshCompareIfActive(force) }

    function toggleCompareDirectories(): void { tabController.toggleCompareDirectories() }

    function swapSplitPanes(): void { tabController.swapSplitPanes() }

    function navigate(path: string): void {
        if (root.activeTab === null || !path || path.length === 0)
            return
        const prevPath = root.activePath
        root.resetSearchState()
        inspector.showPaths([])
        root.activeTab.navigate(path)
        root.applyRemotePolicy()
        Workspace.recordRecent(path, true, false)
        root.syncOppositePane(prevPath, path, root.splitTab)
        root.refreshCompareIfActive(false)
        Qt.callLater(fileList.takeFocus)
    }

    /// Opens the path editor seeded with the current path and selected, so
    /// typing overtypes it and Enter replaces the whole thing. Shared by the
    /// bar's own click target and the path-jump shortcut.
    function beginPathEditing(): void {
        if (!root.folderActive || root.activeTab === null)
            return
        // Search and editing are states of the same frame (§7.2), so opening
        // the editor ends a live query instead of stacking two modes.
        if (root.searchOpen) {
            root.searchOpen = false
            if (root.searchQuery !== "")
                root.acceptSearchText("")
        }
        // §11.4: each pane owns its path bar, so the editor opens in the pane
        // the keyboard is in. Search stays with the primary pane, which is the
        // one that owns the query.
        if (root.splitActive && root.splitFocused && root.splitTab !== null) {
            root.splitPathEditing = true
            Qt.callLater(function () {
                if (root.splitLocator !== null)
                    root.splitLocator.focusAddress()
            })
            return
        }
        root.pathEditing = true
        // The field is only visible once `pathEditing` is on, and a hidden item
        // cannot take focus: wait for the state to settle before focusing.
        Qt.callLater(pathBar.locator.focusAddress)
    }

    function navigateSplit(path: string): void { tabController.navigateSplit(path) }

    function goUpSplit(): void { tabController.goUpSplit() }

    function ensureSplitTab(): void { tabController.ensureSplitTab() }

    function splitAddTab(): void { tabController.splitAddTab() }

    function splitSelectTab(index: int): void { tabController.splitSelectTab(index) }

    function splitCloseTab(index: int): void { tabController.splitCloseTab(index) }

    function closeSplitView(): void { tabController.closeSplitView() }

    function applySplitPreference(): void { tabController.applySplitPreference() }

    function navigatePane(tab: Tab, path: string): void { tabController.navigatePane(tab, path) }

    function transferToOtherPane(mode: string): void { tabController.transferToOtherPane(mode) }

    Connections {
        target: ExplorerPrefs
        function onSplitEnabledChanged(): void {
            root.applySplitPreference()
        }
    }

    function openTrash(): void { tabController.openTrash() }

    function openOverview(): void { tabController.openOverview() }

    function openSettingsTab(page) { return tabController.openSettingsTab(page) }

    function trashTargetIds(): list<string> { return actionRouter.trashTargetIds() }

    function restoreTrash(ids: list<string>): void { actionRouter.restoreTrash(ids) }

    function requestTrashPurge(ids: list<string>): void { actionRouter.requestTrashPurge(ids) }

    function requestRemoteDelete(paths: list<string>): void { actionRouter.requestRemoteDelete(paths) }

    function requestTrash(paths: list<string>): void { actionRouter.requestTrash(paths) }

    function requestPermanentDelete(paths: list<string>): void { actionRouter.requestPermanentDelete(paths) }

    function requestEmptyTrash(): void { actionRouter.requestEmptyTrash() }

    function acceptConfirm(): void { actionRouter.acceptConfirm() }

    function resetSearchState(): void { searchController.resetSearchState() }

    function openSearch(): void { searchController.openSearch() }

    function closeSearch(): void { searchController.closeSearch() }

    // ── Toolbar model ─────────────────────────────────────────────────────
    // The bar is data, not a fixed row: `toolbarLeadingItems` and
    // `toolbarTrailingItems` name the components the path bar instantiates.
    // A stored order is free text (settings.toml is hand-editable), so it is
    // reconciled against the ids this build knows before use: unknown ids are
    // dropped and missing ones appended, which is also how a new action
    // appears for someone with an old preference file.

    /// Reconciles a stored comma list against `defaults`.
    function toolbarIds(value: string, defaults: list<string>): list<string> {
        const result = []
        const parts = String(value || "").split(",")
        for (let index = 0; index < parts.length; index += 1) {
            const id = parts[index].trim()
            if (id !== "" && defaults.indexOf(id) >= 0 && result.indexOf(id) < 0)
                result.push(id)
        }
        for (let index = 0; index < defaults.length; index += 1) {
            if (result.indexOf(defaults[index]) < 0)
                result.push(defaults[index])
        }
        return result
    }

    function syncToolbarOrder(): void {
        const leading = root.toolbarIds(ExplorerPrefs.toolbarLeading,
                                        ["back", "forward", "up", "refresh"])
        const trailing = root.toolbarIds(ExplorerPrefs.toolbarTrailing,
                                         ["search", "trash", "view", "more"])
        const knownExtras = ["newFolder", "split", "terminal", "copyPath", "hidden"]
        const extras = []
        const rawExtras = String(ExplorerPrefs.toolbarExtras || "").split(",")
        for (let index = 0; index < rawExtras.length; index += 1) {
            const id = rawExtras[index].trim()
            if (id !== "" && knownExtras.indexOf(id) >= 0 && extras.indexOf(id) < 0)
                extras.push(id)
        }
        if (leading.join(",") !== root.toolbarLeadingItems.join(","))
            root.toolbarLeadingItems = leading
        if (trailing.join(",") !== root.toolbarTrailingItems.join(","))
            root.toolbarTrailingItems = trailing
        if (extras.join(",") !== root.toolbarExtraItems.join(","))
            root.toolbarExtraItems = extras
    }

    /// The loaded delegate for `id`, or null when the action is not on the
    /// bar. Menus opened from a shortcut anchor to this instead of an id that
    /// only exists while the component is instantiated.
    function toolbarItem(id: string): Item {
        const groups = [
            { model: root.toolbarLeadingItems, repeater: pathBar.leadingToolbarRepeater },
            { model: root.toolbarTrailingItems, repeater: pathBar.trailingToolbarRepeater }
        ]
        for (let group = 0; group < groups.length; group += 1) {
            const index = groups[group].model.indexOf(id)
            if (index >= 0) {
                const item = groups[group].repeater.itemAt(index)
                if (item)
                    return item
            }
        }
        return null
    }

    /// Moves one action inside its group and persists the new order. `to` is
    /// the insertion point in the list as it looked before the move, so a
    /// rightward move needs the index shifted back after the removal.
    function moveToolbarItem(group: string, from: int, to: int): void {
        const current = (group === "leading"
                         ? root.toolbarLeadingItems
                         : root.toolbarTrailingItems).slice()
        if (from < 0 || from >= current.length)
            return
        const target = Math.max(0, Math.min(to, current.length))
        if (target === from || target === from + 1)
            return
        const moved = current.splice(from, 1)[0]
        current.splice(target > from ? target - 1 : target, 0, moved)
        if (group === "leading") {
            root.toolbarLeadingItems = current
            ExplorerPrefs.setString("toolbarLeading", current.join(","))
        } else {
            root.toolbarTrailingItems = current
            ExplorerPrefs.setString("toolbarTrailing", current.join(","))
        }
    }

    /// The index a drag that ends at `sceneX` should insert into: one past
    /// every item whose centre is left of the pointer.
    function toolbarDropIndex(group: string, sceneX: real): int {
        const repeater = group === "leading" ? pathBar.leadingToolbarRepeater : pathBar.trailingToolbarRepeater
        let index = 0
        for (let item = 0; item < repeater.count; item += 1) {
            const delegate = repeater.itemAt(item)
            if (delegate && sceneX > delegate.mapToItem(null, delegate.width / 2, 0).x)
                index = item + 1
        }
        return index
    }

    function finishToolbarDrag(group: string, from: int, sceneX: real): void {
        root.moveToolbarItem(group, from, root.toolbarDropIndex(group, sceneX))
    }

    function ensureSharedMenu(kind: string): Menu {
        const prevKind = root.activeMenuKind
        if (prevKind === "context" && kind !== "context")
            root.expandedCrumbPath = ""
        root.activeMenuKind = kind
        const target = sharedMenuSurface.instantiate() as Menu
        if (prevKind !== kind)
            target.dismissedFromOutsideAt = 0
        return target
    }

    function openSharedMenuAt(kind: string, x: real, y: real, items: var,
                              quickItems: var, compact: bool): void {
        root.ensureSharedMenu(kind).openAt(x, y, items, quickItems, compact)
    }

    function openSharedMenuAtRect(kind: string, x: real, y: real, w: real, h: real,
                                  gap: real, rightAlign: bool, items: var,
                                  quickItems: var, compact: bool): void {
        root.ensureSharedMenu(kind).openAtRect(x, y, w, h, gap, rightAlign,
                                               items, quickItems, compact)
    }

    function openSharedMenuAbove(kind: string, x: real, y: real, items: var): void {
        const target = root.ensureSharedMenu(kind)
        target.compact = false
        target.actions = items || []
        target.openAbove(x, y)
    }

    function openSharedMenuAboveRect(kind: string, x: real, y: real, w: real, h: real,
                                     gap: real, rightAlign: bool, items: var): void {
        root.ensureSharedMenu(kind).openAtAboveRect(x, y, w, h, gap, rightAlign,
                                                    items, [], false)
    }

    function reopenContextMenu(items: var, quickItems: var): void {
        const target = root.ensureSharedMenu("context")
        target.openAt(target.openX, target.openY, items, quickItems, false)
    }

    function dispatchSharedMenuAction(id: string): void {
        const kind = root.activeMenuKind
        if (kind === "more") {
            root.runMoreAction(id)
        } else if (kind === "tags") {
            if (id.indexOf("tag:") === 0 && id !== "tag:none")
                root.searchTag(id.substring(4))
        } else if (kind === "searchHistory") {
            root.runHistoryEntry(id)
        } else if (kind === "new") {
            if (id === "newTab")
                root.addTabHere()
            else if (id === "connectNetwork")
                dialogs.openConnect()
            else
                root.runMenuAction(id)
        } else if (kind === "searchType") {
            root.setSearchType(id)
        } else if (kind === "context") {
            root.runMenuAction(id)
            root.modalClosed()
        }
    }

    // The three menus the toolbar owns. They anchor to the live delegate so a
    // reordered or missing action cannot make a shortcut point at nothing.
    function openDisplayMenu(): void {
        const anchor = root.toolbarItem("view")
        if (anchor === null)
            return
        const point = anchor.mapToItem(null, 0, 0)
        const target = displayMenuSurface.instantiate() as DisplayMenu
        target.openBelowRect(point.x, point.y, anchor.width, anchor.height, 4, true)
    }

    function openFiltersMenu(): void {
        const anchor = root.toolbarItem("more")
        if (anchor === null)
            return
        const point = anchor.mapToItem(null, 0, 0)
        const target = filterMenuSurface.instantiate() as FilterMenu
        target.openBelowRect(point.x, point.y, anchor.width, anchor.height, 4, true)
    }

    function openFilterMenuAbove(x: real, y: real): void {
        const target = filterMenuSurface.instantiate() as FilterMenu
        target.openAbove(x, y)
    }

    function openFilterMenuAboveRect(x: real, y: real, w: real, h: real): void {
        const target = filterMenuSurface.instantiate() as FilterMenu
        target.openAboveRect(x, y, w, h, 6, false)
    }

    function openFilterMenuBelowRect(x: real, y: real, w: real, h: real): void {
        const target = filterMenuSurface.instantiate() as FilterMenu
        target.openBelowRect(x, y, w, h, 4, false)
    }

    function openMoreMenu(): void {
        const anchor = root.toolbarItem("more")
        if (anchor === null)
            return
        const point = anchor.mapToItem(null, 0, 0)
        root.openSharedMenuAtRect("more", point.x, point.y, anchor.width, anchor.height,
                                  4, true, root.moreMenuItems(), [], false)
    }

    function setSearchText(value: string): void { searchController.setSearchText(value) }

    function focusSearchField(): void { searchController.focusSearchField() }

    /// `Image.source` wants a URL, and the stored preference is a native path
    /// from a file dialog. Windows drive paths need the third slash; a POSIX
    /// path already supplies it.
    function backgroundImageSource(path: string): string {
        if (path === "")
            return ""
        const normalized = String(path).replace(/\\/g, "/")
        if (normalized.startsWith("file:"))
            return normalized
        if (/^[A-Za-z]:\//.test(normalized))
            return "file:///" + normalized
        if (normalized.startsWith("//"))
            return "file:" + normalized
        return "file://" + (normalized.startsWith("/") ? "" : "/") + normalized
    }

    /// Says what an operation did and, when it went on the undo stack, offers
    /// to take it back. The verb is offered for anything the stack recorded;
    /// the alternative — trusting `Workspace.canUndo` at this instant — reads
    /// the flag before the backend's own event has landed and would show the
    /// button only after a visible pop.
    function announceUndoable(message: string): void {
        toast.show(message, false, true)
    }

    /// §10.5: the clipboard chip is the one control that can drop what a menu
    /// put there. It clears the in-app clipboard, which is the one dae pastes
    /// from; the system clipboard belongs to the OS and is left alone.
    function clearClipboard(): void {
        Workspace.clearClipboard()
        toast.show(qsTr("已清空剪贴板"), false)
    }

    function acceptSearchText(value: string): void { searchController.acceptSearchText(value) }

    function scheduleSearch(): void { searchController.scheduleSearch() }

    function setSearchMode(mode: string): void { searchController.setSearchMode(mode) }

    function setSearchType(id: string): void { searchController.setSearchType(id) }

    function searchTypeMenuItems(): var { return searchController.searchTypeMenuItems() }

    function searchHistoryItems(): var { return searchController.searchHistoryItems() }

    function runHistoryEntry(id: string): void { searchController.runHistoryEntry(id) }

    function searchTag(name: string): void { searchController.searchTag(name) }

    function openTagsMenu(anchor: Item): void { searchController.openTagsMenu(anchor) }

    function requestSaveSearch(): void { searchController.requestSaveSearch() }

    function applySavedSearch(id: string): void { searchController.applySavedSearch(id) }

    /// Tells the preferences which directory's layout is on screen. Writing
    /// the property is what makes a per-directory layout restore (and what a
    /// change in that directory is saved against); with layouts synchronised
    /// it is a no-op.
    /// Pushes a tag write to every listing showing one of the paths, and to
    /// the split pane's model when it is a different one.
    /// The palette toggles a column by id; the preference owns the list.
    function toggleColumn(id: string): void {
        const configured = (ExplorerPrefs.columns || "").split(",").filter(function (value) {
            return value.length > 0
        })
        const index = configured.indexOf(id)
        if (index >= 0)
            configured.splice(index, 1)
        else
            configured.push(id)
        ExplorerPrefs.setString("columns", configured.join(","))
    }

    /// A filter changed while a name search is live: the buckets are part of
    /// the query, so the results have to follow without retyping.
    Connections {
        target: ExplorerPrefs
        function onKindFilterChanged(): void {
            if (root.searchActive && root.searchMode === "name")
                searchTimer.restart()
        }
        function onModifiedFilterChanged(): void {
            if (root.searchActive && root.searchMode === "name")
                searchTimer.restart()
        }
        function onSizeFilterChanged(): void {
            if (root.searchActive && root.searchMode === "name")
                searchTimer.restart()
        }
    }

    function syncTagsToLists(paths: var): void {
        if (root.activeTab !== null)
            root.activeTab.listing.refreshTags(paths)
        if (root.splitActive && root.splitTab !== null)
            root.splitTab.listing.refreshTags(paths)
    }

    function syncTagDefinitions(): void {
        if (root.activeTab !== null)
            root.activeTab.listing.refreshTagDefinitions()
        if (root.splitActive && root.splitTab !== null)
            root.splitTab.listing.refreshTagDefinitions()
    }

    function syncLayoutForActiveTab(): void {
        const tab = root.activeTab
        if (tab === null || !tab.folder || tab.listing.path === "")
            return
        ExplorerPrefs.setString("currentPath", tab.listing.path)
    }

    /// First visit to a directory with no stored layout: let the contents pick
    /// one. The mode is a suggestion the user can override with one menu
    /// click, which is why the rule stays this simple.
    function applyAdaptiveForActiveTab(): void {
        if (!ExplorerPrefs.adaptiveLayout || ExplorerPrefs.syncLayout)
            return
        const tab = root.activeTab
        if (tab === null || !tab.folder || tab.listing.remote || !tab.listing.finished)
            return
        const path = tab.listing.path
        if (path === "")
            return
        const depth = path.split(/[\\/]/).filter(function (part) {
            return part.length > 0
        }).length
        ExplorerPrefs.applyAdaptiveView(path, tab.listing.images, tab.listing.files, depth)
    }

    Connections {
        target: root.activeTab
        enabled: root.activeTab !== null
        function onListingChanged(): void {
            root.syncLayoutForActiveTab()
        }
    }

    Connections {
        target: root.activeTab !== null ? root.activeTab.listing : null
        enabled: root.activeTab !== null
        function onPathChanged(): void {
            root.syncLayoutForActiveTab()
        }
        function onFinishedChanged(): void {
            root.applyAdaptiveForActiveTab()
        }
    }

    function startContentSearch(value: string): void { searchController.startContentSearch(value) }

    function runSearch(): void { searchController.runSearch() }

    /// Training driver only (see `trainingDriver`): the listing owns the
    /// scroll offset, so the request goes through FileList rather than a view
    /// id that only exists in one mode.
    function fileListScroll(fraction: real): void {
        if (!root.folderActive || root.activeTab === null)
            return
        fileList.scrollToFraction(fraction)
    }

    function acceptPreview(path: string, isDir: bool): void {
        if (isDir)
            root.navigate(path)
        else if (root.enterArchivePath(path))
            return
        else if (root.isRemotePath(path))
            root.acceptRemotePreview(path)
        else
            Workspace.openPath(path)
    }

    /// A local browsable archive enters the archive view instead of launching
    /// the container. Everything else answers false so the caller keeps its own
    /// behavior.
    function enterArchivePath(path: string): bool {
        if (root.isRemotePath(path) || !Workspace.isBrowsableArchive(path))
            return false
        root.navigate("archive:" + path + "!")
        return true
    }

    /// Enter on a remote file cannot reach a local handler. Show the preview
    /// (the one operation that works over the VFS) and say what to do instead
    /// of letting the open call fail.
    function acceptRemotePreview(path: string): void {
        root.inspectorVisible = true
        inspector.showPaths([path])
        toast.show(qsTr("远程文件可预览；用本地应用打开前请先复制到本地"), false)
    }

    function openConnectDialog(): void {
        if (root.modalOpen)
            return
        dialogs.openConnect()
    }

    function openCloudDialog(): void {
        if (root.modalOpen)
            return
        dialogs.openCloud()
    }

    function startConnectionTest(protocol: string, host: string, port: int, username: string, password: string,
                                 identityFile: string, region: string, bucket: string, useTls: bool, pathStyle: bool,
                                 previousId: string, keepExistingPassword: bool): void {
        dialogs.setConnectTesting(true)
        Workspace.testConnection(
            protocol, host, port, username, password,
            identityFile || "", region || "", bucket || "",
            useTls !== false, pathStyle !== false,
            previousId || "", keepExistingPassword === true)
    }

    function startConnectionSave(protocol: string, host: string, port: int, username: string, password: string, remember: bool,
                                 identityFile: string, region: string, bucket: string, useTls: bool, pathStyle: bool,
                                 previousId: string, keepExistingPassword: bool): void {
        dialogs.setConnectSaving(true)
        Workspace.saveConnection(
            protocol, host, port, username, password, remember,
            identityFile || "", region || "", bucket || "",
            useTls !== false, pathStyle !== false,
            previousId || "", keepExistingPassword === true)
    }

    function browseRcloneConfig(): void {
        if (Qt.platform.os === "linux") {
            dialogs.pick({
                mode: "open",
                title: qsTr("选择 rclone.conf 配置文件"),
                startDir: Workspace.homePath(),
                onAccepted: function (paths) {
                    if (paths && paths.length > 0)
                        dialogs.loadConnectRcloneRemotes(String(paths[0]))
                }
            })
        } else {
            rcloneConfigFileDialog.open()
        }
    }

    function openEditConnectionDialog(id: string): void {
        if (root.modalOpen || id === "")
            return
        const raw = Workspace.connectionDetailsJson(id)
        if (raw === "")
            return
        try {
            const details = JSON.parse(raw)
            dialogs.openConnectEdit(details)
        } catch (error) {
        }
    }

    function browseSshIdentityFile(currentPath: string): void {
        if (Qt.platform.os === "linux") {
            dialogs.pick({
                mode: "open",
                title: qsTr("选择 SSH 私钥文件"),
                startFolder: currentPath !== "" ? root.parentOf(currentPath) : "~/.ssh",
                showHidden: true
            }, function (path) {
                if (path !== "")
                    dialogs.setConnectIdentityFile(path)
            })
            return
        }
        sshKeyFileDialog.open()
    }

    function startCloudAuthorize(provider: string, clientId: string, clientSecret: string): void {
        root.cloudPending = true
        dialogs.setCloudAuthorizing(true)
        Workspace.authorizeCloudAccount(provider, clientId, clientSecret)
    }

    function parentOf(path: string): string {
        if (!path)
            return ""
        // Inside an archive: the inner path climbs first, and the archive
        // root climbs out to the folder that holds the archive.
        const archive = /^archive:(.*)$/i.exec(path)
        if (archive !== null) {
            const bang = path.indexOf("!")
            const inner = path.substring(bang + 1).replace(/^\/+|\/+$/g, "")
            if (inner !== "") {
                const cut = inner.lastIndexOf("/")
                return path.substring(0, bang) + "!" + (cut > 0 ? "/" + inner.substring(0, cut) : "")
            }
            return root.parentOf(archive[1])
        }
        let trimmed = path
        while (trimmed.length > 1
               && (trimmed.endsWith("/") || trimmed.endsWith("\\")))
            trimmed = trimmed.substring(0, trimmed.length - 1)
        // `smb://host:445`, `sftp://host:22` and `cloud://provider:email` are
        // roots. Without this guard the next cut would produce `smb:/`.
        if (/^[a-z][a-z0-9+.-]*:\/\/[^/]+$/i.test(trimmed))
            return ""
        const cut = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf("\\"))
        if (cut < 0)
            return ""
        let parent = trimmed.substring(0, cut)
        if (parent.length === 2 && parent.charAt(1) === ":")
            parent += "\\"
        return parent
    }

    function goUp(): void {
        if (root.trashActive)
            return
        const parent = root.parentOf(root.activePath)
        if (parent !== "")
            root.navigate(parent)
    }

    /// A history move is not a new place, so it does not feed the recents list
    /// the way `navigate` does; everything else around it is the same teardown.
    function goBack(): void {
        if (root.activeTab === null || !root.activeTab.canGoBack)
            return
        root.pathEditing = false
        root.resetSearchState()
        inspector.showPaths([])
        root.activeTab.goBack()
        root.applyRemotePolicy()
        Qt.callLater(fileList.takeFocus)
    }

    function goForward(): void {
        if (root.activeTab === null || !root.activeTab.canGoForward)
            return
        root.pathEditing = false
        root.resetSearchState()
        inspector.showPaths([])
        root.activeTab.goForward()
        root.applyRemotePolicy()
        Qt.callLater(fileList.takeFocus)
    }

    function disposeTabs(): void { tabController.disposeTabs() }

    function currentSelection(): list<string> {
        const list = root.contextList !== null ? root.contextList : fileList
        const paths = list.selectedPathList()
        if (paths.length > 0)
            return paths
        const path = root.contextPath !== "" ? root.contextPath : list.currentPath()
        return path !== "" ? [path] : []
    }


    /// The selection a window-level shortcut acts on. Deliberately not
    /// `currentSelection()`: that one may still point at the row whose context
    /// menu was open, and a shortcut must never act on a stale menu target.
    function shortcutSelection(): list<string> {
        const list = root.splitActive && root.splitFocused && root.splitList !== null
            ? root.splitList : fileList
        return list.selectedPathList()
    }

    function shortcutPath(): string {
        const paths = root.shortcutSelection()
        return paths.length > 0 ? paths[0] : root.activePath
    }

    function shortcutDirectory(): string {
        if (root.activeTab !== null && root.activeTab.listing !== null)
            return root.activeTab.listing.path
        return root.activePath
    }

    /// List → grid → columns, the same order the view menu shows them in.
    function cycleViewMode(): void {
        const order = ["list", "grid", "column"]
        const next = (order.indexOf(ExplorerPrefs.viewMode) + 1) % order.length
        ExplorerPrefs.setString("viewMode", order[next])
    }

    function toggleSizeUnits(): void {
        ExplorerPrefs.setString("sizeUnits",
                                ExplorerPrefs.sizeUnits === "binary" ? "decimal" : "binary")
    }

    function contextDirectory(): string {
        // The menu can belong to a split pane or a deeper Miller column. Ask
        // that view for its active directory instead of assuming the tab's
        // root listing, which would create files in the wrong column.
        if (root.contextList !== null) {
            const paths = root.contextList.selectedPathList()
            const directory = root.contextList.actionDirectory(paths)
            if (directory !== "")
                return directory
        }
        return root.contextTab !== null ? root.contextTab.listing.path : root.activePath
    }

    /// Hands the current selection to the platform's share sheet. The window
    /// handle comes from the native controller because QML's `Window` has no
    /// `winId`; a failure is reported instead of silently doing nothing.
    function shareSelection(): void {
        const paths = root.currentSelection()
        if (paths.length === 0)
            return
        if (!Workspace.sharePaths(paths, chrome.nativeHandle()))
            toast.show(qsTr("无法打开系统共享面板"), true)
    }

    /// `rar`/`iso` are readable only when an external tool is installed; the
    /// list comes from the shell so the row disappears rather than failing.
    readonly property var externalArchiveFormats: {
        let formats = []
        try {
            formats = JSON.parse(Workspace.externalArchiveFormats)
        } catch (error) {
            formats = []
        }
        return formats
    }

    function isImageFilePath(path: string): bool {
        return /\.(png|jpe?g|webp|gif|bmp|tiff?|ico|avif|heic|heif)$/i.test(path)
    }

    function selectionAllImages(paths: var): bool {
        if (!paths || paths.length === 0)
            return false
        for (let i = 0; i < paths.length; i += 1) {
            if (root.isRemotePath(paths[i]) || !root.isImageFilePath(paths[i]))
                return false
        }
        return true
    }

    function tryCompareOpen(path: string): bool {
        if (!CompareBridge.active)
            return false
        const raw = CompareBridge.counterpartPairJson(path)
        if (!raw)
            return false
        try {
            const pair = JSON.parse(raw)
            if (pair && pair.leftPath && pair.rightPath) {
                dialogs.openDiff(pair.leftPath, pair.rightPath)
                return true
            }
        } catch (err) {
        }
        return false
    }

    function openCompareFiles(paths: var): void {
        const list = (paths && paths.length > 0) ? paths : root.currentSelection()
        if (list.length === 2) {
            dialogs.openDiff(list[0], list[1])
            return
        }
        if (list.length === 1 && CompareBridge.active) {
            if (root.tryCompareOpen(list[0]))
                return
        }
        toast.show(qsTr("请选中两个文件或在目录对比中双击差异文件"), false)
    }

    function isArchivePath(path: string): bool {
        const builtin = /\.(zip|tar|tar\.gz|tgz|tar\.zst|tzst|zst|tar\.xz|txz|tar\.bz2|tbz2|tbz|7z)(\.0*1)?$/i.test(path)
        if (builtin)
            return true
        for (let index = 0; index < root.externalArchiveFormats.length; index += 1) {
            const format = root.externalArchiveFormats[index]
            if (new RegExp("\\." + format + "$", "i").test(path))
                return true
        }
        return false
    }

    function displayNameOfPath(path: string): string {
        const parts = path.split(/[\\/]/)
        return parts.length > 0 ? parts[parts.length - 1] : path
    }

    /// A `FolderDialog` answers with a URL; the backend and settings store a
    /// native path. Mirrors the helper the settings panel uses.
    function localPath(url: var): string {
        let text = String(url)
        if (text.startsWith("file:///"))
            text = text.substring(8)
        else if (text.startsWith("file://"))
            text = text.substring(7)
        return decodeURIComponent(text)
    }

    function applyTemplatesDirectory(path: string): void {
        Workspace.setTemplatesDirectory(path)
        if (Workspace.lastError !== "")
            toast.show(qsTr("无法更新模板文件夹：%1")
                       .arg(root.localizeBackend(Workspace.lastError)), true)
        else
            toast.show(qsTr("模板文件夹已更新"), false)
    }

    /// Linux draws its own picker; the native FolderDialog stays for platforms
    /// that ship a system file manager.
    function chooseTemplatesFolder(): void {
        if (Qt.platform.os === "linux") {
            dialogs.pick({
                title: qsTr("选择模板文件夹"),
                mode: "folder"
            }, function (path) {
                root.applyTemplatesDirectory(path)
            })
            return
        }
        templateFolderDialog.open()
    }

    function startCompress(format: string, encrypted: bool): void { actionRouter.startCompress(format, encrypted) }

    function startExtract(path: string): void { actionRouter.startExtract(path) }

    function startExtractTo(path: string): void { actionRouter.startExtractTo(path) }

    function requestArchivePassword(target: string, message: string): void { actionRouter.requestArchivePassword(target, message) }

    function requestArchiveBrowsePassword(target: string, message: string, tab: Tab): void { actionRouter.requestArchiveBrowsePassword(target, message, tab) }

    function acceptArchivePassword(password: string): void { actionRouter.acceptArchivePassword(password) }

    function resetArchiveState(): void { actionRouter.resetArchiveState() }

    function recentFileChips(): var { return actionRouter.recentFileChips() }

    function promptCreate(folder: bool): void { actionRouter.promptCreate(folder) }

    function promptCreateIn(path: string, folder: bool): void { actionRouter.promptCreateIn(path, folder) }

    function builtinTemplateLabel(item: var): string { return actionRouter.builtinTemplateLabel(item) }

    function promptFromBuiltinTemplate(builtinId: string): void { actionRouter.promptFromBuiltinTemplate(builtinId) }

    function promptFromTemplate(templatePath: string): void { actionRouter.promptFromTemplate(templatePath) }

    function promptRename(path: string, name: string): void { actionRouter.promptRename(path, name) }

    /// The mount a path lives on, spelled the way a user would say it:
    /// `c:` for a drive, `\\server\share` for a UNC share, `/` elsewhere.
    function volumeOf(path: string): string {
        const text = String(path || "")
        const drive = /^([a-zA-Z]:)[\\/]/.exec(text)
        if (drive)
            return drive[1].toLowerCase()
        if (text.indexOf("\\\\") === 0 || text.indexOf("//") === 0) {
            const parts = text.split(/[\\/]+/)
            return "//" + (parts[2] || "") + "/" + (parts[3] || "")
        }
        return "/"
    }

    /// §10.3's drag verdict: same volume moves, across volumes copies. It is
    /// the same rule the OS applies when the drag offers both actions, so the
    /// line under the drag ghost is a prediction, not a promise the drop can
    /// contradict.
    function dropVerdict(source: string, destination: string): string {
        if (source === undefined || destination === undefined
                || source === "" || destination === "")
            return "move"
        return root.volumeOf(source) === root.volumeOf(destination) ? "move" : "copy"
    }

    function promptSelectPattern(): void { actionRouter.promptSelectPattern() }

    function openSelectFamilyMenu(): void { actionRouter.openSelectFamilyMenu() }

    function renameInList(list: var, path: string): void { actionRouter.renameInList(list, path) }

    function dropFilesOnPath(paths: var, destination: string): void { actionRouter.dropFilesOnPath(paths, destination) }

    function dropFilesOnTab(index: int, paths: var): void { actionRouter.dropFilesOnTab(index, paths) }

    function handlePaletteActivation(kind: string, value: string): void { actionRouter.handlePaletteActivation(kind, value) }

    function runPaletteCommand(id: string): void { actionRouter.runPaletteCommand(id) }

    function foldedExtraItems(): var { return menuBuilder.foldedExtraItems() }
    function moreMenuItems(): var { return menuBuilder.moreMenuItems() }
    function sortMenuItems(): var { return menuBuilder.sortMenuItems() }
    function groupMenuItems(): var { return menuBuilder.groupMenuItems() }

    function runToolbarExtra(id: string): void { actionRouter.runToolbarExtra(id) }

    function runMoreAction(id: string): void { actionRouter.runMoreAction(id) }

    function acceptName(text: string): void { actionRouter.acceptName(text) }

    function showRowMenu(path: string, isDir: bool, x: real, y: real): void { actionRouter.showRowMenu(path, isDir, x, y) }

    function showSplitRowMenu(path: string, isDir: bool, x: real, y: real): void { actionRouter.showSplitRowMenu(path, isDir, x, y) }

    function openRowMenu(paneTab: Tab, paneList: FileList, path: string, isDir: bool, x: real, y: real): void { actionRouter.openRowMenu(paneTab, paneList, path, isDir, x, y) }

    function rowMenuRemote(): bool { return menuBuilder.rowMenuRemote() }
    function selectionHasDirectory(): bool { return menuBuilder.selectionHasDirectory() }
    function compactMenuItems(items: var): var { return menuBuilder.compactMenuItems(items) }
    function rowQuickMenuItems(): var { return menuBuilder.rowQuickMenuItems() }
    function rowMenuItems(): var { return menuBuilder.rowMenuItems() }
    function templateSubmenu(): var { return menuBuilder.templateSubmenu() }
    function rowMoreMenuItems(): var { return menuBuilder.rowMoreMenuItems() }

    /// True when the inspector is already showing exactly this entry.
    function inspectorShows(path: string): bool {
        return root.inspectorVisible && inspector.paths.length === 1
            && inspector.paths[0] === path
    }

    /// Feeds the inspector the selection and, for several entries, the list's
    /// own breakdown. The breakdown comes from the model that made the
    /// selection: in split view the other pane's model does not know it.
    function syncInspector(paths: var, model: var): void {
        const several = paths.length > 1 && model !== null
            && typeof model.selectionBreakdown === "function"
        const neighbors = paths.length === 1 ? root.neighborPaths(paths[0], model) : []
        inspector.showPaths(paths, several ? model.selectionBreakdown() : "", neighbors)
    }

    /// The rows the selection is likely to move to next: the two below and
    /// the one above, in that order. The preview controller reads them ahead
    /// at low priority, so arrowing through a folder finds them already read.
    function neighborPaths(path: string, model: var): list<string> {
        if (model === null || model === undefined
                || typeof model.indexOfPath !== "function")
            return []
        const row = model.indexOfPath(path)
        if (row < 0)
            return []
        const out = []
        const offsets = [1, 2, -1]
        for (let index = 0; index < offsets.length; index += 1) {
            const neighbor = model.pathAt(row + offsets[index])
            if (neighbor !== "")
                out.push(neighbor)
        }
        return out
    }

    /// §8.3: F6's ring. Only regions that are on screen take turns, so a
    /// window without an inspector or a terminal cycles between two stops
    /// instead of parking focus on a hidden item.
    function focusRegions(): var {
        const regions = []
        if (root.sidebarShown)
            regions.push("sidebar")
        if (root.folderActive && !root.contentSearchActive)
            regions.push("list")
        if (root.splitActive)
            regions.push("split")
        if (root.inspectorVisible)
            regions.push("inspector")
        if (root.terminalActive)
            regions.push("terminal")
        return regions
    }

    /// Which region owns `item`, found by walking its parents. The window's
    /// `activeFocusItem` is the only reliable answer: a list, a sidebar row and
    /// a terminal can all hold focus, and each belongs to one of these roots.
    /// The terminal lives in a loader, so it is matched by the item the loader
    /// created rather than by an id inside the component.
    function regionOf(item: Item): string {
        const terminal = terminalLoader.item
        let node = item
        while (node !== null && node !== undefined) {
            if (node === sidebar)
                return "sidebar"
            if (node === fileList)
                return "list"
            if (root.splitList !== null && node === root.splitList)
                return "split"
            if (node === inspector)
                return "inspector"
            if (terminal !== null && node === terminal)
                return "terminal"
            node = node.parent
        }
        return ""
    }

    function focusRegion(name: string): void {
        if (name === "sidebar") {
            sidebar.takeFocus()
        } else if (name === "list") {
            if (root.splitActive && root.splitFocused && root.splitList !== null)
                root.splitList.takeFocus()
            else
                fileList.takeFocus()
        } else if (name === "split") {
            root.splitFocused = true
            if (root.splitList !== null)
                root.splitList.takeFocus()
        } else if (name === "inspector") {
            inspector.takeFocus()
        } else if (name === "terminal") {
            root.focusTerminalPanel()
        }
    }

    /// Moves focus to the next (or previous) region in §8.3's order. Focus
    /// that is nowhere in the ring — a dialog just closed, say — enters at the
    /// first region rather than doing nothing.
    function cycleFocus(backwards) {
        const regions = root.focusRegions()
        if (regions.length === 0)
            return
        let at = regions.indexOf(root.regionOf(root.activeFocusItem))
        if (at < 0)
            at = backwards ? 0 : regions.length - 1
        const step = backwards ? -1 : 1
        const next = regions[(at + step + regions.length) % regions.length]
        if (next === "list")
            root.splitFocused = false
        root.focusRegion(next)
    }

    /// §B1: the sidebar's explicit switches. Each one is the user saying what
    /// they want in this window, so the width-class automation stops
    /// overriding it — including when a narrow window had folded the column
    /// away and the switch asks for it back.
    /// Visible M3 Desktop pane drag handle with spring pill feedback and keyboard resizing.
    component PaneDragHandle: Item {
        id: dragHandle

        property bool live: false
        property string accessibleName: ""
        property string tip: ""
        property int currentWidth: 240
        property int minWidth: 180
        property int maxWidth: 300
        property int defaultWidth: 240
        property bool inverted: false

        signal resized(int width)

        z: 10
        width: 12
        visible: dragHandle.live

        activeFocusOnTab: dragHandle.live || dragHandle.activeFocus
        Accessible.role: Accessible.Slider
        Accessible.name: dragHandle.accessibleName
        Accessible.description: dragHandle.tip

        Keys.onLeftPressed: function (event) {
            const delta = dragHandle.inverted ? 16 : -16
            dragHandle.resized(Math.max(dragHandle.minWidth,
                Math.min(dragHandle.maxWidth, dragHandle.currentWidth + delta)))
            event.accepted = true
        }
        Keys.onRightPressed: function (event) {
            const delta = dragHandle.inverted ? -16 : 16
            dragHandle.resized(Math.max(dragHandle.minWidth,
                Math.min(dragHandle.maxWidth, dragHandle.currentWidth + delta)))
            event.accepted = true
        }
        Keys.onPressed: function (event) {
            if (event.key === Qt.Key_Home || event.key === Qt.Key_0) {
                dragHandle.resized(dragHandle.defaultWidth)
                event.accepted = true
            }
        }

        Rectangle {
            anchors.horizontalCenter: parent.horizontalCenter
            width: Theme.ruleWidth(Screen.devicePixelRatio)
            height: parent.height
            color: (handleMouse.containsMouse || handleMouse.pressed || dragHandle.activeFocus)
                ? Theme.accent : "transparent"

            Behavior on color {
                enabled: Theme.motion
                ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
            }
        }

        Rectangle {
            anchors.centerIn: parent
            width: pill.width + 6
            height: pill.height + 6
            radius: width / 2
            color: "transparent"
            border.width: dragHandle.activeFocus ? 2 : 0
            border.color: Theme.primary
            Accessible.ignored: true
        }

        Rectangle {
            id: pill
            anchors.centerIn: parent
            width: handleMouse.pressed ? 6 : 4
            height: handleMouse.pressed ? 52
                : ((handleMouse.containsMouse || dragHandle.activeFocus) ? 48 : 36)
            radius: width / 2
            color: handleMouse.pressed ? Theme.primary
                : ((handleMouse.containsMouse || dragHandle.activeFocus)
                    ? Theme.inkOnSurfaceVariant : Theme.outlineVariant)
            opacity: (handleMouse.containsMouse || handleMouse.pressed || dragHandle.activeFocus)
                ? 1 : 0.65
            Accessible.ignored: true

            Behavior on width {
                enabled: Theme.motion
                SpringAnimation { spring: Theme.springSpatialFast; damping: Theme.dampSpatialFast; epsilon: 0.25 }
            }
            Behavior on height {
                enabled: Theme.motion
                SpringAnimation { spring: Theme.springSpatialFast; damping: Theme.dampSpatialFast; epsilon: 0.25 }
            }
            Behavior on color {
                enabled: Theme.motion
                ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
            }
        }

        ToolTip { text: dragHandle.tip }

        MouseArea {
            id: handleMouse
            Accessible.ignored: true
            anchors.fill: parent
            enabled: dragHandle.live
            hoverEnabled: true
            cursorShape: Qt.SizeHorCursor

            property real startX: 0
            property int startWidth: 0

            onPressed: function (mouse) {
                startX = mapToItem(null, mouse.x, 0).x
                startWidth = dragHandle.currentWidth
            }
            onPositionChanged: function (mouse) {
                if (!pressed)
                    return
                const dx = mapToItem(null, mouse.x, 0).x - startX
                const raw = dragHandle.inverted ? (startWidth - dx) : (startWidth + dx)
                dragHandle.resized(Math.max(dragHandle.minWidth,
                    Math.min(dragHandle.maxWidth, Math.round(raw))))
            }
            onDoubleClicked: dragHandle.resized(dragHandle.defaultWidth)
        }
    }

    function setSidebarVisible(shown: bool): void {
        if (root.narrowWindow) {
            root.narrowSidebarOpen = shown
            return
        }
        root.sidebarUserToggled = true
        root.sidebarVisible = shown
    }

    function toggleSidebar(): void {
        root.setSidebarVisible(!root.sidebarShown)
    }

    /// Ctrl+I and the status bar button (proposal §11.5). Opening with no
    /// selection describes the directory rather than showing an empty pane.
    function toggleInspector(): void {
        if (!root.folderActive && !root.trashActive)
            return
        root.inspectorVisible = !root.inspectorVisible
        root.inspectorUserClosed = !root.inspectorVisible
        if (root.inspectorVisible) {
            // Selection changes while the pane is closed are not synced, so
            // opening catches up with the selection it would have shown.
            if (!root.trashActive && root.actionList !== null) {
                const paths = root.actionList.selectedPathList()
                root.syncInspector(paths, root.actionList.selectionModel(paths))
            }
            return
        }
        if (root.trashActive)
            trashView.takeFocus()
        else
            fileList.takeFocus()
    }

    /// §B1: an extra-large window has the room for the inspector, so a
    /// selection opens it unless the user closed it in this window. Runs when
    /// the window crosses into the class; a selection change asks the same
    /// question at its own site, where it already knows the paths.
    function syncInspectorForWidth(): void {
        // Read the width class directly: this runs from
        // `onExtraLargeWindowChanged`, before the derived `inspectorAutoOpens`
        // binding has re-evaluated, so asking that property here sees the
        // previous width class and skips the pane.
        if (!root.extraLargeWindow || root.inspectorUserClosed
                || root.inspectorVisible)
            return
        if (!root.folderActive || root.actionList === null)
            return
        const paths = root.actionList.selectedPathList()
        if (paths.length === 0)
            return
        root.inspectorVisible = true
        root.syncInspector(paths, root.actionList.selectionModel(paths))
    }

    function toggleFlatten(): void {
        const target = root.splitActive && root.splitFocused && root.splitTab !== null
            ? root.splitTab : root.activeTab
        if (target === null || target.listing === null || target.listing.remote)
            return
        target.listing.toggleFlattened()
    }

    function toggleShelf(): void {
        if (!ShelfStore.panelOpen && !root.sidebarShown)
            root.setSidebarVisible(true)
        ShelfStore.togglePanel()
    }

    function activeDirectory(): string {
        const target = root.splitActive && root.splitFocused && root.splitTab !== null
            ? root.splitTab : root.activeTab
        if (target !== null && target.listing !== null)
            return target.listing.path
        return root.activePath
    }

    function openFindDuplicates(directory: var): void { actionRouter.openFindDuplicates(directory) }

    function openSpaceAnalyzer(directory: var): void { actionRouter.openSpaceAnalyzer(directory) }

    function openWorkspaceManager(): void { actionRouter.openWorkspaceManager() }

    function captureWorkspaceSnapshotJson(): string { return tabController.captureWorkspaceSnapshotJson() }

    function applyWorkspaceLayout(id: string, name: string, layoutJson: string): void { tabController.applyWorkspaceLayout(id, name, layoutJson) }

    function openProperties(path: var): void { actionRouter.openProperties(path) }

    function openGenerateChecksums(paths, directory) { actionRouter.openGenerateChecksums(paths, directory) }

    function openVerifyChecksum(path: var): void { actionRouter.openVerifyChecksum(path) }

    /// Applies a measured folder total to whichever listing shows that path.
    /// Both panes are told; a model ignores paths it does not list.
    function applyFolderSize(path: string, size: real): void {
        if (root.activeTab !== null)
            root.activeTab.listing.setDirectorySize(path, size)
        if (root.splitTab !== null)
            root.splitTab.listing.setDirectorySize(path, size)
    }

    function previewContext(path: string): var {
        const list = root.actionList
        const model = list !== null && list.activeModel !== undefined
            ? list.activeModel()
            : (root.activeTab !== null ? root.activeTab.listing : null)
        if (model === null || model === undefined
                || typeof model.indexOfPath !== "function")
            return { index: -1, count: 0, neighbors: [], model: null }
        const row = model.indexOfPath(path)
        const total = model.count !== undefined ? model.count : 0
        return {
            index: row,
            count: total,
            neighbors: root.neighborPaths(path, model),
            model: model
        }
    }

    function stepQuickPreview(delta: int): void {
        if (!dialogs.quickPreviewOpen || dialogs.quickPreviewPaths.length !== 1)
            return
        const current = String(dialogs.quickPreviewPaths[0])
        const ctx = root.previewContext(current)
        if (ctx.model === null || ctx.index < 0 || ctx.count <= 1)
            return
        const nextIndex = ctx.index + delta
        if (nextIndex < 0 || nextIndex >= ctx.count)
            return
        const nextPath = ctx.model.pathAt(nextIndex)
        if (nextPath === "")
            return
        if (typeof ctx.model.selectOnly === "function")
            ctx.model.selectOnly(nextIndex)
        dialogs.showQuickPreview([nextPath], nextIndex, ctx.count,
                                 root.neighborPaths(nextPath, ctx.model))
    }

    function togglePreview(path: string): void {
        if (root.inspectorShows(path)) {
            root.inspectorVisible = false
            root.inspectorUserClosed = true
            inspector.showPaths([])
            return
        }
        // A pane that is closed, too narrow to dock, or on another surface has
        // no room to reflow into — Space opens the overlay instead of changing
        // the window's layout behind the user's back.
        if (!root.inspectorVisible || !root.folderActive
                || root.width < Theme.bpExpanded) {
            const ctx = root.previewContext(path)
            dialogs.showQuickPreview([path], ctx.index, ctx.count, ctx.neighbors)
            return
        }
        root.inspectorVisible = true
        root.inspectorUserClosed = false
        inspector.showPaths([path], "", root.neighborPaths(path,
            root.activeTab !== null ? root.activeTab.listing : null))
    }

    function openBreadcrumbMenu(x: real, y: real, w: real, h: real, names: var, paths: var, split: bool): void { actionRouter.openBreadcrumbMenu(x, y, w, h, names, paths, split) }

    function openCrumbChildrenMenu(x: real, y: real, w: real, h: real, path: string, split: bool): void { actionRouter.openCrumbChildrenMenu(x, y, w, h, path, split) }

    function openBreadcrumbBarMenu(x: real, y: real, split: bool): void { actionRouter.openBreadcrumbBarMenu(x, y, split) }

    property list<string> pendingTrashRestoreIds: []

    function requestTrashRestoreTo(ids: var): void { actionRouter.requestTrashRestoreTo(ids) }

    function showTrashRowMenu(id: string, originalParent: string, x: real, y: real): void { actionRouter.showTrashRowMenu(id, originalParent, x, y) }

    function showEmptyMenu(x: real, y: real): void { actionRouter.showEmptyMenu(x, y) }

    function showSplitEmptyMenu(x: real, y: real): void { actionRouter.showSplitEmptyMenu(x, y) }

    function openEmptyMenu(paneTab: Tab, paneList: FileList, x: real, y: real): void { actionRouter.openEmptyMenu(paneTab, paneList, x, y) }

    function emptyMenuItems(readOnlyPane: bool): var { return actionRouter.emptyMenuItems(readOnlyPane) }

    /// What the drive menu may offer, read once from the shell. Eject and
    /// format are removable-only; unmount applies to any mounted volume except
    /// the system root. Unsupported rows are absent rather than disabled.
    readonly property var driveCapabilities: {
        try {
            return JSON.parse(Workspace.driveCapabilities)
        } catch (error) {
            return {}
        }
    }

    function showSidebarMenu(kind: string, path: string, device: var, mounted: bool, removable: bool,
                             volumeState: string, canLock: bool, label: string, x: real, y: real): void {
        actionRouter.showSidebarMenu(kind, path, device, mounted, removable, volumeState, canLock, label, x, y)
    }

    function clearContext(): void { actionRouter.clearContext() }

    function runActionBarAction(id: string): void { actionRouter.runActionBarAction(id) }

    function openActionBarMenu(kind: string, x: real, y: real): void { actionRouter.openActionBarMenu(kind, x, y) }

    function openNewMenu(x: real, y: real, w: real, h: real): void { actionRouter.openNewMenu(x, y, w, h) }

    function runMenuAction(id: string): void { actionRouter.runMenuAction(id) }

    function reloadAfterOperation(kind: string, focus: string): void { actionRouter.reloadAfterOperation(kind, focus) }

    function modalClosed(): void { actionRouter.modalClosed() }

    function openSystemTerminal(path: string): void { actionRouter.openSystemTerminal(path) }

    function toggleTerminal(): void { actionRouter.toggleTerminal() }

    function focusTerminalPanel(): void { actionRouter.focusTerminalPanel() }

    function jumpTerminalToFolder(): void { actionRouter.jumpTerminalToFolder() }

    Connections {
        target: Workspace

        function onFavoritesChanged(): void {
            root.syncFavorite()
            overviewModelInstance.refresh()
        }

        function onPlacesChanged(): void {
            overviewModelInstance.refresh()
        }

        function onVolumesChanged(): void {
            overviewModelInstance.refresh()
        }

        function onDriveEncryptionReady(status: string): void {
            dialogs.openConfirm(qsTr("磁盘加密状态"), status, qsTr("关闭"), false)
            root.confirmMode = ""
        }

        function onChecksumVerifyRequested(path: string): void {
            dialogs.openChecksumVerify(path)
        }

        function onOperationFinished(kind: string, focus: string): void {
            if (ShelfStore.count > 0)
                ShelfStore.refresh()
            if (kind === "openWith" && dialogs.openWithDialogShown) {
                dialogs.closeOpenWith()
                root.modalClosed()
            }
            if (kind === "compress" || kind === "extract") {
                root.resetArchiveState()
                if (dialogs.passwordDialogShown) {
                    dialogs.closePassword()
                    root.modalClosed()
                }
            }
            if (kind === "unlockDrive") {
                root.resetArchiveState()
                if (dialogs.passwordDialogShown) {
                    dialogs.closePassword()
                    root.modalClosed()
                }
                if (focus !== "")
                    root.navigate(focus)
                toast.show(qsTr("已解锁并挂载"), false)
                return
            }
            // A mount reports the mount point as `focus`; the row that asked
            // for it has no path to navigate to until this moment.
            if (kind === "drive" && focus !== "") {
                root.navigate(focus)
                toast.show(qsTr("已挂载"), false)
                return
            }
            if (kind === "mountImage") {
                if (focus !== "")
                    root.addTab(focus)
                toast.show(root.localizeBackend(Workspace.status !== "" ? Workspace.status : "Mounted"), false)
                return
            }
            if (kind === "openTarget" && focus !== "") {
                try {
                    const targetInfo = JSON.parse(focus)
                    if (targetInfo.isDir) {
                        root.navigate(targetInfo.target)
                    } else if (targetInfo.directory) {
                        root.navigate(targetInfo.directory)
                        root.revealSelection(targetInfo.target)
                    }
                } catch (error) {
                }
                return
            }
            root.reloadAfterOperation(kind, focus)
            if (CompareBridge.active
                    && (kind === "copy" || kind === "move" || kind === "trash"
                        || kind === "delete" || kind === "rename" || kind === "create"))
                Qt.callLater(function () {
                    if (root && root.closingDisposed === false && typeof root.refreshCompareIfActive === "function")
                        root.refreshCompareIfActive(true)
                })
            // The completion message replaces whatever the action announced
            // optimistically, so it has to carry the undo offer too —
            // otherwise the verb appears and then vanishes half a second
            // later, which reads as "too late".
            // A reversed step does not offer to reverse itself again, even
            // when the stack still holds older steps: "Undone — Undo" reads as
            // a question the shell has already answered.
            const reversible = Workspace.canUndo && kind !== "undo" && kind !== "redo"
            if (Workspace.status !== "")
                toast.show(root.localizeBackend(Workspace.status), false, reversible)
        }

        function onCompareFinished(equal: bool): void {
            toast.show(equal
                ? qsTr("SHA-256 相同：两个文件内容一致")
                : qsTr("SHA-256 不同：两个文件内容不一致"), !equal)
        }

        function onFolderSizesMeasured(sizes: string): void {
            let entries = []
            try {
                entries = JSON.parse(sizes)
            } catch (error) {
                return
            }
            for (let index = 0; index < entries.length; ++index)
                root.applyFolderSize(entries[index].path, entries[index].size)
        }

        function onOperationFailed(kind: string, message: string): void {
            if (kind === "openWith" && dialogs.openWithDialogShown) {
                dialogs.showOpenWithError(message)
                return
            }
            if (dialogs.passwordDialogShown && kind === root.archiveMode) {
                dialogs.showPasswordError(message)
                return
            }
            if (kind === "compress" || kind === "extract")
                root.resetArchiveState()
            toast.show(root.localizeBackend(message), true)
        }

        function onOperationInUse(recordId: string, kind: string, targetName: string, paths: list<string>, detail: string, holdersJson: string, retryable: bool): void {
            if (kind === "compress" || kind === "extract")
                root.resetArchiveState()
            if (dialogs.passwordDialogShown && kind === root.archiveMode) {
                dialogs.closePassword()
                root.modalClosed()
            }
            // Clear any optimistic trash banner before presenting the blocking lock.
            toast.dismissAll()
            dialogs.openLocksmithInUse(recordId, kind, targetName, paths, detail, holdersJson, retryable)
        }

        function onArchivePasswordRequired(target: string, message: string): void {
            root.requestArchivePassword(target, message)
        }

        function onConnectionTestFinished(ok: bool, message: string): void {
            if (dialogs.connectDialogShown)
                dialogs.applyConnectTestResult(ok, message)
        }

        function onConnectionSaveFinished(ok: bool, id: string, message: string): void {
            if (!ok) {
                if (dialogs.connectDialogShown)
                    dialogs.applyConnectSaveError(message)
                else
                    toast.show(root.localizeBackend(message), true)
                return
            }
            if (dialogs.connectDialogShown) {
                dialogs.closeConnect()
                root.modalClosed()
            }
            toast.show(qsTr("连接已保存"), false)
            if (id !== "")
                root.navigate(id)
        }

        function onCloudAuthorizeFinished(ok: bool, message: string): void {
            const pending = root.cloudPending
            root.cloudPending = false
            if (!ok) {
                if (dialogs.cloudDialogShown)
                    dialogs.applyCloudError(message)
                else
                    toast.show(root.localizeBackend(message), true)
                return
            }
            if (dialogs.cloudDialogShown) {
                dialogs.closeCloud()
                root.modalClosed()
            }
            toast.show(qsTr("云盘账户已连接"), false)
            if (pending)
                root.navigate(message)
        }
    }

    // Branch commands belong to the active pane's repository. The create form
    // shows its own inline error, so it keeps that failure instead of also
    // raising a toast behind the panel.
    Connections {
        target: root.gitListing

        function onGitOperationFailed(operation: string, message: string): void {
            if (operation === "create" && dialogs.gitPanelShown && dialogs.gitPanelCreating)
                return
            toast.show(root.localizeBackend(message), true)
        }
    }

    Connections {
        target: root.activeTab !== null ? root.activeTab.listing : null

        function onArchivePasswordRequired(target: string, message: string): void {
            if (!root.closingDisposed && root.activeTab !== null)
                root.requestArchiveBrowsePassword(target, message, root.activeTab)
        }
    }

    Connections {
        target: root.archivePendingTab !== null ? root.archivePendingTab.listing : null

        function onFinishedChanged(): void {
            const pending = root.archivePendingTab
            if (!root.closingDisposed && pending !== null
                    && pending.listing.finished && pending.listing.status === ""
                    && root.archiveMode === "browse"
                    && dialogs.passwordDialogShown) {
                dialogs.closePassword()
                root.resetArchiveState()
                root.modalClosed()
            }
        }
    }

    // Everything in the main window scene below overlays (wallpaper, chrome,
    // and content columns). Floating popups, tooltips, and dialogs run in their
    // own OS-level windows with native behind-window blur above this window.
    Item {
        id: glassScene
        objectName: "daeGlassScene"
        anchors.fill: parent

        /// §6.2: the zoom chords have to work from anywhere in the window, not
        /// only from the listing — a sidebar or the inspector holding focus
        /// must not swallow Ctrl+= / Ctrl+-. They are matched through the
        /// registry rather than a `Shortcut` sequence so an unparsed chord can
        /// never leave the keys dead, and they are the last word: everything
        /// below has already had its refusal.
        Keys.onPressed: function (event) {
            if (root.modalOpen)
                return
            if (root.shortcutMatches(event, "explorer.zoomIn")) {
                root.zoomIconSize(8)
                event.accepted = true
            } else if (root.shortcutMatches(event, "explorer.zoomOut")) {
                root.zoomIconSize(-8)
                event.accepted = true
            }
        }

    // The frameless window keeps an alpha buffer for the native frame. The
    // canvas is solid everywhere below the tab bar, so the backdrop can only
    // read through the bar's own translucent veil; the bar strip is left
    // unpainted here for exactly that reason.
    Rectangle {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        anchors.topMargin: Theme.shellTitle
        anchors.bottom: parent.bottom
        // The tab bar strip stays unpainted so the native backdrop reads
        // through the bar's veil; everything below it is solid.
        color: Theme.canvas
    }

    /// A user image behind the listing. The listing surfaces switch to
    /// `Theme.content` (a translucent canvas) while this is set, so the image
    /// shows through at the contrast guard the settings page exposes. Chrome
    /// stays solid; that is what keeps the frame and its labels readable over
    /// an arbitrary photograph. The tab bar strip is excluded so the bar keeps
    /// showing the native backdrop rather than the photograph.
    Image {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        anchors.topMargin: Theme.shellTitle
        anchors.bottom: parent.bottom
        visible: ExplorerPrefs.backgroundImage !== ""
        source: root.backgroundImageSource(ExplorerPrefs.backgroundImage)
        fillMode: Image.PreserveAspectCrop
        asynchronous: true
        cache: false
        smooth: true
    }

    Column {
        anchors.fill: parent

        // The chrome bar is one row: mark, tabs, window buttons. 38 dp is the
        // number `kTitleBarDp` in crates/dae-qt/cpp/window.h hard-codes for the
        // native hit test, so the two move together.
        Item {
            id: chromeBar
            width: parent.width
            height: Theme.shellTitle

            TopBar {
                id: topBar
                anchors.fill: parent
                window: root
                controller: chrome
                dark: root.dark
                material: root.material
                windowActive: root.active || root.modalOpen
                systemTitlebar: root.useSystemTitlebar
                title: root.title
                tabs: root.tabs
                activeIndex: root.activeIndex
                hostWindow: root
                closing: root.closingDisposed
                accent: root.accent

                // Native hit test input. Without this the chips sit inside the
                // caption and a click on a tab starts a window drag instead of
                // activating it. The bar is full-width, so its own numbers are
                // already window coordinates; the native setter clamps the
                // right edge against the button columns. The chips and the
                // pinned `+` are separate bands, so the blank strip between
                // them stays a native drag handle.
                function pushCaptionBand(): void {
                    if (chrome.attached)
                        chrome.setCaptionClient(clientLeft, clientRight,
                                               plusLeft, plusRight)
                }
                onClientLeftChanged: pushCaptionBand()
                onClientRightChanged: pushCaptionBand()
                onPlusLeftChanged: pushCaptionBand()
                onPlusRightChanged: pushCaptionBand()

                onTabActivated: function (index) {
                    root.activeIndex = index
                }
                onTabClosed: function (index) {
                    root.closeTab(index)
                }
                onNewTabRequested: root.addTabHere()
                onTabContextRequested: function (index, x, y) {
                    root.showTabMenu(index, x, y)
                }
                onStripContextRequested: function (x, y) {
                    root.showTabStripMenu(x, y)
                }
                onTabLockRootClicked: function (index) {
                    if (index >= 0 && index < root.tabs.length && root.tabs[index] !== null) {
                        root.activeIndex = index
                        root.tabs[index].goLockedRoot()
                    }
                }
                onTabSearchRequested: function (x, y) {
                    root.showTabSwitcherMenu(x, y)
                }
                onTabMoved: function (from, to) {
                    root.moveTab(from, to)
                }
                onTabDroppedOnWindow: function (index, token, localX, slot) {
                    root.dropTabOnWindow(index, token, localX, slot)
                }
                onTabTornOff: function (index, globalX, globalY) {
                    root.detachTab(index, globalX, globalY)
                }
                onFilesDropped: function (index, paths) {
                    root.dropFilesOnTab(index, paths)
                }
            }
        }

        ShellToolbar {
            id: pathBar
            width: parent.width
            dark: root.dark
            accent: root.accent
            textColor: root.textColor
            mutedColor: root.mutedColor
            canGoBack: root.canGoBack
            canGoForward: root.canGoForward
            folderActive: root.folderActive
            overviewActive: root.overviewActive
            trashActive: root.trashActive
            settingsActive: root.settingsActive
            remoteLocation: root.remoteLocation
            currentFavorite: root.currentFavorite
            trashCount: trashModel.count
            narrowWindow: root.narrowWindow
            sidebarShown: root.sidebarShown
            terminalActive: root.terminalActive
            splitActive: root.splitActive
            splitFocused: root.splitFocused
            pathEditing: root.pathEditing
            searchOpen: root.searchOpen
            searchBusy: root.searchBusy
            searchMode: root.searchMode
            searchQuery: root.searchQuery
            activePath: root.activePath
            surfaceTitle: root.surfaceTitle
            expandedCrumbPath: (root.contextMenuShown && root.contextKind === "breadcrumb"
                && !root.expandedCrumbSplit) ? root.expandedCrumbPath : ""
            breadcrumbNames: root.activeTab !== null
                ? root.activeTab.listing.breadcrumbNames : []
            breadcrumbPaths: root.activeTab !== null
                ? root.activeTab.listing.breadcrumbPaths : []
            toolbarLeadingItems: root.toolbarLeadingItems
            toolbarExtraItems: root.toolbarExtraItems
            toolbarTrailingItems: root.toolbarTrailingItems
            searchFilterBarVisible: searchFilterBar.visible
            displayMenuShown: root.displayMenuShown
            moreMenuShown: root.sharedMenuShown && root.activeMenuKind === "more"
            newMenuShown: root.sharedMenuShown && root.activeMenuKind === "new"
            onGoBackRequested: root.goBack()
            onGoForwardRequested: root.goForward()
            onGoUpRequested: root.goUp()
            onRefreshRequested: {
                if (root.folderActive && root.activeTab !== null)
                    root.activeTab.listing.reload()
                else if (root.trashActive)
                    trashModel.refresh()
                else if (root.overviewActive)
                    overviewModelInstance.refresh()
            }
            onOpenSearchRequested: root.openSearch()
            onCloseSearchRequested: root.closeSearch()
            onEmptyTrashRequested: root.requestEmptyTrash()
            onDisplayMenuRequested: root.openDisplayMenu()
            onMoreMenuRequested: root.openMoreMenu()
            onNewFolderRequested: root.promptCreateIn(root.activePath, true)
            onNewMenuRequested: function (x, y, w, h) { root.openNewMenu(x, y, w, h) }
            onToggleTerminalRequested: root.toggleTerminal()
            onToggleSidebarRequested: root.toggleSidebar()
            onPathCopied: toast.show(qsTr("已复制路径"), false)
            onToolbarDragFinished: function (group, index, sceneX) {
                root.finishToolbarDrag(group, index, sceneX)
            }
            onNavigateRequested: function (path) { root.navigate(path) }
            onBreadcrumbAncestorsRequested: function (x, y, w, h, names, paths) {
                root.openBreadcrumbMenu(x, y, w, h, names, paths, false)
            }
            onBreadcrumbChildrenRequested: function (x, y, w, h, path) {
                root.openCrumbChildrenMenu(x, y, w, h, path, false)
            }
            onBreadcrumbContextMenuRequested: function (x, y) {
                root.openBreadcrumbBarMenu(x, y, false)
            }
            onFilesDropped: function (paths, targetPath) {
                root.dropFilesOnPath(paths, targetPath)
            }
            onAddressRequested: root.beginPathEditing()
            onAddressCanceled: root.pathEditing = false
            onSearchEdited: function (value) { root.acceptSearchText(value) }
            onSearchModeRequested: function (mode) { root.setSearchMode(mode) }
        }

        // ── Search filters ────────────────────────────────────────────
        // One bar for both modes, and only while the query is live. It sits
        // on the canvas rather than the chrome because it belongs to the
        // field that opened it, not to the window's frame.
        SearchFilterBar {
            id: searchFilterBar

            width: parent.width
            height: visible ? 32 : 0
            visible: root.folderActive
                && (root.searchOpen || root.searchQuery.length > 0)

            mode: root.searchMode
            remoteLocation: root.remoteLocation
            caseSensitive: root.searchCase
            regex: root.searchRegex
            wholeWord: root.searchWholeWord
            globBarOpen: root.searchGlobBarOpen
            replaceBarOpen: root.searchReplaceBarOpen
            hasCustomGlobs: root.searchIncludeGlob.trim() !== "" || root.searchExcludeGlob.trim() !== ""
            typeId: root.searchType
            scope: root.searchScope
            indexAvailable: Workspace.searchIndexAvailable
            hasHistory: !root.remoteLocation && root.searchHistoryEntries.length > 0
            busy: root.searchBusy
            matchCount: root.searchMatchCount
            query: root.searchQuery.trim()

            onHistoryRequested: function (x, y, w, h) {
                root.openSharedMenuAtRect("searchHistory", x, y, w, h, 4, false,
                                          root.searchHistoryItems(), [], false)
            }
            onSaveRequested: root.requestSaveSearch()
            onFiltersRequested: function (x, y, w, h) {
                root.openFilterMenuBelowRect(x, y, w, h)
            }
            onScopeRequested: function (scope) {
                if (root.searchScope === scope)
                    return
                root.searchScope = scope
                if (root.searchActive)
                    searchTimer.restart()
            }
            onCaseToggled: {
                root.searchCase = !root.searchCase
                root.scheduleSearch()
            }
            onRegexToggled: {
                root.searchRegex = !root.searchRegex
                root.scheduleSearch()
            }
            onWholeWordToggled: {
                root.searchWholeWord = !root.searchWholeWord
                root.scheduleSearch()
            }
            onGlobBarToggled: {
                root.searchGlobBarOpen = !root.searchGlobBarOpen
            }
            onReplaceBarToggled: {
                root.searchReplaceBarOpen = !root.searchReplaceBarOpen
            }
            onTypeMenuRequested: function (x, y, w, h) {
                root.openSharedMenuAtRect("searchType", x, y, w, h, 4, false,
                                          root.searchTypeMenuItems(), [], false)
            }
        }

        Item {
            id: body
            width: parent.width
            height: parent.height - Theme.shellTitle - Theme.shellNav
                - root.footerHeight - searchFilterBar.height

            Row {
                id: bodyRow
                anchors.fill: parent

                Item {
                    id: sidebarSlot
                    width: root.sidebarModalMode ? 0
                        : Math.round(root.sidebarTargetWidth * sidebar.reveal)
                    height: parent.height
                }

            Column {
                id: contentColumn
                width: parent.width - sidebarSlot.width - inspector.reservedWidth
                height: parent.height

                Item {
                    width: parent.width
                    height: parent.height - terminalHost.height

                    ShellCompareBanner {
                        id: compareBanner
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: parent.top
                        visible: root.splitActive && CompareBridge.active
                        hairline: root.hairline
                        onRefreshCompareRequested: root.refreshCompareIfActive(true)
                    }

                    // Mirrors the right split pane's header height while
                    // comparing directories so row 0 on both sides lines up.
                    Rectangle {
                        id: leftCompareHeader
                        visible: root.splitActive && CompareBridge.active
                            && root.folderActive && !root.contentSearchActive
                        anchors.left: parent.left
                        anchors.right: splitDivider.left
                        anchors.top: compareBanner.bottom
                        height: visible ? 32 + Theme.shellNav : 0
                        color: Theme.chrome
                        z: 18

                        Text {
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.bottom: parent.bottom
                            anchors.leftMargin: 16
                            anchors.rightMargin: 16
                            height: Theme.shellNav
                            verticalAlignment: Text.AlignVCenter
                            text: root.activeTab !== null && root.activeTab.listing !== null
                                ? root.activeTab.listing.path : ""
                            color: Theme.inkSecondary
                            font.family: Theme.monoFamily
                            font.pixelSize: Theme.typeCaption
                            elide: Text.ElideMiddle
                            textFormat: Text.PlainText
                        }

                        Rectangle {
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.bottom: parent.bottom
                            height: Theme.ruleWidth(Screen.devicePixelRatio)
                            color: root.hairline
                        }
                    }

                    FileList {
                        id: fileList
                        anchors.left: parent.left
                        anchors.top: leftCompareHeader.visible ? leftCompareHeader.bottom
                            : (compareBanner.visible ? compareBanner.bottom : parent.top)
                        anchors.bottom: parent.bottom
                        anchors.right: root.splitActive ? splitDivider.left : parent.right
                        visible: root.folderActive && !root.contentSearchActive
                        dpr: root.dpr
                        tab: root.activeTab
                        searchModel: root.searchActive && root.activeTab !== null
                                     && root.searchMode === "name"
                                     ? root.activeTab.nameSearch : null
                        searchQuery: root.searchQuery
                        searchMode: root.searchMode
                        shortcutMap: root.shortcutMap
                        enterArchive: root.enterArchivePath
                        compareOpenHook: root.tryCompareOpen

                        onNavigateRequested: function (path) {
                            root.navigate(path)
                        }
                        onUpRequested: root.goUp()
                        onRenameRequested: function (path, name) {
                            root.promptRename(path, name)
                        }
                        onRenameSubmitted: function (path, text) {
                            Workspace.renameEntry(path, text)
                        }
                        onCreateFolderRequested: {
                            const directory = fileList.actionDirectory(fileList.selectedPathList())
                            if (directory !== "")
                                root.promptCreateIn(directory, true)
                            else
                                root.promptCreate(true)
                        }
                        onSelectPatternRequested: {
                            root.contextList = fileList
                            root.promptSelectPattern()
                        }
                        onClearSearchRequested: root.closeSearch()
                        onContentSearchRequested: root.setSearchMode("content")
                        onToastRequested: function(message) { toast.show(message, false) }
                        onContextRequested: function (path, isDir, x, y) {
                            root.showRowMenu(path, isDir, x, y)
                        }
                        onEmptyContextRequested: function (x, y) {
                            root.showEmptyMenu(x, y)
                        }
                        onSelectionChanged: {
                            // A closed pane's preview would read and preload
                            // for nothing: marquee and arrow keys change the
                            // selection far more often than the pane is open.
                            // §B1: an extra-large window is the exception — it
                            // opens the pane for a selection instead.
                            if (!root.inspectorVisible && !root.inspectorAutoOpens)
                                return
                            const paths = fileList.selectedPathList()
                            if (!root.inspectorVisible) {
                                if (paths.length === 0)
                                    return
                                root.inspectorVisible = true
                            }
                            root.syncInspector(paths, fileList.selectionModel(paths))
                        }
                        onRemoteDeleteRequested: function (paths) {
                            root.requestRemoteDelete(paths)
                        }
                        onTrashRequested: function (paths) {
                            root.requestTrash(paths)
                        }
                        onPermanentDeleteRequested: function (paths) {
                            root.requestPermanentDelete(paths)
                        }
                        onTrashed: function (count) {
                            root.announceUndoable(count > 1
                                ? qsTr("已将 %n 项移到回收站", "", count)
                                : qsTr("已移到回收站"))
                        }
                        onRemoteOpenRequested: function (path) {
                            root.acceptRemotePreview(path)
                        }
                        onOpenTerminalRequested: function (path) {
                            root.openSystemTerminal(path)
                        }
                        onTerminalJumpRequested: {
                            // The panel decides whether a session can take
                            // the jump; the shell never sees a remote path.
                            if (root.terminalActive)
                                root.jumpTerminalToFolder()
                        }
                        onPreviewRequested: function (path) {
                            root.togglePreview(path)
                        }

                        // Focus follows the pointer; the pane itself carries the
                        // accessible name.
                        // a11y:decorative
                        TapHandler {
                            acceptedButtons: Qt.LeftButton
                            onTapped: root.splitFocused = false
                        }
                    }

                    /// The second pane. Built on first use (`root.splitLoaded`)
                    /// so single-pane windows pay no second FileList/Locator.
                    Loader {
                        id: splitPaneLoader
                        anchors.left: splitDivider.right
                        anchors.right: parent.right
                        anchors.top: compareBanner.visible ? compareBanner.bottom : parent.top
                        anchors.bottom: parent.bottom
                        visible: root.splitActive
                        active: root.splitLoaded

                        sourceComponent: Component {
                            ShellSplitPane {
                                anchors.fill: parent
                                dark: root.dark
                                dpr: root.dpr
                                accent: root.accent
                                chromeColor: root.chromeColor
                                textColor: root.textColor
                                mutedColor: root.mutedColor
                                hairline: root.hairline
                                narrowWindow: root.narrowWindow
                                splitFocused: root.splitFocused
                                splitPathEditing: root.splitPathEditing
                                splitActiveIndex: root.splitActiveIndex
                                splitTabs: root.splitTabs
                                splitTab: root.splitTab
                                shortcutMap: root.shortcutMap
                                enterArchivePath: root.enterArchivePath
                                compareOpenHook: root.tryCompareOpen
                                tabLabelFn: root.tabLabelOf
                                expandedCrumbPath: (root.contextMenuShown && root.contextKind === "breadcrumb"
                                    && root.expandedCrumbSplit) ? root.expandedCrumbPath : ""
                                onTabSelected: function (index) { root.splitSelectTab(index) }
                                onTabClosed: function (index) { root.splitCloseTab(index) }
                                onTabAdded: root.splitAddTab()
                                onCloseSplitRequested: root.closeSplitView()
                                onNavigateRequested: function (path) { root.navigateSplit(path) }
                                onUpRequested: root.goUpSplit()
                                onCreateFolderRequested: root.promptCreateIn(
                                    root.splitTab !== null ? root.splitTab.listing.path : "", true)
                                onSelectPatternRequested: {
                                    root.contextList = root.splitList
                                    root.promptSelectPattern()
                                }
                                onRenameRequested: function (path, name) { root.promptRename(path, name) }
                                onRowContextRequested: function (path, isDir, x, y) {
                                    root.showSplitRowMenu(path, isDir, x, y)
                                }
                                onEmptyContextRequested: function (x, y) {
                                    root.showSplitEmptyMenu(x, y)
                                }
                                onSelectionChangedRequested: {
                                    if (!root.inspectorVisible && !root.inspectorAutoOpens)
                                        return
                                    const list = splitPaneLoader.item ? splitPaneLoader.item.list : null
                                    if (list === null)
                                        return
                                    const paths = list.selectedPathList()
                                    if (!root.inspectorVisible) {
                                        if (paths.length === 0)
                                            return
                                        root.inspectorVisible = true
                                    }
                                    root.syncInspector(paths, list.selectionModel(paths))
                                }
                                onRemoteDeleteRequested: function (paths) { root.requestRemoteDelete(paths) }
                                onTrashRequested: function (paths) { root.requestTrash(paths) }
                                onPermanentDeleteRequested: function (paths) { root.requestPermanentDelete(paths) }
                                onRemoteOpenRequested: function (path) { root.acceptRemotePreview(path) }
                                onOpenTerminalRequested: function (path) { root.openSystemTerminal(path) }
                                onTerminalJumpRequested: {
                                    if (root.terminalActive)
                                        root.jumpTerminalToFolder()
                                }
                                onFocusRequested: root.splitFocused = true
                                onAddressRequested: {
                                    root.splitFocused = true
                                    root.splitPathEditing = true
                                }
                                onAddressAccepted: function (path) {
                                    root.splitPathEditing = false
                                    root.navigateSplit(path)
                                }
                                onAddressCanceled: root.splitPathEditing = false
                                onBreadcrumbAncestorsRequested: function (x, y, w, h, names, paths) {
                                    root.openBreadcrumbMenu(x, y, w, h, names, paths, true)
                                }
                                onBreadcrumbChildrenRequested: function (x, y, w, h, path) {
                                    root.openCrumbChildrenMenu(x, y, w, h, path, true)
                                }
                                onBreadcrumbContextMenuRequested: function (x, y) {
                                    root.openBreadcrumbBarMenu(x, y, true)
                                }
                                onFilesDropped: function (paths, targetPath) {
                                    root.dropFilesOnPath(paths, targetPath)
                                }
                            }
                        }
                    }

                    Item {
                        id: splitDivider
                        visible: root.splitActive
                        // Reserve a clean 36 dp channel when the quick-action
                        // bar is shown so it never sits on top of the left
                        // scrollbar or right pane icons.
                        width: splitQuickBar.visible ? 36 : 6
                        anchors.top: compareBanner.visible ? compareBanner.bottom : parent.top
                        anchors.bottom: parent.bottom
                        x: Math.round((parent.width - width) * root.splitRatio)
                        onXChanged: {
                            if (root.splitLocator !== null)
                                root.splitLocator.updateCompletionBounds()
                        }

                        Rectangle {
                            anchors.horizontalCenter: parent.horizontalCenter
                            width: Theme.ruleWidth(Screen.devicePixelRatio)
                            height: parent.height
                            color: root.hairline
                        }

                        MouseArea {
                            /// The split divider is a drag strip between the two panes. There is no
                            /// keyboard command for the ratio, so the strip stays out of the tree.
                            Accessible.ignored: true
                            anchors.fill: parent
                            cursorShape: Qt.SplitHCursor
                            property real startPointerX: 0
                            property real startRatio: 0

                            onPressed: function (mouse) {
                                splitReset.stop()
                                startPointerX = mapToItem(null, mouse.x, 0).x
                                startRatio = root.splitRatio
                            }
                            onPositionChanged: function (mouse) {
                                if (!pressed)
                                    return
                                const now = mapToItem(null, mouse.x, 0).x
                                const space = splitDivider.parent.width
                                if (space <= 0)
                                    return
                                const minimum = Math.min(0.45, Math.max(0.05, 200 / space))
                                const maximum = Math.max(minimum,
                                    Math.min(0.95, 1 - 200 / space))
                                root.splitRatio = Math.max(minimum, Math.min(maximum,
                                    startRatio + (now - startPointerX) / space))
                            }
                            /// §B2: the reset travels the distance it covers, so
                            /// a divider dragged far from the middle takes
                            /// longer to come back than one nudged off it.
                            onDoubleClicked: {
                                if (!Theme.motion) {
                                    root.splitRatio = 0.5
                                    return
                                }
                                const space = splitDivider.parent.width
                                splitReset.duration = Theme.motionFor(
                                    Math.abs(0.5 - root.splitRatio) * space, space)
                                splitReset.to = 0.5
                                splitReset.restart()
                            }
                        }

                        NumberAnimation {
                            id: splitReset
                            target: root
                            property: "splitRatio"
                            easing.type: Easing.OutCubic
                        }
                    }

                    ShellSplitQuickBar {
                        id: splitQuickBar
                        visible: root.splitActive && splitDivider.height >= 260
                        x: Math.round(splitDivider.x + (splitDivider.width - width) / 2)
                        y: Math.round(splitDivider.y + (splitDivider.height - height) / 2)
                        hairline: root.hairline
                        transferActive: root.splitTransferActive
                        splitFocused: root.splitFocused
                        onTransferRequested: function (mode) { root.transferToOtherPane(mode) }
                        onSwapRequested: root.swapSplitPanes()
                        onCompareRequested: root.toggleCompareDirectories()
                    }

                    // §11.4: the active pane is marked by its path bar's
                    // accent border rather than by an outline around the whole
                    // pane. A pane-wide frame doubled every row's own edge and
                    // read as a second selection. `paneFocused` on each Locator
                    // carries the state.

                    LazySurface {
                        anchors.fill: parent
                        visible: root.folderActive && root.contentSearchActive
                        loadWhenShown: visible
                        surface: Component {
                            ContentResults {
                                anchors.fill: parent
                                model: root.activeTab !== null ? root.activeTab.contentSearch : null
                                globBarOpen: root.searchGlobBarOpen
                                replaceBarOpen: root.searchReplaceBarOpen
                                includeGlob: root.searchIncludeGlob
                                excludeGlob: root.searchExcludeGlob

                                onPreviewRequested: function (path) {
                                    inspector.showPaths([path])
                                }
                                onIncludeGlobEdited: function (value) {
                                    root.searchIncludeGlob = value
                                    if (root.searchActive && root.searchMode === "content")
                                        searchTimer.restart()
                                }
                                onExcludeGlobEdited: function (value) {
                                    root.searchExcludeGlob = value
                                    if (root.searchActive && root.searchMode === "content")
                                        searchTimer.restart()
                                }
                                onReplaceAppliedNotice: function (filesUpdated, replacements, error) {
                                    if (error !== "")
                                        toast.show(qsTr("已替换 %1 个文件（%2 处），部分失败：%3")
                                            .arg(filesUpdated).arg(replacements).arg(error), true)
                                    else
                                        toast.show(qsTr("已替换 %1 个文件，共 %2 处")
                                            .arg(filesUpdated).arg(replacements), false)
                                }
                            }
                        }
                    }

                    LazySurface {
                        id: trashView
                        anchors.fill: parent
                        // A view, not a dialog: created the first time the
                        // content stack shows it, and kept afterwards.
                        visible: root.trashActive
                        loadWhenShown: root.trashActive
                        surface: Component {
                            TrashView {
                                anchors.fill: parent
                                model: trashModel
                                headerColor: Theme.canvas
                                dpr: root.dpr

                                onRestoreRequested: function (ids) {
                                    root.restoreTrash(ids)
                                }
                                onRestoreToRequested: function (ids) {
                                    root.requestTrashRestoreTo(ids)
                                }
                                onPurgeRequested: function (ids) {
                                    root.requestTrashPurge(ids)
                                }
                                onEmptyRequested: root.requestEmptyTrash()
                                onPreviewRequested: function (item) {
                                    inspector.showTrash(item)
                                }
                                onContextRequested: function (id, originalParent, x, y) {
                                    root.showTrashRowMenu(id, originalParent, x, y)
                                }
                            }
                        }

                        // Reached from keyboard handlers that can fire before
                        // the surface has ever been shown.
                        readonly property int selectionCount: content !== null ? (content as TrashView).selectionCount : 0
                        function selectedIdList(): list<string> {
                            return content !== null ? (content as TrashView).selectedIdList() : [];
                        }
                        function clearSelection(): void {
                            if (content !== null)
                                (content as TrashView).clearSelection();
                        }
                        function takeFocus(): void {
                            if (content !== null)
                                (content as TrashView).takeFocus();
                        }
                    }

                    LazySurface {
                        id: settingsView
                        anchors.fill: parent
                        // A tab page, not a dialog: built the first time a
                        // settings tab shows, kept afterwards like the other
                        // surfaces. `activate` is the old panel `open()`: it
                        // (re)syncs the page's fields and lands on `page`.
                        visible: root.settingsActive
                        loadWhenShown: root.settingsActive
                        surface: Component {
                            SettingsPanel {
                                anchors.fill: parent
                                dark: root.dark
                                accent: root.accent
                                isMac: root.isMac
                                shortcutMap: root.shortcutMap
                                blurSupported: chrome.blurSupported
                                filePicker: dialogs
                            }
                        }

                        // Read from the Escape and open-settings shortcuts'
                        // `enabled`, which have to answer before the page
                        // has ever been built.
                        readonly property bool capturing: content !== null && (content as SettingsPanel).capturing
                        function activate(page: string): void {
                            const panel = instantiate() as SettingsPanel
                            if (panel !== null)
                                panel.show(page)
                        }
                        function takeFocus(): void {
                            if (content !== null)
                                (content as SettingsPanel).forceActiveFocus()
                        }
                    }

                    LazySurface {
                        id: overviewView
                        anchors.fill: parent
                        // Like the trash view: built the first time the content
                        // stack shows it, and kept afterwards. A session that
                        // restores straight into a folder never pays for it.
                        visible: root.overviewActive
                        loadWhenShown: root.overviewActive
                        surface: Component {
                            OverviewView {
                                anchors.fill: parent
                                model: overviewModelInstance
                                accent: root.accent
                                textColor: root.textColor
                                mutedColor: root.mutedColor
                                hairline: root.hairline
                                commandShortcut: root.shortcutDisplay("app.commandBar")
                                dpr: root.dpr

                                onOpenRequested: function (kind, path) {
                                    if (kind === "tag")
                                        root.searchTag(path)
                                    else if (kind === "file")
                                        Workspace.openPath(path)
                                    else
                                        root.navigate(path)
                                }
                                onCommandPaletteRequested: dialogs.openCommandPalette()
                            }
                        }

                        function takeFocus(): void {
                            if (content !== null)
                                (content as OverviewView).takeFocus()
                        }
                    }

                }

                // Built on first use, not with the window: see `terminalLoaded`.
                // Kept alive afterwards, like the shell it shows.
                //
                // §B2: the panel's show and hide travel its own height. The
                // panel keeps its full size underneath this clip, so the grid
                // is not resized — and the shell is not asked to redraw — on
                // every frame of the slide.
                Item {
                    id: terminalHost

                    readonly property bool wanted: root.folderActive && root.terminalActive
                    property real reveal: terminalHost.wanted ? 1 : 0

                    width: parent.width
                    height: Math.round(terminalHost.reveal * terminalLoader.height)
                    clip: true
                    visible: height > 0

                    Behavior on reveal {
                        enabled: Theme.motion
                        NumberAnimation {
                            duration: Theme.motionFor(terminalLoader.height,
                                                      terminalLoader.height)
                            easing.type: Easing.OutCubic
                        }
                    }

                    Loader {
                        id: terminalLoader
                        width: parent.width
                        active: root.terminalLoaded
                        sourceComponent: terminalPanelComponent
                    }
                }

                Component {
                    id: terminalPanelComponent

                    TerminalPanel {
                        id: terminalPanel
                        width: parent ? parent.width : 0
                        active: root.folderActive && root.terminalActive
                        heightLimit: contentColumn.height
                        tab: root.activeTab
                        dark: root.dark
                        material: root.material
                        onExited: {
                            fileList.takeFocus()
                        }
                        onHideRequested: {
                            root.terminalActive = false
                            if (root.actionList !== null)
                                root.actionList.takeFocus()
                            else
                                fileList.takeFocus()
                        }
                    }
                }
            }

            }

            /// The pane is a 1386-line column and is hidden until Ctrl+I, so
            /// it is built the first time it is shown instead of with the
            /// window (~96 ms per window in the qmlprofiler trace). Calls that
            /// arrive while it is hidden — clearing the selection on every
            /// navigation — are kept and replayed when it loads.
            ///
            /// Hosted as a right-anchored sibling of `bodyRow` (mirroring
            /// `sidebar`) so it slides over the listing during reveal while
            /// `contentColumn` holds one steady width until the animation lands.
            ShellInspector {
                id: inspector
                anchors.right: parent.right
                y: 0
                z: 27
                wanted: root.inspectorVisible
                    && (root.folderActive || root.trashActive)
                    && root.width >= Theme.bpExpanded
                maxWidth: parent.width * 0.5
                dark: root.dark
                accent: root.accent
                inTrash: root.trashActive
                occluded: root.modalOpen || inspector.reveal < 1
                listing: root.activeTab !== null ? root.activeTab.listing : null
                trashCount: trashModel.count
                onCloseRequested: {
                    root.inspectorVisible = false
                    root.inspectorUserClosed = true
                    if (root.trashActive)
                        trashView.takeFocus()
                    else
                        fileList.takeFocus()
                }
                onOpenRequested: function (path, isDir) {
                    root.acceptPreview(path, isDir)
                }
                onPropertiesRequested: function (path) {
                    root.openProperties(path)
                }
            }

            Rectangle {
                id: sidebarScrim
                anchors.fill: parent
                z: 33
                visible: root.sidebarModalMode && sidebar.reveal > 0.01
                color: Theme.scrim
                opacity: Math.max(0, Math.min(1, sidebar.reveal))

                MouseArea {
                    anchors.fill: parent
                    Accessible.role: Accessible.Button
                    Accessible.name: qsTr("关闭侧栏")
                    onClicked: root.narrowSidebarOpen = false
                }
            }

            Rectangle {
                id: sidebarDrawerShadow
                x: sidebar.x + sidebar.width
                y: 0
                width: 12
                height: parent.height
                z: 34
                visible: root.sidebarModalMode && sidebar.visible
                Accessible.ignored: true
                gradient: Gradient {
                    orientation: Gradient.Horizontal
                    GradientStop { position: 0; color: Theme.dark ? Qt.rgba(0, 0, 0, 0.36) : Qt.rgba(0, 0, 0, 0.14) }
                    GradientStop { position: 1; color: "transparent" }
                }
            }

            Sidebar {
                id: sidebar
                readonly property bool wanted: root.sidebarShown && !root.settingsActive
                property real reveal: sidebar.wanted ? 1 : 0
                readonly property int modalWidth: Math.min(root.sidebarTargetWidth,
                    Math.max(220, body.width - 56))
                x: root.sidebarModalMode ? Math.round((sidebar.reveal - 1) * width) : 0
                y: 0
                width: root.sidebarModalMode ? sidebar.modalWidth : sidebarSlot.width
                height: parent.height
                z: root.sidebarModalMode ? 35 : 5
                visible: root.sidebarModalMode ? sidebar.reveal > 0.01 : width > 0
                clip: !root.sidebarModalMode && width < root.sidebarTargetWidth

                Behavior on reveal {
                    enabled: Theme.motion
                    NumberAnimation {
                        duration: Theme.motionFor(root.sidebarTargetWidth,
                                                  root.sidebarTargetWidth)
                        easing.type: Easing.OutCubic
                    }
                }

                dark: root.dark
                material: root.material
                dpr: root.dpr
                activePath: root.activePath
                remoteActive: root.remoteLocation
                trashActive: root.trashActive
                trashCount: trashModel.count
                onNavigateRequested: function (path) {
                    root.navigate(path)
                    if (root.sidebarModalMode)
                        root.narrowSidebarOpen = false
                }
                onShelfCopyHereRequested: function (paths) {
                    if (root.activePath !== "" && !root.remoteLocation && paths.length > 0)
                        Workspace.transferEntries(paths, root.activePath, false)
                }
                onShelfMoveHereRequested: function (paths) {
                    if (root.activePath !== "" && !root.remoteLocation && paths.length > 0)
                        Workspace.transferEntries(paths, root.activePath, true)
                }
                onShelfCompressRequested: function (paths) {
                    if (root.activePath !== "" && !root.remoteLocation && paths.length > 0)
                        Workspace.compressEntries(paths, root.activePath, "zip", "")
                }
                onShelfBulkRenameRequested: function (paths) {
                    if (paths.length > 0)
                        dialogs.openBulkRename(paths)
                }
                onTrashRequested: {
                    root.openTrash()
                    if (root.sidebarModalMode)
                        root.narrowSidebarOpen = false
                }
                onTagActivated: function (name) {
                    root.searchTag(name)
                    if (root.sidebarModalMode)
                        root.narrowSidebarOpen = false
                }
                onSavedSearchActivated: function (id) {
                    root.applySavedSearch(id)
                    if (root.sidebarModalMode)
                        root.narrowSidebarOpen = false
                }
                onSavedSearchRemoveRequested: function (id) {
                    ExplorerPrefs.deleteSavedSearch(id)
                }
                onAddRequested: function (kind) {
                    if (kind === "cloud")
                        root.openCloudDialog()
                    else
                        root.openConnectDialog()
                    if (root.sidebarModalMode)
                        root.narrowSidebarOpen = false
                }
                onRestorePlacesRequested: Workspace.showAllPlaces()
                onMountRequested: function (device) {
                    Workspace.mountDrive(device)
                }
                onUnlockRequested: function (device, label) {
                    actionRouter.requestVolumeUnlock(device, label)
                }
                onContextRequested: function (kind, path, device, mounted, removable, volumeState, canLock, label, x, y) {
                    root.showSidebarMenu(kind, path, device, mounted, removable, volumeState, canLock, label, x, y)
                }
                /// §A5: the row's trailing quick action. It seeds the same
                /// context the row's menu would have left behind, so the verb
                /// runs through `runMenuAction` and the two entries cannot
                /// drift apart.
                onQuickActionRequested: function (id, path) {
                    root.contextBackgroundPath = ""
                    root.contextKind = "sidebar"
                    root.contextTab = null
                    root.contextList = null
                    root.contextPath = path
                    root.contextDevice = ""
                    root.contextIsDir = true
                    root.runMenuAction(id)
                }
                onDiscoveredActivated: function (protocol, host, port) {
                    dialogs.openConnectWith(protocol, host, port)
                    if (root.sidebarModalMode)
                        root.narrowSidebarOpen = false
                }
                onErrorRequested: function (message) {
                    toast.show(root.localizeBackend(message), true)
                }
            }

            // Visible M3 Desktop pane drag handles sitting over the 1 px seams.
            PaneDragHandle {
                id: sidebarHandle
                x: sidebar.width - 6
                height: parent.height
                live: root.sidebarShown && !root.settingsActive && !root.sidebarModalMode
                accessibleName: qsTr("调整侧栏宽度")
                tip: qsTr("拖动或使用左右方向键调整侧栏宽度，双击重置")
                currentWidth: ExplorerPrefs.sidebarWidth
                minWidth: Theme.sidebarMin
                maxWidth: Theme.sidebarMax
                defaultWidth: Theme.sidebarWidth
                onResized: function (nextWidth) {
                    ExplorerPrefs.setNumber("sidebarWidth", nextWidth)
                }
            }

            PaneDragHandle {
                id: inspectorHandle
                z: 28
                x: parent.width - inspector.width - 6
                height: parent.height
                live: root.inspectorVisible
                    && (root.folderActive || root.trashActive)
                    && root.width >= Theme.bpExpanded
                accessibleName: qsTr("调整检查器宽度")
                tip: qsTr("拖动或使用左右方向键调整检查器宽度，双击重置")
                currentWidth: ExplorerPrefs.previewWidth
                minWidth: Theme.inspectorMin
                maxWidth: Theme.inspectorMax
                defaultWidth: Theme.inspectorWidth
                inverted: true
                onResized: function (nextWidth) {
                    ExplorerPrefs.setNumber("previewWidth", nextWidth)
                }
            }
            // Floating contextual selection toolbar hovering centred over the
            // listing above the terminal drawer and persistent status bar.
            FloatingActionBar {
                id: floatingActionBar
                x: contentColumn.x + Math.round((contentColumn.width - width) / 2)
                y: Math.max(8, body.height - terminalHost.height - height
                    - (root.instantFilterVisible ? 56 : 14))
                z: 25
                availableWidth: contentColumn.width
                shown: root.actionActive
                count: root.actionCount
                sizeText: root.actionList !== null ? root.actionList.selectionSizeText : ""
                remote: root.actionList !== null ? root.actionList.remote : false
                clipboardReady: Workspace.clipboardMode !== ""
                    || ((root.actionList === null || !root.actionList.remote)
                        && Workspace.clipboardPastable)

                onActionRequested: function (id) { root.runActionBarAction(id) }
                onMenuRequested: function (kind, x, y) { root.openActionBarMenu(kind, x, y) }
                onClearRequested: {
                    if (root.actionList !== null)
                        root.actionList.clearSelection()
                }
            }

            // Material 2026 Wrapped floating task progress card for emptying
            // Trash, deleting, moving, copying, restoring, archiving, etc.
            TaskProgressCard {
                id: taskProgressCard
                x: Math.max(contentColumn.x + 12,
                            contentColumn.x + contentColumn.width - width - 16)
                y: Math.max(8,
                            body.height - terminalHost.height - height
                            - ((floatingActionBar.visible
                                || (root.trashActive && trashView.selectionCount > 0))
                                ? Theme.floatingBarClearance : 12))
                z: 26
                availableWidth: contentColumn.width
                onOpenQueueRequested: function (qx, qy) { dialogs.openTransferQueueAbove(qx, qy) }
            }
        }

        ShellStatusBar {
            id: statusBar
            width: parent.width
            chromeColor: root.chromeColor
            windowWidth: root.width
            taskCardShown: taskProgressCard.shown
            taskCardCollapsed: taskProgressCard.userCollapsed
            statusCenterShown: dialogs.statusCenterShown
            gitPanelShown: dialogs.gitPanelShown
            gitVisible: root.gitVisible
            gitBranch: root.gitListing !== null ? root.gitListing.gitBranch : ""
            gitDetached: root.gitListing !== null && root.gitListing.gitDetached
            folderActive: root.folderActive
            trashActive: root.trashActive
            filterActive: root.filterActive
            flattenActive: root.flattenActive
            remoteLocation: root.remoteLocation
            inspectorVisible: root.inspectorVisible
            terminalActive: root.terminalActive
            statusLabel: {
                if (root.activeTab === null)
                    return ""
                if (Workspace.operationActive
                        && (Workspace.progressTitle !== "" || Workspace.progressLabel !== ""))
                    return root.operationProgressText()
                if (root.overviewActive)
                    return overviewModelInstance.projectBusy
                        ? qsTr("查找项目…")
                        : (overviewModelInstance.loaded
                            ? overviewModelInstance.count + qsTr(" 个入口")
                            : qsTr("读取概览…"))
                if (root.trashActive) {
                    const bin = trashModel.loaded
                        ? root.localizeBackend(trashModel.status)
                        : qsTr("读取回收站…")
                    if (trashView.selectionCount > 0)
                        return bin + " · " + qsTr("已选 %n 项", "", trashView.selectionCount)
                    return bin
                }
                if (root.settingsActive)
                    return qsTr("更改会立即生效")
                if (root.searchActive) {
                    const search = root.searchMode === "content"
                        ? root.activeTab.contentSearch : root.activeTab.nameSearch
                    if (search.busy)
                        return root.searchMode === "content" ? qsTr("搜索文件内容…") : qsTr("搜索中…")
                    return search.status !== ""
                        ? root.localizeBackend(search.status) : qsTr("没有匹配项")
                }
                const listing = root.actionList !== null
                    ? root.actionList.activeModel() : root.activeTab.listing
                return root.listingSummary(listing)
            }
            onTaskCardExpandRequested: taskProgressCard.expand()
            onClearClipboardRequested: root.clearClipboard()
            onTransferQueueRequested: function (x, y) { dialogs.openTransferQueueAbove(x, y) }
            onStatusCenterRequested: function (x, y) { dialogs.openStatusCenterAbove(x, y) }
            onGitPanelRequested: function (x, y) { dialogs.openGitPanelAbove(x, y) }
            onFilterMenuRequested: function (x, y, w, h) { root.openFilterMenuAboveRect(x, y, w, h) }
            onToggleFlattenRequested: root.toggleFlatten()
            onToggleShelfRequested: root.toggleShelf()
            onToggleInspectorRequested: root.toggleInspector()
            onToggleTerminalRequested: root.toggleTerminal()
        }
    }
    }

    // The native resize border Windows gets from its hit test. Invisible there,
    // and only the six-pixel frame is interactive elsewhere.
    ResizeHandles {
        anchors.fill: parent
        window: root
        active: !root.useSystemTitlebar
    }

    // A tab dragged from any window. The platform's drag loop owns the pointer
    // and the preview; this area only records where the release landed, and the
    // source strip applies the reorder/merge after the loop returns. Recording
    // instead of moving keeps both tab lists untouched while the modal loop is
    // still running. The tab MIME type is the one `cpp/drag.cpp` advertises.
    DropArea {
        id: tabDropArea
        anchors.fill: parent
        z: 1000
        keys: ["application/x-dae-tab"]

        function draggedTab(drag: var): var {
            const payload = drag.getDataAsString("application/x-dae-tab")
            const split = payload.indexOf("\t")
            if (split < 0)
                return null
            const token = payload.substring(0, split)
            const metrics = ShellState.tabDragFor(token)
            const onStrip = drag.y >= topBar.y
                && drag.y < topBar.y + topBar.height
            return {
                "token": token,
                "index": parseInt(payload.substring(split + 1), 10),
                "onStrip": onStrip,
                "acceptable": token !== root.token || (onStrip && root.tabs.length > 1),
                "width": metrics !== null ? metrics.width : 0,
                "grabX": metrics !== null ? metrics.grabX : 0
            }
        }

        onEntered: function (drag) {
            const tab = draggedTab(drag)
            if (tab === null || !tab.acceptable) {
                topBar.clearDrop()
                drag.accepted = false
                return
            }
            drag.accept(Qt.MoveAction)
            topBar.showDrop(tab.onStrip ? drag.x : -1, tab.width, tab.grabX)
        }
        onPositionChanged: function (drag) {
            const tab = draggedTab(drag)
            if (tab === null || !tab.acceptable) {
                topBar.clearDrop()
                drag.accepted = false
                return
            }
            drag.accept(Qt.MoveAction)
            topBar.showDrop(tab.onStrip ? drag.x : -1, tab.width, tab.grabX)
        }
        onExited: topBar.clearDrop()
        onDropped: function (drop) {
            const tab = draggedTab(drop)
            if (tab === null || !tab.acceptable) {
                topBar.clearDrop()
                drop.accepted = false
                return
            }
            drop.accept(Qt.MoveAction)
            // Leave the gap in place while the source window applies the move
            // after the platform loop returns; the destination strips it when
            // it adopts the tab.
            const slot = tab.onStrip ? topBar.dropSlot : -1
            ShellState.recordTabDrop(tab.token, tab.index, root.token,
                                     drop.x, drop.y, tab.onStrip, slot)
        }
    }

    LazySurface {
        id: displayMenuSurface
        anchors.fill: parent
        surface: Component {
            DisplayMenu {
                anchors.fill: parent
                dark: root.dark
                accent: root.accent
                sidebarVisible: root.sidebarShown
                inspectorVisible: root.inspectorVisible
                terminalVisible: root.terminalActive
                flattenActive: root.flattenActive

                onToggleRequested: function (property) {
                    if (property === "sidebarVisible") {
                        root.toggleSidebar()
                    } else if (property === "inspectorVisible") {
                        root.toggleInspector()
                    } else if (property === "terminalVisible") {
                        root.toggleTerminal()
                    } else if (property === "flattenActive") {
                        root.toggleFlatten()
                    }
                }

                onActionRequested: function (id) {
                    if (id === "overview")
                        root.openOverview()
                }
            }
        }
    }

    LazySurface {
        id: filterMenuSurface
        anchors.fill: parent
        surface: Component {
            FilterMenu {
                anchors.fill: parent
                dark: root.dark
                accent: root.accent
                hiddenShortcut: root.shortcutDisplay("explorer.toggleHidden")
            }
        }
    }

    /// Bumped by every shell-command answer. The row menu is rebuilt in place
    /// when it lands, so the applications' rows appear under the pointer
    /// instead of on the next right-click.
    readonly property int shellCommandRevision: shellCommands.revision

    onShellCommandRevisionChanged: {
        if (!root.contextMenuShown)
            return
        if (root.contextKind === "row" && root.contextPath !== "")
            root.sharedMenu.replaceActions(root.rowMenuMore
                ? root.rowMoreMenuItems() : root.rowMenuItems())
        else if (root.contextKind === "empty")
            root.sharedMenu.replaceActions(root.emptyMenuItems(root.contextBackgroundReadOnly))
    }

    /// The open-with handlers land the same way: the submenu already shows
    /// "choose another app", and the applications' rows join it in place.
    Connections {
        target: openWithApps
        function onLoadedChanged(): void {
            if (openWithApps.loaded && root.contextMenuShown
                    && root.contextKind === "row" && root.contextPath !== "")
                root.sharedMenu.replaceActions(root.rowMenuMore
                    ? root.rowMoreMenuItems() : root.rowMenuItems())
        }
    }

    Connections {
        target: TagStore
        function onTagsChanged(paths: list<string>): void {
            root.syncTagsToLists(paths)
        }
        function onDefinitionsChanged(): void {
            root.syncTagDefinitions()
        }
    }

    /// One lazy menu host shared by the six homogeneous `Menu` roles
    /// (`more`, `tags`, `searchHistory`, `new`, `searchType`, `context`).
    LazySurface {
        id: sharedMenuSurface
        anchors.fill: parent
        surface: Component {
            Menu {
                id: sharedMenuItem
                anchors.fill: parent
                dark: root.dark
                vibrant: Theme.expressive
                    && (root.activeMenuKind === "new"
                        || root.activeMenuKind === "tags"
                        || root.activeMenuKind === "searchType")

                onActionTriggered: function (id) {
                    root.dispatchSharedMenuAction(id)
                }
                onShownChanged: {
                    if (!sharedMenuItem.shown && root.activeMenuKind === "context") {
                        root.expandedCrumbPath = ""
                        root.modalClosed()
                    }
                }
            }
        }
    }

    /// The installed apps' right-click commands. One model per window: the
    /// rows follow this window's selection, and a second window has its own.
    ShellCommandModel {
        id: shellCommands
    }

    /// The recommended handlers behind the Windows "Open with" submenu.
    OpenWithModel {
        id: openWithApps
    }

    ShellContextMenus {
        id: menuBuilder
        shell: root
        shellCommands: shellCommands
        openWithApps: openWithApps
        fileList: fileList
    }

    ShellTabController {
        id: tabController
        shell: root
        fileList: fileList
        inspector: inspector
        overviewModelInstance: overviewModelInstance
        overviewView: overviewView
        settingsView: settingsView
        tabComponent: tabComponent
        toast: toast
        topBar: topBar
        trashModel: trashModel
        trashView: trashView
    }

    ShellSearchController {
        id: searchController
        shell: root
        dialogs: dialogs
        inspector: inspector
        pathBar: pathBar
        searchFilterBar: searchFilterBar
        searchTimer: searchTimer
        toast: toast
    }

    ShellCommandManager {
        id: commandManager
        shell: root
        actionRouter: actionRouter
        dialogs: dialogs
        fileList: fileList
        toast: toast
    }

    ShellActionRouter {
        id: actionRouter
        shell: root
        commandManager: commandManager
        dialogs: dialogs
        fileList: fileList
        menuBuilder: menuBuilder
        openWithApps: openWithApps
        overviewView: overviewView
        pathBar: pathBar
        settingsView: settingsView
        shellCommands: shellCommands
        terminalLoader: terminalLoader
        toast: toast
        trashModel: trashModel
        trashRestoreFolderDialog: trashRestoreFolderDialog
        trashView: trashView
    }

    ShellDialogs {
        id: dialogs
        anchors.fill: parent
        z: 1000
        shell: root
        dark: root.dark
        accent: root.accent
        textColor: root.textColor
        mutedColor: root.mutedColor
        hairline: root.hairline
        isMac: root.isMac
        firstWindow: root.firstWindow
        folderActive: root.folderActive
        remoteLocation: root.remoteLocation
        scopePath: root.folderActive ? root.activePath : Workspace.homeDirectory
        shortcutMap: root.shortcutMap
        overviewModel: overviewModelInstance
        gitListing: root.gitListing
        captureWorkspaceSnapshot: root.captureWorkspaceSnapshotJson
        toast: toast
    }

    Toast {
        id: toast
        z: 1300
        // §7.5: centred on the content area — not the window — so a wide
        // sidebar or the inspector does not pull the bubble off the listing.
        x: contentColumn.mapToItem(parent, 0, 0).x
            + Math.round((contentColumn.width - width) / 2)
        anchors.bottom: parent.bottom
        anchors.bottomMargin: root.footerHeight + 8
            + ((root.actionActive || (root.trashActive && trashView.selectionCount > 0))
                ? (Theme.floatingBarHeight + 12) : 0)
        dark: root.dark

        onUndoRequested: Workspace.undo()
    }

    ShellShortcuts {
        id: shellShortcuts
        shell: root
        commandManager: commandManager
        dialogs: dialogs
        toast: toast
        settingsCapturing: settingsView.capturing
    }

    Component.onCompleted: {
        // First statement: everything above is instantiation, everything below
        // is the startup work this mark splits from it. See startup.rs.
        Startup.mark("qml-root-completed")
        ShellState.register(root.token, root)
        if (root.firstWindow) {
            ShellState.registerTabFactory(function () {
                return tabComponent.createObject(null)
            })
            let tearOffComponent = null
            ShellState.registerWindowFactory(function (properties) {
                if (tearOffComponent === null) {
                    tearOffComponent = Qt.createComponent(
                        "qrc:/qt/qml/dae/qml/TearOffWindow.qml",
                        Component.PreferSynchronous)
                }
                if (tearOffComponent === null || tearOffComponent.status !== Component.Ready) {
                    console.warn("dae: could not create a tab window: "
                                 + (tearOffComponent ? tearOffComponent.errorString() : "no component"))
                    return null
                }
                return tearOffComponent.createObject(null, properties)
            })
        }

        if (root.isLinux)
            chrome.applySystemTitlebar(root.useSystemTitlebar)
        if (!chrome.attach())
            console.warn("dae: native window attach failed")
        // A window created during a running operation starts with its current
        // progress rather than waiting for the next backend tick.
        root.syncTaskbarProgress()
        // The tab band is a client area of the caption. It can only be declared
        // once the window exists natively, so this runs after `attach` rather
        // than from the bar's own completion.
        topBar.pushCaptionBand()

        overviewModelInstance.setHiddenSections(ExplorerPrefs.hiddenHomeSections)
        root.syncToolbarOrder()

        if (root.firstWindow) {
            Workspace.startSystemWatch()
            // Shell-command warm-up runs from `activation::after_first_frame`
            // so COM activation does not compete with cold startup rendering.
            if (root.config !== null)
                root.startupPath = root.config.startupPath
        }
        root.applyBackdrop()
        if (!root.isMac && !root.isLinux)
            root.backdropAppliedBeforeShow = true

        // The sidebar shows the bin's count, so refresh immediately when
        // landing on the trash view; otherwise defer trash and initial clipboard
        // polling past the first frame.
        if (root.trashActive)
            trashModel.refresh()
        deferredStartupRefresh.start()

        if (root.initialTabs && root.initialTabs.length > 0) {
            root.tabs = root.initialTabs
            root.activeIndex = Math.max(0, Math.min(root.initialActive, root.tabs.length - 1))
        } else if (root.firstWindow && root.restoreSessionWindows()) {
            // Restored above: tabs, geometry and the split preference.
        } else {
            // The landing surface is the overview. A deep link or an explicit
            // command-line path is a request to open that folder, so only the
            // "recent"/"home" fallbacks land on the overview instead.
            const explicit = root.config !== null
                && (root.config.startupSource === "deepLink"
                    || root.config.startupSource === "commandLine")
            const path = explicit ? root.startupPath : ""
            const tab = root.createTab(path)
            if (tab !== null) {
                if (path === "") {
                    tab.openOverview()
                    // `openOverview` is the shortcut that also rebuilds the
                    // rows; the startup tab bypasses it, so refresh here too.
                    overviewModelInstance.refresh()
                }
                root.tabs = [tab]
                root.activeIndex = 0
            }
        }

        // A tab created with its path already set never fires the path-change
        // signal the layout sync listens for; without this a launch straight
        // into a folder started from the defaults and ignored that folder's
        // saved layout until the next navigation. Restored session tabs take
        // the same path.
        root.syncLayoutForActiveTab()

        if (root.activePath !== "")
            Workspace.recordRecent(root.activePath, true, false)


        root.applyRemotePolicy()
        root.applySplitPreference()
        root.visible = true
        root.activationReady = true
        ShellState.noteActive(root.token, root.active)
        // A second launch that arrived while this window was being built has
        // been waiting in the native list; apply it now that the starting tab
        // exists, so the first target reuses that tab instead of duplicating it.
        root.consumePendingActivation(false)
        FileChooser.ready()
        root.servePortalRequest()
    }

    Component.onDestruction: {
        ShellState.unregister(root.token)
        root.disposeTabs()
    }

    onClosing: {
        if (root.portalPickerId !== "") {
            const id = root.portalPickerId
            root.portalPickerId = ""
            if (!root.portalPickerAccepted)
                FileChooser.cancel(id)
            root.portalPickerAccepted = false
            root.clearPortalParent()
        }
        chrome.setTaskbarProgress("none", 0)
        // The record is built while the tabs still exist: `disposeTabs` below
        // kills their models, and a closed tab in the record would restore an
        // empty folder.
        const isLastWindow = ShellState.count() <= 1
        if (root.tabs.length > 0 && ExplorerPrefs.restoreSession)
            Session.saveWindow(root.token, JSON.stringify(root.sessionRecord()))
        else
            Session.removeWindow(root.token)
        if (isLastWindow) {
            if (ExplorerPrefs.restoreSession)
                Session.markClean()
            else
                Session.clear()
        }
        ShellState.unregister(root.token)
        root.disposeTabs()
        if (isLastWindow)
            Qt.quit()
        else if (!root.firstWindow)
            Qt.callLater(root.destroy)
    }

    Connections {
        target: Activation

        function onActivated(): void {
            if (!root.activationReady || ShellState.activationTarget() !== root)
                return
            root.consumePendingActivation(true)
        }
    }

    Connections {
        target: FileChooser

        function onRequested(): void {
            if (!root.activationReady || ShellState.activationTarget() !== root)
                return
            root.servePortalRequest()
        }

        function onDismissRequested(id: string): void {
            if (root.portalPickerId === "" || root.portalPickerId !== String(id))
                return
            root.portalPickerId = ""
            root.portalPickerAccepted = false
            root.clearPortalParent()
            if (dialogs.filePickerShown)
                dialogs.closeFilePicker()
        }
    }

    FolderDialog {
        id: templateFolderDialog
        title: qsTr("选择模板文件夹")

        onAccepted: root.applyTemplatesDirectory(root.localPath(selectedFolder))
    }

    FolderDialog {
        id: trashRestoreFolderDialog
        title: qsTr("选择还原目标文件夹")

        onAccepted: {
            const target = root.localPath(selectedFolder)
            const chosen = root.pendingTrashRestoreIds
            root.pendingTrashRestoreIds = []
            if (target !== "" && chosen.length > 0)
                Workspace.restoreTrashEntriesTo(chosen, target)
        }
        onRejected: root.pendingTrashRestoreIds = []
    }

    FileDialog {
        id: sshKeyFileDialog
        title: qsTr("选择 SSH 私钥文件")
        fileMode: FileDialog.OpenFile

        onAccepted: {
            const path = root.localPath(selectedFile)
            if (path !== "")
                dialogs.setConnectIdentityFile(path)
        }
    }

    FileDialog {
        id: rcloneConfigFileDialog
        title: qsTr("选择 rclone.conf 配置文件")
        fileMode: FileDialog.OpenFile

        onAccepted: {
            const path = root.localPath(selectedFile)
            if (path !== "")
                dialogs.loadConnectRcloneRemotes(path)
        }
    }

    Connections {
        target: root

        function onActivePathChanged(): void {
            if (root.closingDisposed)
                return
            // A path that changed under the editor (a tab switch, a navigate
            // from anywhere else) ends the edit: the text in it belongs to the
            // directory the user was on, not to the one now shown.
            root.pathEditing = false
            root.applyRemotePolicy()
        }

        function onSplitActiveIndexChanged(): void {
            if (root.closingDisposed)
                return
            root.splitPathEditing = false
            root.syncCompareToModels()
            Qt.callLater(function () {
                if (root && root.closingDisposed === false && typeof root.refreshCompareIfActive === "function")
                    root.refreshCompareIfActive(false)
            })
        }

        function onActiveTabChanged(): void {
            if (root.closingDisposed)
                return
            root.syncCompareToModels()
            Qt.callLater(function () {
                if (root && root.closingDisposed === false && typeof root.refreshCompareIfActive === "function")
                    root.refreshCompareIfActive(false)
            })
        }

        function onSplitActiveChanged(): void {
            if (root.closingDisposed)
                return
            if (!root.splitActive) {
                root.splitPathEditing = false
                if (CompareBridge.active)
                    CompareBridge.clear()
            } else {
                Qt.callLater(function () {
                    if (root && root.closingDisposed === false && typeof root.refreshCompareIfActive === "function")
                        root.refreshCompareIfActive(false)
                })
            }
        }

        function onTrashActiveChanged(): void {
            root.pathEditing = false
            if (root.trashActive) {
                root.terminalActive = false
                trashView.takeFocus()
            }
        }
    }
}
