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
    property bool dark: Appearance.theme === "dark"
        || (Appearance.theme === "system" && Workspace.systemDark)
    /// The material the native window actually drew, which may be `none` even
    /// when the user asked for a material this machine cannot composite.
    /// Children read this to choose solid or translucent chrome.
    readonly property string material: chrome.appliedMaterial
    /// Cmd on macOS, Ctrl elsewhere; also how a recorded binding is written.
    readonly property bool isMac: Qt.platform.os === "osx"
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

    property var tabs: []
    /// Tabs closed in this window, oldest first. Reopening pops the newest;
    /// the cap keeps a session's undo from growing without bound.
    property var closedTabs: []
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
    property bool terminalActive: false
    /// The terminal panel is built the first time the terminal is opened;
    /// nothing in the window needs it before that. This is not a startup win
    /// by itself (docs/qml-aot.md §14): the one-time font work its first
    /// `TerminalItem` used to pay simply moved to the first other text item.
    property bool terminalLoaded: false
    property bool sidebarVisible: true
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
    property var splitTabs: []
    property int splitActiveIndex: 0
    readonly property var splitTab: (splitActiveIndex >= 0
        && splitActiveIndex < splitTabs.length) ? splitTabs[splitActiveIndex] : null
    property real splitRatio: 0.5
    property bool splitFocused: false
    property bool syncNavigating: false
    property var archivePendingTab: null
    /// True while the second pane's locator shows its editor instead of the
    /// breadcrumb trail. The pane owns its own path, so it owns its own mode.
    property bool splitPathEditing: false
    /// True while the path bar shows its editor instead of the breadcrumb
    /// trail. Only the editor has a path to type into; the trail is the bar's
    /// normal shape.
    property bool pathEditing: false
    property string searchQuery: ""
    property string searchMode: "name"
    /// Whether the search field is out. It stays out while a query is live, so
    /// the results and the field that produced them never separate.
    property bool searchOpen: false
    property bool searchRegex: false
    property bool searchCase: false
    /// The content query's file filter, as the glob list the backend takes.
    property string searchFilter: ""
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
    property list<string> confirmTrashIds: []
    property string archiveMode: ""
    property string archiveTarget: ""
    property string archiveDestination: ""
    property string archiveFormat: ""
    property list<string> archivePaths: []
    /// True while the cloud dialog owns an in-flight browser round trip. If the
    /// user dismisses the dialog first, a late success only refreshes the
    /// sidebar instead of navigating away from what they are doing.
    property bool cloudPending: false

    readonly property var activeTab: (activeIndex >= 0 && activeIndex < tabs.length)
        ? tabs[activeIndex] : null
    readonly property string activePath: activeTab !== null ? activeTab.listing.path : ""
    /// The primary pane's Git view. The status bar and branch panel bind to the
    /// listing model because that model owns the repository the pane shows.
    readonly property DirectoryListModel gitListing: activeTab !== null ? activeTab.listing : null
    readonly property bool trashActive: activeTab !== null && activeTab.trash
    readonly property bool overviewActive: activeTab !== null && activeTab.overview
    readonly property bool settingsActive: activeTab !== null && activeTab.settings
    readonly property bool folderActive: activeTab !== null && activeTab.folder
    /// §B1: the M3 width class of this window, and the panel rules that hang
    /// off it. Compact and medium fold the sidebar away; extra-large has the
    /// room for the inspector and for a wider column.
    readonly property string widthClass: Theme.widthClass(root.width)
    readonly property bool narrowWindow: root.width < Theme.bpExpanded
    readonly property bool extraLargeWindow: root.width >= Theme.bpExtraLarge
    readonly property bool sidebarShown: root.sidebarVisible
        && (!root.narrowWindow || root.sidebarUserToggled)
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
    readonly property bool remoteLocation: folderActive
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
    readonly property bool searchActive: folderActive && searchQuery.trim().length > 0
    readonly property bool contentSearchActive: searchActive && searchMode === "content"
    readonly property bool splitActive: ExplorerPrefs.splitEnabled
        && folderActive && !searchActive
    readonly property bool flattenActive: activeTab !== null
        && activeTab.listing !== null && activeTab.listing.flattened
    /// Built on first use so single-pane windows pay no second FileList/Locator.
    property bool splitLoaded: splitActive
    onSplitActiveChanged: if (splitActive) splitLoaded = true
    readonly property var splitList: splitPaneLoader.item !== null
        // qmllint disable missing-property
        ? splitPaneLoader.item.list
        // qmllint enable missing-property
        : null
    readonly property var splitLocator: splitPaneLoader.item !== null
        // qmllint disable missing-property
        ? splitPaneLoader.item.locator
        // qmllint enable missing-property
        : null
    /// §11.4: F5/F6 only mean "send to the other pane" while both panes show a
    /// folder and no editor or dialog owns the keyboard. While they do, the
    /// configured refresh key stands down if it is one of those two keys.
    readonly property bool splitTransferActive: splitActive && !modalOpen
        && !pathEditing && !splitPathEditing
    /// The listing the footer's action bar acts on: the focused pane when
    /// split view is on, the primary one otherwise — the same rule a
    /// window-level shortcut follows.
    readonly property var actionList: (splitActive && splitFocused && splitList !== null)
        ? splitList : fileList
    readonly property int actionCount: actionList !== null ? actionList.selectionCount : 0
    /// The status strip stays pinned at `Theme.shellStatus`; selection actions
    /// float above the listing in `FloatingActionBar` so counts, Git branch,
    /// filters, transfers, and pane toggles never disappear when selecting.
    readonly property bool actionActive: folderActive && actionCount > 0
    readonly property int footerHeight: Theme.shellStatus
    /// The tab and list a context menu was opened from. `null` means the
    /// primary pane, which is also the only pane when split view is off.
    property var contextTab: null
    property var contextList: null
    readonly property bool searchBusy: activeTab === null ? false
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
    readonly property bool canGoBack: activeTab !== null && activeTab.canGoBack
    readonly property bool canGoForward: activeTab !== null && activeTab.canGoForward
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
            return qsTr("%1 项").arg(match[1])
        match = /^(\d+) items?$/.exec(text)
        if (match)
            return qsTr("%1 项").arg(match[1])
        match = /^Results: (\d+)( · Truncated)?$/.exec(text)
        if (match)
            return qsTr("%1 项结果").arg(match[1])
                + (match[2] ? " · " + qsTr("已截断") : "")
        match = /^Files: (\d+) · Matches: (\d+)( · Truncated)?$/.exec(text)
        if (match)
            return qsTr("%1 个文件 · %2 处匹配").arg(match[1]).arg(match[2])
                + (match[3] ? " · " + qsTr("已截断") : "")
        match = /^(\d+) changes?$/.exec(text)
        if (match)
            return qsTr("%1 项变更").arg(match[1])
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
        let text = qsTr("%1 项").arg(listing.loaded)
        if (listing.folders > 0)
            text += " · " + qsTr("%1 个文件夹").arg(listing.folders)
        if (listing.files > 0)
            text += " · " + qsTr("%1 个文件").arg(listing.files)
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
    /// (`M3Chip.qml`) rather than growing a third copy: outlined at rest, a
    /// filled container when on. A status chip's mark is its identity, so an
    /// active one keeps the mark and takes the strong weight instead of the
    /// check.
    component StatusChip: M3Chip {
        id: chip

        property bool checked: false

        signal activated()

        height: Theme.controlSm
        pill: true
        active: chip.checked
        checkWhenActive: false
        /// Keep the tab stop while it has focus: flipping the binding to false
        /// on the focused item is the one transition Qt refuses.
        activeFocusOnTab: chip.visible || chip.activeFocus
        onClicked: chip.activated()
    }

    Loader {
        id: configLoader
        active: root.firstWindow
        sourceComponent: Component {
            AppConfig {}
        }
    }

    readonly property var config: configLoader.item
    readonly property bool modalOpen: menu.shown || namePrompt.shown
        || commandPalette.shown
        || passwordDialog.shown || confirmDialog.shown
        || connectDialog.shown || cloudDialog.shown || openWithDialog.shown
        || updateDialog.shown || transferConflict.shown || transferQueue.shown
        || statusCenter.shown || gitPanel.shown || quickPreview.open
        || propertiesDialog.shown || bulkRenameDialog.shown || moveToDialog.shown
        || filePickerLayer.shown
        || locksmithDialog.shown || duplicateFinderDialog.shown || checksumDialog.shown
        || spaceAnalyzerDialog.shown || workspaceManagerDialog.shown
        // The toolbar and search-bar menus are overlays too: while one is
        // open, a click elsewhere dismisses it and no shortcut behind it runs.
        || displayMenu.shown || filterMenu.shown || moreMenu.shown || newMenu.shown
        || tagsMenu.shown || searchHistoryMenu.shown || searchTypeMenu.shown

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
    // a shipped launch leaves the timer stopped. The corpus directory passed
    // on the command line covers enumeration, the worker re-sort and the first
    // paint, but a profile also needs the paths only interaction reaches:
    // scrolling (delegate creation, tag requests), search, and the other view
    // modes. The step budget is ~9 s, well inside a 45 s training run.
    property int trainingStep: 0
    property string trainingViewMode: "list"
    Timer {
        id: trainingDriver
        interval: 900
        repeat: true
        running: chrome.trainingRun() && root.firstWindow && root.folderActive
        onTriggered: {
            const step = root.trainingStep
            root.trainingStep = step + 1
            switch (step % 10) {
            case 0:
                // Remember the preference the run started from; the last
                // step puts it back so a local training run does not rewrite
                // the user's own view mode.
                root.trainingViewMode = ExplorerPrefs.viewMode
                root.fileListScroll(0.4)
                break
            case 1:
                root.fileListScroll(0.75)
                break
            case 2:
                root.fileListScroll(0)
                break
            case 3:
                root.searchQuery = "entry-01"
                root.runSearch()
                break
            case 4:
                root.fileListScroll(0.5)
                break
            case 5:
                root.searchQuery = ""
                root.runSearch()
                break
            case 6:
                ExplorerPrefs.setString("viewMode", "grid")
                break
            case 7:
                root.fileListScroll(0.5)
                break
            case 8:
                ExplorerPrefs.setString("viewMode", "list")
                break
            case 9:
                ExplorerPrefs.setString("viewMode", root.trainingViewMode)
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
        if (active)
            Workspace.refreshClipboard()
    }

    function applyBackdrop() {
        chrome.applyMaterial(Appearance.windowMaterial, Appearance.blurEnabled, root.dark)
    }

    onDarkChanged: {
        if (chrome && chrome.attached)
            root.applyBackdrop()
    }

    // A hidden window may not have its native view yet (and macOS needs the
    // window to exist before the effect view can be inserted), so apply once
    // more when the window first becomes visible.
    onVisibleChanged: {
        if (visible && chrome && chrome.attached)
            root.applyBackdrop()
    }

    Connections {
        target: Appearance
        function onBlurEnabledChanged() {
            if (chrome && chrome.attached)
                root.applyBackdrop()
        }
        function onWindowMaterialChanged() {
            if (chrome && chrome.attached)
                root.applyBackdrop()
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

    function syncTaskbarProgress() {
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
    /// The landing page is per-window so its git scan and refresh lifetime
    /// follow the window; the command palette reads the same instance.
    OverviewModel {
        id: overviewModelInstance
    }

    /// The landing page reads the hidden-section list; the model drops names
    /// it does not know, so a stale preference cannot blank the page.
    Connections {
        target: ExplorerPrefs

        function onHiddenHomeSectionsChanged() {
            overviewModelInstance.setHiddenSections(ExplorerPrefs.hiddenHomeSections)
        }
        function onToolbarLeadingChanged() {
            root.syncToolbarOrder()
        }
        function onToolbarTrailingChanged() {
            root.syncToolbarOrder()
        }
        function onToolbarExtrasChanged() {
            root.syncToolbarOrder()
        }
    }

    Component {
        id: tabComponent
        Tab {}
    }

    // Loaded by URL rather than declared as a `TearOffWindow {}` component:
    // that type wraps this file, and a static reference both ways is a cycle
    // the QML engine refuses at load time. PreferSynchronous keeps the
    // `createObject` below returning a live window, which is what makes the
    // "close the source only after the new window exists" ordering work.
    function createWindow(properties) {
        const component = Qt.createComponent("qrc:/qt/qml/dae/qml/TearOffWindow.qml",
                                             Component.PreferSynchronous)
        if (component === null || component.status !== Component.Ready) {
            console.warn("dae: could not create a tab window: "
                         + (component ? component.errorString() : "no component"))
            return null
        }
        return component.createObject(null, properties)
    }

    function createTab(path) {
        const tab = tabComponent.createObject(null) as Tab
        if (tab === null)
            return null
        tab.listing.archivePasswordRequired.connect(function (target, message) {
            root.requestArchiveBrowsePassword(target, message, tab)
        })
        tab.listing.finishedChanged.connect(function () {
            if (tab.listing.finished && tab.listing.status === ""
                    && root.archivePendingTab === tab
                    && root.archiveMode === "browse"
                    && passwordDialog.shown) {
                passwordDialog.close()
                root.resetArchiveState()
                root.modalClosed()
            }
        })
        if (path && path.length > 0)
            tab.navigate(path)
        return tab
    }

    function insertTab(tab) {
        const next = root.tabs.slice()
        const at = Math.max(0, Math.min(root.activeIndex + 1, next.length))
        next.splice(at, 0, tab)
        root.tabs = next
        root.activeIndex = at
        root.applyRemotePolicy()
        root.focusActiveSurface()
    }

    function focusActiveSurface() {
        if (root.folderActive)
            Qt.callLater(fileList.takeFocus)
        else if (root.overviewActive)
            Qt.callLater(overviewView.takeFocus)
        else if (root.settingsActive)
            Qt.callLater(settingsView.takeFocus)
    }

    function addTab(path) {
        const tab = createTab(path !== undefined ? path : root.activePath)
        if (tab !== null)
            root.insertTab(tab)
    }

    /// §10.2's new tab: it lands on the folder the window is showing, not on
    /// the start page. A surface tab (overview or recycle bin) still knows its
    /// directory, so the new tab is a folder tab there too; only a window that
    /// has never shown a folder falls back to the home directory.
    function addTabHere() {
        const target = ExplorerPrefs.newTabTarget
        if (target === "overview") {
            const tab = createTab("")
            if (tab !== null) {
                tab.openOverview()
                overviewModelInstance.refresh()
                root.insertTab(tab)
                Qt.callLater(overviewView.takeFocus)
            }
            return
        }
        if (target === "home") {
            root.addTab(Workspace.homeDirectory)
            return
        }
        let path = root.activeTab !== null ? root.activeTab.listing.path : ""
        if (path === "")
            path = Workspace.homeDirectory
        root.addTab(path)
    }

    function addSurfaceTab(kind) {
        const tab = createTab("")
        if (tab === null)
            return
        if (kind === "overview")
            tab.openOverview()
        else if (kind === "trash")
            tab.openTrash()
        root.insertTab(tab)
    }

    /// Handles an external `dae://` open (or a second launch with paths).
    ///
    /// The window is brought back first, together with every tab it already
    /// had. Each target then either restores an existing tab (in any window)
    /// or becomes a new tab here; it never replaces what the user was viewing.
    function receiveActivation(paths, reveals, newWindows) {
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
    function servePortalRequest(): void {
        if (!root.activationReady || ShellState.activationTarget() !== root)
            return
        if (root.portalPickerId !== "" || filePickerLayer.shown)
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
        if (!Shell.focusWindow(root.token)) {
            if (root.visibility === Window.Minimized)
                root.showNormal()
            else if (!root.visible)
                root.show()
            root.raise()
            root.requestActivate()
        }
        filePickerLayer.pick({
            title: String(request.title || ""),
            mode: mode,
            multiple: request.multiple === true,
            nameFilters: Array.isArray(request.nameFilters) ? request.nameFilters : [],
            startFolder: String(request.currentFolder || ""),
            fileName: String(request.currentName || ""),
            filterIndex: typeof request.filterIndex === "number" ? request.filterIndex : 0,
            acceptLabel: String(request.acceptLabel || "")
        }, function (result) {
            root.portalPickerAccepted = true
            let paths = []
            if (Array.isArray(result))
                paths = result.map(function (value) { return String(value) })
            else if (typeof result === "string" && result !== "")
                paths = [String(result)]
            FileChooser.respond(id, JSON.stringify(paths))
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
            }
            root.servePortalRequest()
        })
    }

    /// The part of a tab a session record carries. Selections are not stored:
    /// a path in a history entry may not exist any more, and a restored
    /// selection would point at rows the new listing does not contain.
    function tabState(tab: var): var {
        if (tab === null)
            return null
        const back = []
        for (let index = 0; index < tab.backStack.length; index += 1)
            back.push(tab.backStack[index].path)
        const forward = []
        for (let index = 0; index < tab.forwardStack.length; index += 1)
            forward.push(tab.forwardStack[index].path)
        return {
            "surface": tab.surface,
            "path": tab.listing.path,
            "pinned": tab.pinned,
            "lockedRoot": tab.lockedRoot,
            "back": back,
            "forward": forward
        }
    }

    function historyEntryFor(path: string): var {
        return { "path": path, "selection": "", "anchor": "" }
    }

    function restoreTabState(tab: var, state: var): void {
        if (tab === null || !state)
            return
        tab.pinned = state.pinned === true
        tab.lockedRoot = state.lockedRoot ? String(state.lockedRoot) : ""
        if (state.surface === "trash") {
            tab.openTrash()
        } else if (state.surface === "overview") {
            tab.openOverview()
        } else if (state.surface === "settings") {
            tab.openSettings()
        } else if (state.surface === "space" && !state.path) {
            // Sessions from older versions may still name a removed space.
            // Fall back to the overview rather than leaving an empty tab.
            tab.openOverview()
        } else if (state.path) {
            tab.loadFolder(state.path, false)
        }
        const back = []
        const storedBack = state.back ? state.back : []
        for (let index = 0; index < storedBack.length; index += 1)
            back.push(root.historyEntryFor(storedBack[index]))
        tab.backStack = back
        const forward = []
        const storedForward = state.forward ? state.forward : []
        for (let index = 0; index < storedForward.length; index += 1)
            forward.push(root.historyEntryFor(storedForward[index]))
        tab.forwardStack = forward
    }

    function rememberClosed(tab: var): void {
        if (tab === null)
            return
        const entry = root.tabState(tab)
        if (entry === null)
            return
        const next = root.closedTabs.slice()
        next.push(entry)
        while (next.length > root.closedTabLimit)
            next.shift()
        root.closedTabs = next
    }

    function reopenClosedTab(): void {
        if (root.closedTabs.length === 0)
            return
        const entry = root.closedTabs[root.closedTabs.length - 1]
        root.closedTabs = root.closedTabs.slice(0, root.closedTabs.length - 1)
        const tab = root.createTab("")
        if (tab === null)
            return
        root.restoreTabState(tab, entry)
        root.insertTab(tab)
    }

    function duplicateTab(index: int): void {
        if (index < 0 || index >= root.tabs.length)
            return
        const tab = root.createTab("")
        if (tab === null)
            return
        root.restoreTabState(tab, root.tabState(root.tabs[index]))
        const next = root.tabs.slice()
        next.splice(index + 1, 0, tab)
        root.tabs = next
        root.activeIndex = index + 1
    }

    function toggleTabPin(index: int): void {
        if (index < 0 || index >= root.tabs.length)
            return
        root.tabs[index].pinned = !root.tabs[index].pinned
    }

    function toggleTabLock(index: int): void {
        if (index < 0 || index >= root.tabs.length)
            return
        const tab = root.tabs[index]
        if (tab === null || (!tab.locked && !tab.folder))
            return
        tab.toggleLock()
        toast.show(tab.locked
            ? qsTr("已锁定标签页根目录：%1").arg(root.displayNameOfPath(tab.lockedRoot))
            : qsTr("已解除标签页根目录锁定"), false)
    }

    /// Closes every tab except `index` and the pinned ones.
    function closeOtherTabs(index: int): void {
        if (index < 0 || index >= root.tabs.length)
            return
        const target = root.tabs[index]
        const kept = []
        for (let cursor = 0; cursor < root.tabs.length; cursor += 1) {
            const tab = root.tabs[cursor]
            if (cursor === index || tab.pinned) {
                kept.push(tab)
                continue
            }
            root.rememberClosed(tab)
            tab.dispose()
        }
        root.tabs = kept
        root.activeIndex = Math.max(0, kept.indexOf(target))
    }

    /// `direction` is -1 for the tabs to the left of `index`, +1 for the right.
    function closeTabsBeside(index: int, direction: int): void {
        if (index < 0 || index >= root.tabs.length)
            return
        const target = root.tabs[index]
        const kept = []
        for (let cursor = 0; cursor < root.tabs.length; cursor += 1) {
            const tab = root.tabs[cursor]
            const beyond = direction < 0 ? cursor < index : cursor > index
            if (!beyond || tab.pinned) {
                kept.push(tab)
                continue
            }
            root.rememberClosed(tab)
            tab.dispose()
        }
        root.tabs = kept
        root.activeIndex = Math.max(0, kept.indexOf(target))
    }

    function showTabSwitcherMenu(x: real, y: real): void {
        const entries = []
        for (let i = 0; i < root.tabs.length; i += 1) {
            const tab = root.tabs[i]
            if (!tab)
                continue
            entries.push({
                id: "tabSwitch:" + i,
                glyph: i === root.activeIndex ? "check" : "folder",
                label: tab.title,
                checked: i === root.activeIndex
            })
        }
        if (entries.length > 0)
            entries.push({ separator: true })
        entries.push({
            id: "tabNew",
            glyph: "plus",
            label: qsTr("新建标签页"),
            shortcut: root.chord("Mod+T")
        })
        if (root.closedTabs.length > 0) {
            entries.push({
                id: "tabReopen",
                glyph: "undo",
                label: qsTr("重新打开关闭的标签页"),
                shortcut: root.chord("Mod+Shift+T")
            })
        }
        const point = topBar.mapToItem(null, x, y)
        menu.openAt(point.x, point.y, entries)
    }

    function showTabMenu(index: int, x: real, y: real): void {
        if (index < 0 || index >= root.tabs.length)
            return
        root.tabMenuIndex = index
        const tab = root.tabs[index]
        const point = topBar.mapToItem(null, x, y)
        const items = [
            { id: "tabDuplicate", glyph: "copy", label: qsTr("复制标签页") },
            { id: "tabPin", glyph: "star",
              label: tab.pinned ? qsTr("取消固定") : qsTr("固定标签页") },
            { id: "tabLockRoot", glyph: tab.locked ? "check" : "branch",
              label: tab.locked ? qsTr("解除根目录锁定") : qsTr("锁定根目录"),
              enabled: tab.locked || tab.folder }
        ]
        if (tab.locked && tab.listing.path !== tab.lockedRoot)
            items.push({ id: "tabGoLockedRoot", glyph: "arrowUp", label: qsTr("回到锁定根目录") })
        items.push(
            { separator: true },
            { id: "tabClose", glyph: "close", label: qsTr("关闭标签页") },
            { id: "tabCloseOthers", glyph: "close", label: qsTr("关闭其他标签页"),
              enabled: root.tabs.length > 1 },
            { id: "tabCloseLeft", glyph: "chevronLeft", label: qsTr("关闭左侧标签页"),
              enabled: index > 0 },
            { id: "tabCloseRight", glyph: "chevronRight", label: qsTr("关闭右侧标签页"),
              enabled: index < root.tabs.length - 1 },
            { separator: true },
            { id: "tabReopen", glyph: "undo", label: qsTr("重新打开关闭的标签页"),
              shortcut: root.chord("Mod+Shift+T"),
              enabled: root.closedTabs.length > 0 }
        )
        menu.openAt(point.x, point.y, items)
    }

    /// The window's session record, written when it closes.
    function sessionRecord(): var {
        const tabs = []
        for (let index = 0; index < root.tabs.length; index += 1)
            tabs.push(root.tabState(root.tabs[index]))
        return {
            "token": root.token,
            "x": root.x,
            "y": root.y,
            "width": root.width,
            "height": root.height,
            "activeIndex": root.activeIndex,
            "splitEnabled": ExplorerPrefs.splitEnabled,
            "tabs": tabs
        }
    }

    /// Rebuilds the previous run's windows. Runs in the first window only, and
    /// consumes the document so a second window cannot restore it again.
    function restoreSessionWindows(): bool {
        if (!ExplorerPrefs.restoreSession)
            return false
        const raw = Session.take()
        if (!raw || raw === "")
            return false
        let document = null
        try {
            document = JSON.parse(raw)
        } catch (error) {
            return false
        }
        const records = document && document.windows ? document.windows : []
        if (records.length === 0)
            return false

        let restoredMain = false
        for (let index = 0; index < records.length; index += 1) {
            const record = records[index]
            const tabs = []
            for (let cursor = 0; cursor < record.tabs.length; cursor += 1) {
                const tab = root.createTab("")
                if (tab === null)
                    continue
                root.restoreTabState(tab, record.tabs[cursor])
                tabs.push(tab)
            }
            if (tabs.length === 0)
                continue

            const active = Math.max(0, Math.min(record.activeIndex, tabs.length - 1))
            if (!restoredMain) {
                // The record's token belonged to the previous run; this
                // window (or the one `createWindow` mints below) saves under a
                // fresh one, so the old record would linger as a duplicate.
                if (record.token && record.token !== root.token)
                    Session.removeWindow(record.token)
                root.tabs = tabs
                root.activeIndex = active
                ExplorerPrefs.setBool("splitEnabled", record.splitEnabled === true)
                if (record.width >= 480) {
                    root.width = record.width
                    root.height = record.height
                    // Wayland may ignore the position; the size still applies.
                    root.x = record.x
                    root.y = record.y
                }
                restoredMain = true
                continue
            }

            if (record.token)
                Session.removeWindow(record.token)
            const sibling = root.createWindow({
                "token": Shell.newToken(),
                "firstWindow": false,
                "initialTabs": tabs,
                "initialActive": active,
                "x": record.x,
                "y": record.y,
                "width": record.width,
                "height": record.height
            })
            if (sibling === null) {
                for (let cursor = 0; cursor < tabs.length; cursor += 1)
                    tabs[cursor].dispose()
            }
        }

        if (restoredMain) {
            if (Session.crashed)
                Qt.callLater(function () {
                    toast.show(qsTr("上次会话未正常退出，已恢复窗口与标签页"), false)
                })
        }
        return restoredMain
    }

    function closeTab(index: int): void {
        if (index < 0 || index >= root.tabs.length)
            return
        const closing = root.tabs[index]
        root.rememberClosed(closing)
        const next = root.tabs.slice()
        next.splice(index, 1)
        if (next.length === 0) {
            if (closing)
                closing.dispose()
            root.tabs = next
            root.close()
            return
        }
        root.tabs = next
        if (root.activeIndex > index)
            root.activeIndex -= 1
        else if (root.activeIndex === index)
            root.activeIndex = Math.min(index, next.length - 1)
        if (closing)
            closing.dispose()
    }

    function moveTab(from: int, to: int): void {
        if (from === to || from < 0 || from >= root.tabs.length || to < 0 || to >= root.tabs.length)
            return
        const next = root.tabs.slice()
        const tab = next.splice(from, 1)[0]
        next.splice(to, 0, tab)
        root.tabs = next
        if (root.activeIndex === from)
            root.activeIndex = to
        else if (from < root.activeIndex && to >= root.activeIndex)
            root.activeIndex -= 1
        else if (from > root.activeIndex && to <= root.activeIndex)
            root.activeIndex += 1
    }

    /// A tab's chip label: the directory name, with its parent in front when
    /// the pane shows the same name twice (§7.3.1). The second pane's strip
    /// uses it, because it cannot reach the primary strip's helper.
    function tabLabelOf(tab) {
        if (tab === null || tab === undefined)
            return ""
        const text = String(tab.title || "")
        const trimmed = text.replace(/[\\/]+$/, "")
        const cut = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf("\\"))
        const name = cut < 0 ? trimmed : trimmed.substring(cut + 1)
        if (name === "")
            return text
        for (let index = 0; index < root.splitTabs.length; index += 1) {
            const other = root.splitTabs[index]
            if (other === tab || other === null)
                continue
            const otherText = String(other.title || "").replace(/[\\/]+$/, "")
            const otherCut = Math.max(otherText.lastIndexOf("/"),
                                      otherText.lastIndexOf("\\"))
            if ((otherCut < 0 ? otherText : otherText.substring(otherCut + 1)) === name) {
                const parentCut = Math.max(trimmed.lastIndexOf("/"),
                                           trimmed.lastIndexOf("\\"))
                const parent = parentCut < 0 ? ""
                    : String(tab.title).substring(0, parentCut).replace(/[\\/]+$/, "")
                const parentName = parent.substring(Math.max(
                    parent.lastIndexOf("/"), parent.lastIndexOf("\\")) + 1)
                return parentName === "" ? name : parentName + " · " + name
            }
        }
        return name
    }

    function cycleTab(delta: int): void {
        if (root.tabs.length < 2)
            return
        root.activeIndex = (root.activeIndex + delta + root.tabs.length) % root.tabs.length
    }

    /// Receives a tab from another window's drag. `localX` is in this window's
    /// logical coordinates; `slot` is the insertion point the strip previewed,
    /// or -1 when the drop landed off the strip.
    function adoptTab(tab, localX, slot) {
        if (!tab)
            return
        topBar.clearDrop()
        const next = root.tabs.slice()
        let at = (typeof slot === "number" && slot >= 0)
            ? slot : topBar.indexAt(localX)
        if (at < 0 || at > next.length)
            at = next.length
        next.splice(at, 0, tab)
        root.tabs = next
        root.activeIndex = at
        root.requestActivate()
        if (Shell.focusWindow(root.token)) {}
    }

    /// Creates the gate-4 window and moves this tab into it. The source window
    /// closes only after the new one exists, so quitting on the last window
    /// closed cannot race the tear-off.
    function detachTab(index, globalX, globalY) {
        if (index < 0 || index >= root.tabs.length)
            return
        const tab = root.tabs[index]
        const next = root.tabs.slice()
        next.splice(index, 1)
        const sourceEmpty = next.length === 0
        root.tabs = next
        if (!sourceEmpty)
            root.activeIndex = Math.min(index, next.length - 1)

        const window = root.createWindow({
            "token": Shell.newToken(),
            "firstWindow": false,
            "initialTabs": [tab],
            "initialActive": 0,
            "x": Math.round(globalX - 90),
            "y": Math.round(globalY - 18),
            "width": root.width,
            "height": root.height
        })
        if (window === null) {
            const restored = root.tabs.slice()
            restored.splice(index, 0, tab)
            root.tabs = restored
            root.activeIndex = index
            return
        }
        if (sourceEmpty)
            root.close()
    }

    function dropTabOnWindow(index, token, targetLocalX, slot) {
        if (index < 0 || index >= root.tabs.length)
            return
        const target = ShellState.windowFor(token)
        if (target === null) {
            root.detachTab(index, Shell.cursorLogicalX(), Shell.cursorLogicalY())
            return
        }
        const tab = root.tabs[index]
        const next = root.tabs.slice()
        next.splice(index, 1)
        const sourceEmpty = next.length === 0
        root.tabs = next
        if (!sourceEmpty)
            root.activeIndex = Math.min(index, next.length - 1)
        target.adoptTab(tab, targetLocalX,
                        typeof slot === "number" ? slot : -1)
        if (sourceEmpty)
            root.close()
    }

    function newWindowAt(path) {
        return root.createWindow({
            "token": Shell.newToken(),
            "firstWindow": false,
            "startupPath": path || root.activePath,
            "x": Math.round(root.x + 32),
            "y": Math.round(root.y + 32),
            "width": root.width,
            "height": root.height
        })
    }

    function isRemotePath(path: string): bool {
        // `archive:` has no `//` of its own, so it gets its own test: the
        // container is local, but the view inside is read-only and rides the
        // remote gating.
        return /^(smb|sftp|ftp|webdav|webdavs|cloud):\/\//i.test(path || "")
            || /^archive:/i.test(path || "")
    }

    /// Local-only surfaces are switched off when the active tab moves to a
    /// network backend. An already running terminal is hidden, not killed:
    /// hiding was never closing, and it keeps its local working directory.
    function applyRemotePolicy(): void {
        if (!root.remoteLocation)
            return
        root.terminalActive = false
        root.searchOpen = false
        root.resetSearchState()
        root.searchMode = "name"
    }

    function syncOppositePane(prevPath: string, nextPath: string, targetTab: var): void {
        if (!ExplorerPrefs.syncBrowsing || root.syncNavigating
                || !root.splitActive || targetTab === null
                || prevPath === "" || nextPath === "" || prevPath === nextPath)
            return
        const targetPath = targetTab.listing.path
        if (targetPath === "")
            return
        let synced = ""
        if (nextPath === root.parentOf(prevPath))
            synced = Workspace.resolveSyncPath(targetPath, "", true)
        else if (root.parentOf(nextPath) === prevPath)
            synced = Workspace.resolveSyncPath(targetPath, root.displayNameOfPath(nextPath), false)
        if (synced === "" || synced === targetPath)
            return
        root.syncNavigating = true
        try {
            if (targetTab === root.splitTab)
                root.navigateSplit(synced)
            else if (targetTab === root.activeTab)
                root.navigate(synced)
        } finally {
            root.syncNavigating = false
        }
    }

    function syncCompareToModels(): void {
        if (root.activeTab !== null && root.activeTab.listing !== null) {
            root.activeTab.listing.setCompareState(
                CompareBridge.active,
                CompareBridge.diffOnly,
                CompareBridge.leftStatusesJson
            )
        }
        if (root.splitTab !== null && root.splitTab.listing !== null) {
            root.splitTab.listing.setCompareState(
                CompareBridge.active,
                CompareBridge.diffOnly,
                CompareBridge.rightStatusesJson
            )
        }
    }

    function refreshCompareIfActive(force: bool): void {
        if (!CompareBridge.active)
            return
        if (!root.splitActive || root.activeTab === null || root.splitTab === null) {
            CompareBridge.clear()
            return
        }
        const leftPath = root.activePath
        const rightPath = root.splitTab.listing.path
        if (leftPath === "" || rightPath === "") {
            CompareBridge.clear()
            return
        }
        if (force || leftPath !== CompareBridge.leftRoot || rightPath !== CompareBridge.rightRoot)
            CompareBridge.compare(leftPath, rightPath, CompareBridge.checkHashes)
        else
            root.syncCompareToModels()
    }

    function toggleCompareDirectories(): void {
        if (!root.splitActive || root.activeTab === null || root.splitTab === null) {
            toast.show(qsTr("请先开启分屏以对比左右目录"), false)
            return
        }
        if (CompareBridge.active) {
            CompareBridge.clear()
            return
        }
        if (root.activePath === "" || root.splitTab.listing.path === "")
            return
        CompareBridge.compare(root.activePath, root.splitTab.listing.path, CompareBridge.checkHashes)
    }

    function swapSplitPanes(): void {
        if (!root.splitActive || root.activeTab === null || root.splitTab === null)
            return
        const leftPath = root.activePath
        const rightPath = root.splitTab.listing.path
        if (leftPath === "" || rightPath === "" || leftPath === rightPath)
            return
        const prevSync = root.syncNavigating
        root.syncNavigating = true
        try {
            root.activeTab.navigate(rightPath)
            root.splitTab.navigate(leftPath)
        } finally {
            root.syncNavigating = prevSync
        }
        root.applyRemotePolicy()
        root.refreshCompareIfActive(false)
    }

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
        Qt.callLater(locator.focusAddress)
    }

    /// The split pane keeps its own trail: navigating it never moves the
    /// primary tab, unless synchronized browsing is toggled on.
    function navigateSplit(path: string): void {
        if (root.splitTab === null || !path || path.length === 0)
            return
        const prevPath = root.splitTab.listing.path
        root.splitTab.navigate(path)
        Workspace.recordRecent(path, true, false)
        root.syncOppositePane(prevPath, path, root.activeTab)
        root.refreshCompareIfActive(false)
        Qt.callLater(function () {
            if (root.splitList !== null)
                root.splitList.takeFocus()
        })
    }

    function goUpSplit(): void {
        if (root.splitTab === null)
            return
        const parent = root.parentOf(root.splitTab.listing.path)
        if (parent !== "")
            root.navigateSplit(parent)
    }

    function ensureSplitTab(): void {
        root.splitLoaded = true
        if (root.splitTabs.length === 0) {
            const tab = root.createTab(root.activePath)
            if (tab === null)
                return
            root.splitTabs = [tab]
            root.splitActiveIndex = 0
        } else if (root.splitTab !== null && root.splitTab.listing.path === ""
                && root.activePath !== "") {
            root.splitTab.navigate(root.activePath)
        }
    }

    /// The second pane's `+`: a new tab at the same directory, like the
    /// primary strip's plus.
    function splitAddTab() {
        if (!root.splitActive)
            return
        const tab = root.createTab(root.splitTab !== null
            ? root.splitTab.listing.path : root.activePath)
        if (tab === null)
            return
        const next = root.splitTabs.slice()
        next.push(tab)
        root.splitTabs = next
        root.splitActiveIndex = next.length - 1
        root.splitFocused = true
        Qt.callLater(function () {
            if (root.splitList !== null)
                root.splitList.takeFocus()
        })
    }

    function splitSelectTab(index) {
        if (index < 0 || index >= root.splitTabs.length)
            return
        root.splitActiveIndex = index
        root.splitPathEditing = false
        root.splitFocused = true
        Qt.callLater(function () {
            if (root.splitList !== null)
                root.splitList.takeFocus()
        })
    }

    function splitCloseTab(index) {
        if (index < 0 || index >= root.splitTabs.length)
            return
        const closing = root.splitTabs[index]
        const next = root.splitTabs.slice()
        next.splice(index, 1)
        // A pane with no tabs is a pane with nothing to show: split view ends
        // with its last tab, exactly like a window.
        if (next.length === 0) {
            if (closing)
                closing.dispose()
            root.splitTabs = []
            root.splitActiveIndex = 0
            root.splitFocused = false
            ExplorerPrefs.setBool("splitEnabled", false)
            return
        }
        root.splitTabs = next
        if (root.splitActiveIndex >= next.length)
            root.splitActiveIndex = next.length - 1
        else if (root.splitActiveIndex > index)
            root.splitActiveIndex -= 1
        if (closing)
            closing.dispose()
    }

    /// One way out of split view for the header, the menu and the keyboard.
    /// It leaves focus on the primary listing instead of a disposed pane.
    function closeSplitView() {
        if (!root.splitActive)
            return
        root.splitFocused = false
        ExplorerPrefs.setBool("splitEnabled", false)
        Qt.callLater(fileList.takeFocus)
    }

    function applySplitPreference() {
        if (ExplorerPrefs.splitEnabled) {
            root.ensureSplitTab()
            return
        }
        for (let index = 0; index < root.splitTabs.length; index += 1) {
            if (root.splitTabs[index])
                root.splitTabs[index].dispose()
        }
        root.splitTabs = []
        root.splitActiveIndex = 0
        root.splitPathEditing = false
        root.splitFocused = false
    }

    function navigatePane(tab, path) {
        if (tab === null)
            root.navigate(path)
        else
            root.navigateSplit(path)
    }

    /// §11.4: F5 copies the active pane's selection to the other pane's
    /// directory and F6 moves it. The in-app clipboard is the transfer
    /// mechanism the rest of the shell already uses, so a remote destination
    /// behaves exactly like Paste.
    function transferToOtherPane(mode) {
        if (!root.splitActive || root.splitTab === null)
            return
        const source = root.splitFocused && root.splitList !== null ? root.splitList : fileList
        const destinationTab = root.splitFocused ? root.activeTab : root.splitTab
        const destination = destinationTab !== null ? destinationTab.listing.path : ""
        const paths = source.selectedPathList()
        if (destination === "" || paths.length === 0)
            return
        if (source.tab !== null && source.tab.listing.path === destination)
            return
        Workspace.setClipboard(mode, paths)
        Workspace.pasteInto(destination)
        toast.show(mode === "cut"
            ? qsTr("正在移动到 %1").arg(destination)
            : qsTr("正在复制到 %1").arg(destination))
    }

    Connections {
        target: ExplorerPrefs
        function onSplitEnabledChanged() {
            root.applySplitPreference()
        }
    }

    function openTrash() {
        if (root.activeTab === null || root.modalOpen)
            return
        root.pathEditing = false
        root.resetSearchState()
        inspector.showPaths([])
        root.activeTab.openTrash()
        trashModel.refresh()
        Qt.callLater(trashView.takeFocus)
    }

    /// Opens the landing page. The model's cheap sections rebuild synchronously
    /// so the page is usable in the same event; the project scan fills in later.
    function openOverview() {
        if (root.activeTab === null || root.modalOpen)
            return
        root.pathEditing = false
        root.resetSearchState()
        inspector.showPaths([])
        root.activeTab.openOverview()
        overviewModelInstance.refresh()
        Qt.callLater(overviewView.takeFocus)
    }

    /// Settings is a tab of its own, the way Chrome's `chrome://settings` is:
    /// one per window, and re-opening it activates the tab that is already
    /// there instead of stacking copies. `page` names the sub-page to land
    /// on; without one it is the main page, and merely re-pressing the
    /// shortcut while already on it leaves the sub-page (and any field being
    /// edited there) alone.
    function openSettingsTab(page) {
        const targetPage = page ? String(page) : "general"
        for (let index = 0; index < root.tabs.length; index += 1) {
            const tab = root.tabs[index]
            if (tab !== null && tab.settings) {
                if (root.activeIndex === index && !page) {
                    settingsView.takeFocus()
                    return
                }
                root.activeIndex = index
                settingsView.activate(targetPage)
                return
            }
        }
        const tab = root.createTab("")
        if (tab === null)
            return
        tab.openSettings()
        root.insertTab(tab)
        settingsView.activate(targetPage)
    }

    function trashTargetIds() {
        const ids = trashView.selectedIdList()
        if (ids.length > 0)
            return ids
        return root.contextTrashId !== "" ? [root.contextTrashId] : []
    }

    function restoreTrash(ids: list<string>): void {
        if (ids.length === 0 || Workspace.busy)
            return
        trashView.clearSelection()
        Workspace.restoreTrashEntries(ids)
    }

    function requestTrashPurge(ids: list<string>): void {
        if (ids.length === 0 || Workspace.busy)
            return
        root.confirmMode = "purge"
        root.confirmTrashIds = ids
        confirmDialog.open(qsTr("永久删除这些项目？"),
                           ids.length + qsTr(" 个项目将被永久删除，无法恢复。"),
                           qsTr("永久删除"), true)
    }

    /// A network entry has no path through the local recycle bin, so Delete
    /// asks before permanently deleting it instead of calling the trash.
    function requestRemoteDelete(paths: list<string>): void {
        if (paths.length === 0 || Workspace.busy)
            return
        root.confirmMode = "remoteDelete"
        root.confirmTrashIds = paths
        confirmDialog.open(qsTr("永久删除这些项目？"),
                           paths.length + qsTr(" 个远程项目无法移入回收站，将被永久删除。"),
                           qsTr("永久删除"), true)
    }

    function requestTrash(paths: list<string>): void {
        if (paths.length === 0 || Workspace.busy)
            return
        if (root.remoteLocation) {
            root.requestRemoteDelete(paths)
            return
        }
        if (ExplorerPrefs.confirmTrash) {
            root.confirmMode = "trash"
            root.confirmTrashIds = paths
            confirmDialog.open(qsTr("移到回收站？"),
                               qsTr("确定要将选中的 %1 个项目移到回收站吗？").arg(paths.length),
                               qsTr("移到回收站"), false)
            return
        }
        Workspace.trashEntries(paths)
        root.announceUndoable(paths.length > 1
            ? qsTr("已将 %1 项移到回收站").arg(paths.length)
            : qsTr("已移到回收站"))
    }

    function requestPermanentDelete(paths: list<string>): void {
        if (paths.length === 0 || Workspace.busy)
            return
        if (ExplorerPrefs.confirmDelete) {
            root.confirmMode = "permanentDelete"
            root.confirmTrashIds = paths
            confirmDialog.open(qsTr("永久删除这些项目？"),
                               paths.length + qsTr(" 个项目将被永久删除，无法恢复。"),
                               qsTr("永久删除"), true)
            return
        }
        Workspace.deleteEntries(paths)
    }

    function requestEmptyTrash(): void {
        if (Workspace.busy)
            return
        root.confirmMode = "empty"
        root.confirmTrashIds = []
        confirmDialog.open(qsTr("清空回收站？"),
                           qsTr("回收站中的 ") + trashModel.count + qsTr(" 个项目将被永久删除，无法恢复。"),
                           qsTr("清空回收站"), true)
    }

    function acceptConfirm(): void {
        const mode = root.confirmMode
        const ids = root.confirmTrashIds
        root.confirmMode = ""
        root.confirmTrashIds = []
        if (mode === "purge") {
            trashView.clearSelection()
            Workspace.deleteTrashEntries(ids)
        } else if (mode === "empty") {
            trashView.clearSelection()
            Workspace.emptyTrash()
        } else if (mode === "remoteDelete" || mode === "permanentDelete") {
            Workspace.deleteEntries(ids)
        } else if (mode === "trash") {
            Workspace.trashEntries(ids)
            root.announceUndoable(ids.length > 1
                ? qsTr("已将 %1 项移到回收站").arg(ids.length)
                : qsTr("已移到回收站"))
        }
        root.modalClosed()
    }

    function resetSearchState(): void {
        searchTimer.stop()
        for (let index = 0; index < root.tabs.length; index += 1) {
            if (root.tabs[index])
                root.tabs[index].cancelSearch()
        }
        root.searchQuery = ""
        root.searchRegex = false
        root.searchCase = false
        root.searchFilter = ""
        root.searchType = "all"
        root.setSearchText("")
    }

    function openSearch() {
        if (!root.folderActive || root.remoteLocation)
            return
        // One frame, one mode: entering search takes the locator out of the
        // path editor.
        root.pathEditing = false
        root.searchOpen = true
        // The field is only focusable once the mode has been laid out;
        // focusing a hidden item silently does nothing.
        Qt.callLater(root.focusSearchField)
    }

    /// Escape, or the icon again: drop the query *and* the field, because
    /// leaving a live query with no field would strand the results on screen.
    function closeSearch() {
        if (root.searchQuery !== "")
            root.acceptSearchText("")
        root.searchOpen = false
        root.focusActiveSurface()
    }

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
            { model: root.toolbarLeadingItems, repeater: leadingToolbarRepeater },
            { model: root.toolbarTrailingItems, repeater: trailingToolbarRepeater }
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
        const repeater = group === "leading" ? leadingToolbarRepeater : trailingToolbarRepeater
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

    // The three menus the toolbar owns. They anchor to the live delegate so a
    // reordered or missing action cannot make a shortcut point at nothing.
    function openDisplayMenu(): void {
        const anchor = root.toolbarItem("view")
        if (anchor === null)
            return
        const point = anchor.mapToItem(null, 0, 0)
        displayMenu.openAbove(point.x + anchor.width - 292, point.y)
    }

    function openFiltersMenu(): void {
        const anchor = root.toolbarItem("more")
        if (anchor === null)
            return
        const point = anchor.mapToItem(null, 0, 0)
        filterMenu.openAbove(point.x + anchor.width - 252, point.y)
    }

    function openMoreMenu(): void {
        const anchor = root.toolbarItem("more")
        if (anchor === null)
            return
        const point = anchor.mapToItem(null, 0, 0)
        moreMenu.openAt(point.x + anchor.width - 226, point.y, root.moreMenuItems())
    }

    /// The search field lives in the locator now, so the shell reaches it
    /// directly instead of through the toolbar model (proposal §7.2).
    function setSearchText(value) {
        locator.setSearchText(value)
    }

    function focusSearchField() {
        locator.focusSearch()
    }

    /// `Image.source` wants a URL, and the stored preference is a native path
    /// from a file dialog. Windows drive paths need the third slash; a POSIX
    /// path already supplies it.
    function backgroundImageSource(path) {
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
    function announceUndoable(message) {
        toast.show(message, false, true)
    }

    /// §10.5: the clipboard chip is the one control that can drop what a menu
    /// put there. It clears the in-app clipboard, which is the one dae pastes
    /// from; the system clipboard belongs to the OS and is left alone.
    function clearClipboard() {
        Workspace.clearClipboard()
        toast.show(qsTr("已清空剪贴板"), false)
    }

    function acceptSearchText(value) {
        root.searchQuery = value
        root.scheduleSearch()
    }

    function scheduleSearch() {
        if (root.searchActive)
            searchTimer.restart()
        else
            root.runSearch()
    }

    /// The field's trailing chip is the one entry point now (§A3): the field
    /// types and the filter row narrows, so a mode cannot be switched by two
    /// different controls that disagree about which one is lit.
    function setSearchMode(mode) {
        if (mode === "content" && root.remoteLocation) {
            toast.show(qsTr("内容搜索只支持本地目录"), false)
            return
        }
        if (root.searchMode === mode)
            return
        root.searchMode = mode
        if (root.searchActive)
            searchTimer.restart()
    }

    function setSearchType(id) {
        if (root.searchType === id && root.searchFilter === searchFilterBar.typeGlob(id))
            return
        root.searchType = id
        root.searchFilter = searchFilterBar.typeGlob(id)
        if (root.searchActive)
            searchTimer.restart()
    }

    function searchTypeMenuItems() {
        const options = searchFilterBar.typeOptions
        const items = []
        for (let index = 0; index < options.length; index += 1)
            items.push({ id: options[index].id,
                         glyph: options[index].glyph,
                         label: options[index].label,
                         checked: root.searchType === options[index].id })
        return items
    }

    function searchHistoryItems() {
        const entries = root.searchHistoryEntries
        const items = []
        for (let index = 0; index < entries.length; index += 1)
            items.push({ id: "history:" + index, label: entries[index], glyph: "search" })
        if (items.length === 0)
            items.push({ id: "history:none", label: qsTr("尚无搜索历史"), enabled: false })
        items.push({ separator: true })
        items.push({ id: "history:clear", label: qsTr("清除历史"), danger: true })
        return items
    }

    function runHistoryEntry(id) {
        const value = id.substring("history:".length)
        if (value === "clear") {
            ExplorerPrefs.clearSearchHistory()
            return
        }
        if (value === "none")
            return
        const index = parseInt(value, 10)
        const entries = root.searchHistoryEntries
        if (isNaN(index) || index < 0 || index >= entries.length)
            return
        root.openSearch()
        root.searchMode = "name"
        root.setSearchText(entries[index])
        root.acceptSearchText(entries[index])
    }

    /// A tag is a fact about the disk, not about the open folder, so its
    /// search runs over every local volume with the tag filter already typed.
    function searchTag(name: string): void {
        if (root.remoteLocation)
            return
        if (!root.folderActive) {
            // The overview has no listing to search in; open the folder the
            // tab came from first, then run the tag search there.
            root.navigate(root.activePath)
        }
        const query = "tag:" + name
        root.openSearch()
        root.searchMode = "name"
        root.searchScope = "all"
        root.setSearchText(query)
        root.acceptSearchText(query)
    }

    /// The status bar's 标签 entry. With no selection the useful action is to
    /// find files carrying a tag, which is exactly what `searchTag` does; with
    /// a selection the row menu owns toggling, so this stays a filter door.
    function openTagsMenu(anchor: Item): void {
        let tags = []
        try {
            tags = JSON.parse(TagStore.tagsJson)
        } catch (error) {
            tags = []
        }
        const items = []
        for (let index = 0; index < tags.length; index += 1)
            items.push({ id: "tag:" + tags[index].name, label: tags[index].name })
        if (items.length === 0)
            items.push({ id: "tag:none", label: qsTr("尚无标签"), enabled: false })
        tagsMenu.actions = items
        const point = anchor.mapToItem(null, 0, 0)
        tagsMenu.openAbove(point.x, point.y)
    }

    /// The filter row's "保存" chip. The name comes from the shell's one-line
    /// prompt; the query and its settings are read from the live bar, so what
    /// is stored is what produced the results on screen.
    function requestSaveSearch(): void {
        const query = root.searchQuery.trim()
        if (query.length === 0 || root.modalOpen)
            return
        root.promptMode = "saveSearch"
        const suggestion = query.length > 40 ? query.substring(0, 40) : query
        namePrompt.open(qsTr("保存搜索"), suggestion, qsTr("名称"))
    }

    /// Re-runs a stored search. The mode, scope, type and the listing's own
    /// kind/date/size buckets are all part of the query, so every one of them
    /// is restored before the text is accepted: the results must not come from
    /// a half-restored bar.
    function applySavedSearch(id: string): void {
        if (root.modalOpen)
            return
        if (root.remoteLocation) {
            toast.show(qsTr("保存的搜索只支持本地目录"), false)
            return
        }
        let entry = null
        for (let index = 0; index < root.savedSearches.length; index += 1) {
            if (root.savedSearches[index].id === id) {
                entry = root.savedSearches[index]
                break
            }
        }
        if (entry === null || !entry.query)
            return
        if (!root.folderActive)
            root.navigate(root.activePath)
        root.openSearch()
        root.searchMode = entry.mode === "content" ? "content" : "name"
        root.searchScope = entry.scope ? entry.scope : "subfolders"
        // A saved search from before the redesign spells the recursive scope
        // `current`; the chip that owns it is 子文件夹 now.
        if (root.searchScope === "current")
            root.searchScope = "subfolders"
        if (root.searchScope === "volumes")
            root.searchScope = "all"
        root.searchType = entry.typeId ? entry.typeId : "all"
        root.searchFilter = entry.filter ? entry.filter : ""
        root.searchRegex = entry.regex === true
        root.searchCase = entry.caseSensitive === true
        ExplorerPrefs.setString("kindFilter", entry.kind ? entry.kind : "all")
        ExplorerPrefs.setString("modifiedFilter", entry.modified ? entry.modified : "any")
        ExplorerPrefs.setString("sizeFilter", entry.size ? entry.size : "any")
        root.setSearchText(entry.query)
        root.acceptSearchText(entry.query)
    }

    /// Tells the preferences which directory's layout is on screen. Writing
    /// the property is what makes a per-directory layout restore (and what a
    /// change in that directory is saved against); with layouts synchronised
    /// it is a no-op.
    /// Pushes a tag write to every listing showing one of the paths, and to
    /// the split pane's model when it is a different one.
    /// The palette toggles a column by id; the preference owns the list.
    function toggleColumn(id) {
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
        function onKindFilterChanged() {
            if (root.searchActive && root.searchMode === "name")
                searchTimer.restart()
        }
        function onModifiedFilterChanged() {
            if (root.searchActive && root.searchMode === "name")
                searchTimer.restart()
        }
        function onSizeFilterChanged() {
            if (root.searchActive && root.searchMode === "name")
                searchTimer.restart()
        }
    }

    function syncTagsToLists(paths) {
        if (root.activeTab !== null)
            root.activeTab.listing.refreshTags(paths)
        if (root.splitActive && root.splitTab !== null)
            root.splitTab.listing.refreshTags(paths)
    }

    function syncTagDefinitions() {
        if (root.activeTab !== null)
            root.activeTab.listing.refreshTagDefinitions()
        if (root.splitActive && root.splitTab !== null)
            root.splitTab.listing.refreshTagDefinitions()
    }

    function syncLayoutForActiveTab() {
        const tab = root.activeTab
        if (tab === null || !tab.folder || tab.listing.path === "")
            return
        ExplorerPrefs.setString("currentPath", tab.listing.path)
    }

    /// First visit to a directory with no stored layout: let the contents pick
    /// one. The mode is a suggestion the user can override with one menu
    /// click, which is why the rule stays this simple.
    function applyAdaptiveForActiveTab() {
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
        function onListingChanged() {
            root.syncLayoutForActiveTab()
        }
    }

    Connections {
        target: root.activeTab !== null ? root.activeTab.listing : null
        enabled: root.activeTab !== null
        function onPathChanged() {
            root.syncLayoutForActiveTab()
        }
        function onFinishedChanged() {
            root.applyAdaptiveForActiveTab()
        }
    }

    /// The palette's "search inside files" fallback: the same field and the
    /// same bar, only the mode and the query arrive already filled in, so the
    /// user lands where the query is running instead of in a second search UI.
    function startContentSearch(value) {
        if (!root.folderActive || root.remoteLocation || value.length === 0)
            return
        root.openSearch()
        root.searchMode = "content"
        root.setSearchText(value)
        root.acceptSearchText(value)
    }

    function runSearch() {
        const tab = root.activeTab
        if (tab === null)
            return
        const query = root.searchQuery.trim()
        tab.nameSearch.cancel()
        tab.contentSearch.cancel()
        // Both modes walk the local disk; a network backend only answers the
        // directory listing it already has.
        if (query === "" || root.remoteLocation)
            return
        tab.listing.clearSelection()
        inspector.showPaths([])
        if (root.searchMode === "content") {
            tab.contentSearch.search(tab.listing.path, query, root.searchRegex,
                                    root.searchCase, root.searchFilter)
        } else {
            tab.nameSearch.search(tab.listing.path, query, root.searchScope,
                                  root.searchKind, root.searchModified,
                                  root.searchSize)
            ExplorerPrefs.rememberSearch(query)
        }
    }

    /// Training driver only (see `trainingDriver`): the listing owns the
    /// scroll offset, so the request goes through FileList rather than a view
    /// id that only exists in one mode.
    function fileListScroll(fraction) {
        if (!root.folderActive || root.activeTab === null)
            return
        fileList.scrollToFraction(fraction)
    }

    function acceptPreview(path, isDir) {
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
    function enterArchivePath(path) {
        if (root.isRemotePath(path) || !Workspace.isBrowsableArchive(path))
            return false
        root.navigate("archive:" + path + "!")
        return true
    }

    /// Enter on a remote file cannot reach a local handler. Show the preview
    /// (the one operation that works over the VFS) and say what to do instead
    /// of letting the open call fail.
    function acceptRemotePreview(path) {
        root.inspectorVisible = true
        inspector.showPaths([path])
        toast.show(qsTr("远程文件可预览；用本地应用打开前请先复制到本地"), false)
    }

    function openConnectDialog() {
        if (root.modalOpen)
            return
        connectDialog.open()
    }

    function openCloudDialog() {
        if (root.modalOpen)
            return
        cloudDialog.open()
    }

    function startConnectionTest(protocol, host, port, username, password) {
        connectDialog.setTesting(true)
        Workspace.testConnection(protocol, host, port, username, password)
    }

    function startConnectionSave(protocol, host, port, username, password, remember) {
        connectDialog.setSaving(true)
        Workspace.saveConnection(protocol, host, port, username, password, remember)
    }

    function startCloudAuthorize(provider, clientId, clientSecret) {
        root.cloudPending = true
        cloudDialog.setAuthorizing(true)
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

    function disposeTabs(): void {
        if (root.closingDisposed)
            return
        root.closingDisposed = true
        for (let index = 0; index < root.tabs.length; index += 1) {
            if (root.tabs[index])
                root.tabs[index].dispose()
        }
        for (let index = 0; index < root.splitTabs.length; index += 1) {
            if (root.splitTabs[index])
                root.splitTabs[index].dispose()
        }
        root.splitTabs = []
        root.splitActiveIndex = 0
        root.tabs = []
    }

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

    function shortcutDirectory() {
        if (root.activeTab !== null && root.activeTab.listing !== null)
            return root.activeTab.listing.path
        return root.activePath
    }

    /// List → grid → columns, the same order the view menu shows them in.
    function cycleViewMode() {
        const order = ["list", "grid", "column"]
        const next = (order.indexOf(ExplorerPrefs.viewMode) + 1) % order.length
        ExplorerPrefs.setString("viewMode", order[next])
    }

    function toggleSizeUnits() {
        ExplorerPrefs.setString("sizeUnits",
                                ExplorerPrefs.sizeUnits === "binary" ? "decimal" : "binary")
    }

    function contextDirectory() {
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
    function shareSelection() {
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

    function isArchivePath(path: string): bool {
        const builtin = /\.(zip|tar|tar\.gz|tgz|7z)$/i.test(path)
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
            filePickerLayer.pick({
                title: qsTr("选择模板文件夹"),
                mode: "folder"
            }, function (path) {
                root.applyTemplatesDirectory(path)
            })
            return
        }
        templateFolderDialog.open()
    }

    function startCompress(format, encrypted) {
        const paths = root.currentSelection()
        const destination = root.contextDirectory()
        if (paths.length === 0 || destination === "")
            return
        if (encrypted) {
            root.archiveMode = "compress"
            root.archivePaths = paths
            root.archiveTarget = ""
            root.archiveDestination = destination
            root.archiveFormat = format
            passwordDialog.open("compress", "", "")
            return
        }
        Workspace.compressEntries(paths, destination, format, "")
    }

    function startExtract(path) {
        if (!root.isArchivePath(path))
            return
        root.archiveMode = "extract"
        root.archiveTarget = path
        root.archiveDestination = ""
        Workspace.extractArchive(path, "", "")
    }

    /// "Extract to…": the same folder picker the move dialog uses, with the
    /// confirm wired to `extractArchive` instead of the transfer queue.
    function startExtractTo(path) {
        if (!root.isArchivePath(path))
            return
        root.archiveMode = "extract"
        root.archiveTarget = path
        root.archiveDestination = ""
        moveToDialog.openExtract(root.contextDirectory(), path)
    }

    function requestArchivePassword(target, message) {
        root.archiveMode = "extract"
        root.archiveTarget = target
        root.archiveDestination = ""
        root.archivePendingTab = null
        if (passwordDialog.shown) {
            passwordDialog.showError(message)
            return
        }
        passwordDialog.open("extract", root.displayNameOfPath(target), "")
    }

    function requestArchiveBrowsePassword(target, message, tab) {
        root.archiveMode = "browse"
        root.archiveTarget = target
        root.archiveDestination = ""
        root.archivePendingTab = tab
        if (passwordDialog.shown) {
            passwordDialog.showError(message)
            return
        }
        passwordDialog.open("browse", root.displayNameOfPath(target), message)
    }

    function acceptArchivePassword(password) {
        if (root.archiveMode === "compress")
            Workspace.compressEntries(root.archivePaths, root.archiveDestination,
                                      root.archiveFormat, password)
        else if (root.archiveMode === "extract")
            Workspace.extractArchive(root.archiveTarget, root.archiveDestination, password)
        else if (root.archiveMode === "browse") {
            const targetTab = root.archivePendingTab
            Workspace.setArchiveBrowsePassword(root.archiveTarget, password)
            if (targetTab !== null && targetTab.listing !== null)
                targetTab.listing.reload()
        }
    }

    function resetArchiveState() {
        root.archiveMode = ""
        root.archiveTarget = ""
        root.archiveDestination = ""
        root.archiveFormat = ""
        root.archivePaths = []
        root.archivePendingTab = null
    }

    function promptCreate(folder) {
        if (root.modalOpen)
            return
        root.promptMode = folder ? "folder" : "file"
        root.promptPath = root.contextTab !== null
            ? root.contextTab.listing.path : root.activePath
        namePrompt.open(folder ? qsTr("新建文件夹") : qsTr("新建文件"),
                        folder ? qsTr("新建文件夹") : qsTr("新建文件.txt"), "")
    }

    function promptCreateIn(path, folder) {
        if (root.modalOpen || path === "")
            return
        root.promptMode = folder ? "folder" : "file"
        root.promptPath = path
        namePrompt.open(folder ? qsTr("新建文件夹") : qsTr("新建文件"),
                        folder ? qsTr("新建文件夹") : qsTr("新建文件.txt"), "")
    }

    /// "从模板新建": the suggested name is the template's own name, which is
    /// what makes a file called `Meeting notes.txt` a useful template. The
    /// directory is the one the menu was opened in, exactly like "新建文件".
    function promptFromTemplate(templatePath) {
        if (root.modalOpen || templatePath === "")
            return
        if (root.rowMenuRemote()) {
            toast.show(qsTr("模板只能用于本地文件夹"), true)
            return
        }
        const directory = root.contextDirectory()
        if (directory === "")
            return
        const name = root.displayNameOfPath(templatePath)
        root.promptMode = "template"
        root.promptPath = directory
        root.promptTemplate = templatePath
        namePrompt.open(qsTr("从模板新建"), name, qsTr("模板：%1").arg(name))
    }

    function promptRename(path, name) {
        if (root.modalOpen)
            return
        root.promptMode = "rename"
        root.promptPath = path
        namePrompt.open(qsTr("重命名"), name, "")
    }

    /// The mount a path lives on, spelled the way a user would say it:
    /// `c:` for a drive, `\\server\share` for a UNC share, `/` elsewhere.
    function volumeOf(path) {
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
    function dropVerdict(source, destination) {
        if (source === undefined || destination === undefined
                || source === "" || destination === "")
            return "move"
        return root.volumeOf(source) === root.volumeOf(destination) ? "move" : "copy"
    }

    /// §10.1's 按类型选择: one menu built from the families the listing
    /// actually contains, so a folder with no images in it does not offer
    /// "图片". A selection of zero is reported rather than silent.
    function openSelectFamilyMenu() {
        const list = root.actionList
        if (list === null)
            return
        const families = list.familyList()
        if (families.length === 0) {
            toast.show(qsTr("这个文件夹没有可选的文件"), false)
            return
        }
        const items = []
        for (let index = 0; index < families.length; index += 1) {
            items.push({
                id: "family:" + families[index].id,
                glyph: "file",
                label: Localize.familyName(families[index].id),
                shortcut: String(families[index].count)
            })
        }
        const x = Shell.cursorLogicalX() - root.x
        const y = Shell.cursorLogicalY() - root.y
        menu.openAt(x, y, items)
    }

    /// §10.4: a name is edited in the row it belongs to. `list` is the pane the
    /// request came from; a surface without rows (grid, column, overview) or a
    /// network listing still needs a field somewhere, so that path keeps the
    /// modal prompt as its fallback and nothing else changes.
    function renameInList(list, path) {
        if (path === "")
            return
        if (list !== null && list !== undefined)
            list.requestRename(path)
    }

    /// §10.3: a drop on a breadcrumb segment or a tab. Both name a directory,
    /// so they share the rule: same volume moves, anything else copies.
    function dropFilesOnPath(paths, destination) {
        if (!paths || paths.length === 0 || destination === "")
            return
        Workspace.transferEntries(paths, destination,
                                  root.dropVerdict(paths[0], destination) === "move")
    }

    /// §10.3: a drop on a tab moves the files into the folder that tab shows.
    /// A surface tab (overview or recycle bin) has no directory to take them,
    /// so it refuses instead of guessing one.
    function dropFilesOnTab(index, paths) {
        if (index < 0 || index >= root.tabs.length)
            return
        const tab = root.tabs[index]
        if (tab === null || !tab.folder || tab.listing.path === "")
            return
        root.dropFilesOnPath(paths, tab.listing.path)
    }

    /// One entry point for the palette. It closes first, then the surface
    /// switch runs against a clean modal state (the palette itself is part of
    /// `modalOpen`).
    function handlePaletteActivation(kind, value) {
        if (kind === "command") {
            root.runPaletteCommand(value)
            return
        }
        if (kind === "content-search") {
            root.startContentSearch(value)
            return
        }
        if (kind === "overview") {
            root.openOverview()
            return
        }
        if (kind === "trash") {
            root.openTrash()
            return
        }
        if (kind === "navigate") {
            root.navigate(value)
            return
        }
        if (kind === "file" || kind === "recent-file") {
            Workspace.openPath(value)
            return
        }
        if (kind === "path") {
            root.navigate(value)
        }
    }

    /// The palette's command ids are deliberately action-shaped, not menu ids:
    /// they describe what the user asked for, so the same id keeps working if
    /// the menu grows another entry or moves a shortcut.
    function runPaletteCommand(id) {
        if (id === "overview")
            root.openOverview()
        else if (id === "trash")
            root.openTrash()
        else if (id === "new-tab")
            root.addTabHere()
        else if (id === "new-window")
            root.newWindowAt(root.activePath)
        else if (id === "close-tab")
            root.closeTab(root.activeIndex)
        else if (id === "settings")
            root.openSettingsTab()
        else if (id === "path-jump") {
            if (root.folderActive)
                root.beginPathEditing()
        } else if (id === "manage-workspaces") {
            root.openWorkspaceManager()
        } else if (!root.folderActive) {
            return
        } else if (id === "new-folder") {
            root.promptCreateIn(root.activePath, true)
        } else if (id === "new-file") {
            root.promptCreateIn(root.activePath, false)
        } else if (id === "rename") {
            const list = root.splitActive && root.splitFocused && root.splitList !== null
                ? root.splitList : fileList
            const path = list.currentPath()
            if (path !== "")
                root.renameInList(list, path)
        } else if (id === "invert-selection") {
            if (root.actionList !== null)
                root.actionList.invertSelection()
        } else if (id === "select-by-type") {
            root.openSelectFamilyMenu()
        } else if (id === "trash-selection") {
            root.requestTrash(root.currentSelection())
        } else if (id === "copy") {
            Workspace.setClipboard("copy", root.currentSelection())
        } else if (id === "cut") {
            Workspace.setClipboard("cut", root.currentSelection())
        } else if (id === "paste") {
            Workspace.pasteInto(root.activePath)
        } else if (id === "copy-path") {
            if (Workspace.copyText(root.currentSelection().join("\n"))) {}
        } else if (id === "select-all") {
            fileList.selectAll()
        } else if (id === "refresh") {
            root.activeTab.listing.reload()
        } else if (id === "go-up") {
            root.goUp()
        } else if (id === "open-terminal") {
            root.toggleTerminal()
        } else if (id === "toggle-favorite") {
            if (root.activePath !== "")
                Workspace.addFavorite(root.activePath)
        } else if (id === "toggle-split") {
            ExplorerPrefs.setBool("splitEnabled", !ExplorerPrefs.splitEnabled)
        } else if (id === "toggle-inspector") {
            root.toggleInspector()
        } else if (id === "toggle-sidebar") {
            root.toggleSidebar()
        } else if (id === "view-list") {
            ExplorerPrefs.setString("viewMode", "list")
        } else if (id === "view-grid") {
            ExplorerPrefs.setString("viewMode", "grid")
        } else if (id === "view-column") {
            ExplorerPrefs.setString("viewMode", "column")
        } else if (id === "zoom-in") {
            root.zoomIconSize(8)
        } else if (id === "zoom-out") {
            root.zoomIconSize(-8)
        } else if (id === "sort-name") {
            ExplorerPrefs.setString("sortKey", "name")
            ExplorerPrefs.setString("sortOrder", "asc")
        } else if (id === "sort-modified") {
            ExplorerPrefs.setString("sortKey", "modified")
            ExplorerPrefs.setString("sortOrder", "desc")
        } else if (id === "sort-type") {
            ExplorerPrefs.setString("sortKey", "type")
            ExplorerPrefs.setString("sortOrder", "asc")
        } else if (id === "sort-size") {
            ExplorerPrefs.setString("sortKey", "size")
            ExplorerPrefs.setString("sortOrder", "desc")
        } else if (id === "sort-created") {
            ExplorerPrefs.setString("sortKey", "created")
            ExplorerPrefs.setString("sortOrder", "desc")
        } else if (id === "sort-path") {
            ExplorerPrefs.setString("sortKey", "path")
            ExplorerPrefs.setString("sortOrder", "asc")
        } else if (id === "sort-tag") {
            ExplorerPrefs.setString("sortKey", "tag")
            ExplorerPrefs.setString("sortOrder", "asc")
        } else if (id.indexOf("group-") === 0) {
            const key = id.substring(6)
            if (key === "date-day") {
                ExplorerPrefs.setString("groupDate", "day")
            } else if (key === "off") {
                ExplorerPrefs.setString("groupKey", "")
            } else {
                ExplorerPrefs.setString("groupKey", key)
            }
        } else if (id.indexOf("columns-") === 0) {
            root.toggleColumn(id.substring(8))
        } else if (id === "extensions-toggle") {
            ExplorerPrefs.setBool("showExtensions", !ExplorerPrefs.showExtensions)
        } else if (id === "clear-tags") {
            TagStore.clearTags(root.currentSelection())
        } else if (id === "sort-order") {
            ExplorerPrefs.setString("sortOrder",
                                    ExplorerPrefs.sortOrder === "asc" ? "desc" : "asc")
        } else if (id === "folders-first") {
            ExplorerPrefs.setString("folderOrder",
                                    ExplorerPrefs.folderOrder === "foldersFirst"
                                        ? "mixed" : "foldersFirst")
        } else if (id === "hidden-files") {
            ExplorerPrefs.setBool("showHiddenFiles", !ExplorerPrefs.showHiddenFiles)
        } else if (id === "filters-reset") {
            ExplorerPrefs.resetFilters()
        } else if (id === "toggle-flatten") {
            root.toggleFlatten()
        } else if (id === "toggle-tree-in-list") {
            ExplorerPrefs.setBool("treeInList", !ExplorerPrefs.treeInList)
        } else if (id === "toggle-sync-browsing") {
            ExplorerPrefs.setBool("syncBrowsing", !ExplorerPrefs.syncBrowsing)
        } else if (id === "compare-directories") {
            root.toggleCompareDirectories()
        } else if (id === "toggle-tab-lock") {
            root.toggleTabLock(root.activeIndex)
        } else if (id === "toggle-shelf") {
            root.toggleShelf()
        } else if (id === "find-duplicates") {
            root.openFindDuplicates("")
        } else if (id === "analyze-space") {
            root.openSpaceAnalyzer("")
        } else if (id === "generate-checksums") {
            root.openGenerateChecksums(undefined, "")
        } else if (id === "verify-checksum") {
            root.openVerifyChecksum("")
        }
    }


    /// §A3: while the search field is open — or the window is too narrow for
    /// them (§B1) — the trailing extras are folded in here, so the field can
    /// take the room they used. The rows are read from the live delegates: an
    /// action that is hidden or cannot run right now would be a row that does
    /// nothing. `hidden` is left out because this menu already carries its
    /// toggle.
    function foldedExtraItems() {
        if (!root.searchOpen && !root.narrowWindow)
            return []
        const items = []
        for (let index = 0; index < extraToolbarRepeater.count; index += 1) {
            const loader = extraToolbarRepeater.itemAt(index)
            if (loader === null || loader.modelData === "hidden")
                continue
            // qmllint disable missing-property
            const item = loader.item
            if (item === null || !item.present)
                continue
            items.push({ id: "extra:" + loader.modelData,
                         glyph: item.glyph,
                         label: item.tip,
                         checked: item.active,
                         enabled: item.available })
            // qmllint enable missing-property
        }
        return items
    }

    /// The nav bar's overflow menu: the actions that used to sit as text in the
    /// status strip, plus the visibility toggles the hamburger used to own and
    /// the sort keys that kept the view menu too tall.
    function moreMenuItems() {
        const items = [
            { id: "toggleHidden",
              glyph: "eye",
              label: qsTr("显示隐藏文件"),
              checked: ExplorerPrefs.showHiddenFiles,
              shortcut: root.shortcutDisplay("explorer.toggleHidden") },
            { id: "filters", glyph: "filter", label: qsTr("筛选…") },
            { id: "findDuplicates", glyph: "copy", label: qsTr("查找重复文件…"),
              enabled: root.folderActive && !root.remoteLocation,
              shortcut: root.shortcutDisplay("explorer.findDuplicates") },
            { id: "analyzeSpace", glyph: "drive", label: qsTr("空间占用分析…"),
              enabled: root.folderActive && !root.remoteLocation,
              shortcut: root.shortcutDisplay("explorer.analyzeSpace") },
            { separator: true },
            { id: "toggleTreeInList", glyph: "branch", label: qsTr("列表树形折叠展开"),
              checked: ExplorerPrefs.treeInList,
              enabled: root.folderActive && ExplorerPrefs.viewMode === "list" && !root.searchActive,
              shortcut: root.shortcutDisplay("explorer.toggleTreeInList") },
            { id: "toggleSyncBrowsing", glyph: "link", label: qsTr("双栏同步浏览"),
              checked: ExplorerPrefs.syncBrowsing,
              enabled: root.splitActive,
              shortcut: root.shortcutDisplay("explorer.toggleSyncBrowsing") },
            { id: "compareDirectories", glyph: "check", label: qsTr("对比左右目录"),
              checked: CompareBridge.active,
              enabled: root.splitActive,
              shortcut: root.shortcutDisplay("explorer.compareDirectories") },
            { id: "manageWorkspaces", glyph: "window", label: qsTr("命名工作区…"),
              shortcut: root.shortcutDisplay("explorer.manageWorkspaces") },
            { separator: true },
            { id: "settings", glyph: "gear", label: qsTr("设置"),
              shortcut: root.shortcutDisplay("app.openSettings") }
        ]
        if (Updater.supported)
            items.push({ id: "checkUpdates", glyph: "downloads",
                         label: Updater.available ? qsTr("更新可用") : qsTr("检查更新") })
        else if (Updater.packaged)
            // A packaged install cannot replace itself, but hiding the entry
            // leaves the user with no way to learn that. The dialog it opens
            // says where updates come from instead.
            items.push({ id: "checkUpdates", glyph: "downloads",
                         label: qsTr("由安装包更新") })
        const folded = root.foldedExtraItems()
        if (folded.length > 0) {
            items.unshift({ separator: true })
            for (let index = folded.length - 1; index >= 0; index -= 1)
                items.unshift(folded[index])
        }
        return items
    }

    function sortMenuItems() {
        function key(id, label) {
            return { id: "sort:" + id, label: label,
                     checked: ExplorerPrefs.sortKey === id }
        }
        function order(id, label) {
            return { id: "order:" + id, label: label,
                     checked: ExplorerPrefs.sortOrder === id }
        }
        return [
            key("name", qsTr("名称")),
            key("size", qsTr("大小")),
            key("modified", qsTr("修改时间")),
            key("created", qsTr("创建时间")),
            key("type", qsTr("类型")),
            key("path", qsTr("路径")),
            key("tag", qsTr("标签")),
            { separator: true },
            order("asc", qsTr("升序")),
            order("desc", qsTr("降序")),
            { separator: true },
            { id: "folderOrder:foldersFirst", label: qsTr("文件夹优先"),
              checked: ExplorerPrefs.folderOrder === "foldersFirst" },
            { id: "folderOrder:filesFirst", label: qsTr("文件优先"),
              checked: ExplorerPrefs.folderOrder === "filesFirst" },
            { id: "folderOrder:mixed", label: qsTr("混合排列"),
              checked: ExplorerPrefs.folderOrder === "mixed" }
        ]
    }

    /// The grouping submenu: one key at a time, and the two date keys carry a
    /// precision. `group:` with nothing after it turns grouping off.
    function groupMenuItems() {
        function key(id, label) {
            return { id: "group:" + id, label: label,
                     checked: ExplorerPrefs.groupKey === id }
        }
        function date(id, label) {
            return { id: "groupDate:" + id, label: label,
                     checked: ExplorerPrefs.groupDate === id }
        }
        const items = [
            key("", qsTr("不分组")),
            key("name", qsTr("按名称")),
            key("modified", qsTr("按修改时间")),
            key("created", qsTr("按创建时间")),
            key("size", qsTr("按大小")),
            key("type", qsTr("按类型")),
            key("tag", qsTr("按标签"))
        ]
        if (ExplorerPrefs.groupKey === "modified" || ExplorerPrefs.groupKey === "created") {
            items.push({ separator: true })
            items.push(date("year", qsTr("按年")))
            items.push(date("month", qsTr("按月")))
            items.push(date("day", qsTr("按日")))
        }
        return items
    }

    /// A folded row runs the live delegate rather than a second copy of the
    /// action, so the bar and the menu cannot drift apart.
    function runToolbarExtra(id) {
        for (let index = 0; index < extraToolbarRepeater.count; index += 1) {
            const loader = extraToolbarRepeater.itemAt(index)
            if (loader === null || loader.modelData !== id)
                continue
            // qmllint disable missing-property
            if (loader.item !== null)
                loader.item.triggered()
            // qmllint enable missing-property
            return
        }
    }

    function runMoreAction(id) {
        if (id.indexOf("extra:") === 0) {
            root.runToolbarExtra(id.substring(6))
        } else if (id === "refresh") {
            if (root.activeTab !== null)
                root.activeTab.listing.reload()
        } else if (id === "toggleHidden") {
            ExplorerPrefs.setBool("showHiddenFiles", !ExplorerPrefs.showHiddenFiles)
        } else if (id === "toggleSidebar") {
            root.toggleSidebar()
        } else if (id === "toggleSplit") {
            ExplorerPrefs.setBool("splitEnabled", !ExplorerPrefs.splitEnabled)
        } else if (id.indexOf("folderOrder:") === 0) {
            ExplorerPrefs.setString("folderOrder", id.substring(12))
        } else if (id.indexOf("groupDate:") === 0) {
            ExplorerPrefs.setString("groupDate", id.substring(10))
        } else if (id.indexOf("group:") === 0) {
            ExplorerPrefs.setString("groupKey", id.substring(6))
        } else if (id.indexOf("sort:") === 0) {
            const value = id.substring(5)
            ExplorerPrefs.setString("sortKey", value)
            ExplorerPrefs.setString("sortOrder",
                                    value === "modified" || value === "size" ? "desc" : "asc")
        } else if (id.indexOf("order:") === 0) {
            ExplorerPrefs.setString("sortOrder", id.substring(6))
        } else if (id === "filters") {
            root.openFiltersMenu()
        } else if (id === "findDuplicates") {
            root.openFindDuplicates("")
        } else if (id === "analyzeSpace") {
            root.openSpaceAnalyzer("")
        } else if (id === "toggleTreeInList") {
            ExplorerPrefs.setBool("treeInList", !ExplorerPrefs.treeInList)
        } else if (id === "toggleSyncBrowsing") {
            ExplorerPrefs.setBool("syncBrowsing", !ExplorerPrefs.syncBrowsing)
        } else if (id === "compareDirectories") {
            root.toggleCompareDirectories()
        } else if (id === "manageWorkspaces") {
            root.openWorkspaceManager()
        } else if (id === "settings") {
            root.openSettingsTab()
        } else if (id === "checkUpdates") {
            updateDialog.open()
        }
    }

    function acceptName(text) {
        const mode = root.promptMode
        const path = root.promptPath
        const template = root.promptTemplate
        root.promptMode = ""
        root.promptTemplate = ""
        if (mode === "folder")
            Workspace.createFolder(path, text)
        else if (mode === "file")
            Workspace.createFile(path, text)
        else if (mode === "template")
            Workspace.createFromTemplate(path, template, text)
        else if (mode === "rename")
            Workspace.renameEntry(path, text)
        else if (mode === "saveSearch") {
            // The spec is one JSON object rather than ten arguments: the
            // preference setter takes a `SavedSearch`, and a spec that grows a
            // field later does not change the call.
            const spec = JSON.stringify({
                query: root.searchQuery.trim(),
                mode: root.searchMode,
                scope: root.searchScope,
                typeId: root.searchType,
                kind: root.searchKind,
                modified: root.searchModified,
                size: root.searchSize,
                regex: root.searchRegex,
                caseSensitive: root.searchCase,
                filter: root.searchFilter
            })
            if (ExplorerPrefs.saveSearch(text, spec))
                toast.show(qsTr("已保存搜索“%1”").arg(text), false)
            else
                toast.show(qsTr("无法保存搜索"), true)
        }
    }

    function showRowMenu(path, isDir, x, y) {
        root.openRowMenu(null, null, path, isDir, x, y)
    }

    function showSplitRowMenu(path, isDir, x, y) {
        root.openRowMenu(root.splitTab, root.splitList, path, isDir, x, y)
    }

    function openRowMenu(paneTab, paneList, path, isDir, x, y) {
        root.contextTab = paneTab
        root.contextList = paneList
        root.contextPath = path
        root.contextIsDir = isDir
        root.contextKind = "row"
        root.contextBackgroundPath = ""
        root.rowMenuMore = false
        // Discovery runs off the Qt thread. The rows already in the model are
        // drawn at once, and `onShellCommandRevisionChanged` swaps in the fresh
        // answer without moving the panel.
        shellCommands.load(root.currentSelection(), path)
        if (Qt.platform.os === "windows" && path !== "" && !isDir
                && !root.rowMenuRemote())
            openWithApps.load(path)
        menu.openAt(x, y, root.rowMenuItems(), root.rowQuickMenuItems())
    }

    /// Whether the right-clicked row lives on a remote listing.
    function rowMenuRemote() {
        return root.contextTab !== null
            ? (root.contextTab.listing.remote || root.isRemotePath(root.contextTab.listing.path))
            : root.remoteLocation
    }

    function compressSubmenu() {
        return [
            { id: "compressZip", label: qsTr("ZIP 压缩包") },
            { id: "compressZipEncrypted", label: qsTr("ZIP 压缩包（加密）") },
            { id: "compressTar", label: qsTr("TAR 归档") },
            { id: "compressTarGz", label: qsTr("TAR.GZ 压缩包") },
            { id: "compress7z", label: qsTr("7Z 压缩包") },
            { id: "compress7zEncrypted", label: qsTr("7Z 压缩包（加密）") }
        ]
    }

    function contextActionLabel(id, count) {
        switch (id) {
        case "installFontUser":
            return count > 1
                ? qsTr("安装字体（当前用户，%1 个）").arg(count)
                : qsTr("安装字体（当前用户）")
        case "installFontSystem":
            return count > 1
                ? qsTr("为所有用户安装字体（%1 个）").arg(count)
                : qsTr("为所有用户安装字体")
        case "mountImage":
            return qsTr("挂载")
        case "setWallpaper":
            return qsTr("设为桌面背景")
        case "installPackage":
        case "installInf":
            return qsTr("安装")
        case "uninstallMsi":
            return qsTr("卸载程序")
        case "runAsAdmin":
            return qsTr("以管理员身份运行")
        case "runScript":
            return qsTr("使用 PowerShell 运行")
        case "mergeRegistry":
            return qsTr("合并到注册表")
        case "runApp":
            return qsTr("运行")
        case "makeExecutableAndRun":
            return qsTr("允许作为程序运行")
        case "runInTerminal":
            return qsTr("在终端中运行")
        case "openTargetLocation":
            return qsTr("打开目标所在位置")
        default:
            return ""
        }
    }

    function contextActionsForSelection(path, isDir) {
        if (path === "" || root.rowMenuRemote())
            return { primary: [], secondary: [] }
        let entries = []
        try {
            entries = JSON.parse(Workspace.contextActionsFor(root.currentSelection(), path, isDir))
        } catch (error) {
            entries = []
        }
        const primary = []
        const secondary = []
        for (let index = 0; index < entries.length; index += 1) {
            const entry = entries[index]
            const label = root.contextActionLabel(entry.id, entry.count || 1)
            if (label === "")
                continue
            const item = {
                id: "context:" + entry.id,
                glyph: entry.glyph || "exe",
                label: label
            }
            if (entry.placement === "primary")
                primary.push(item)
            else
                secondary.push(item)
        }
        return { primary: primary, secondary: secondary }
    }

    function selectionHasDirectory() {
        if (root.contextIsDir)
            return true
        const list = root.contextList !== null ? root.contextList : fileList
        const paths = root.currentSelection()
        for (let index = 0; index < paths.length; index += 1) {
            if (list !== null && typeof list.selectionIsDirectory === "function"
                    && list.selectionIsDirectory(paths[index]))
                return true
        }
        return false
    }

    /// Removes unavailable entries (`enabled === false`) and collapses leading,
    /// trailing, or duplicate separators so the context menu stays compact.
    function compactMenuItems(items) {
        const result = []
        for (let index = 0; index < items.length; index += 1) {
            const entry = items[index]
            if (entry === undefined || entry === null)
                continue
            if (entry.separator === true) {
                if (result.length > 0 && result[result.length - 1].separator !== true)
                    result.push(entry)
                continue
            }
            if (entry.enabled === false && entry.keepDisabled !== true)
                continue
            result.push(entry)
        }
        while (result.length > 0 && result[result.length - 1].separator === true)
            result.pop()
        return result
    }

    /// The horizontal quick-action strip at the top of the row context menu:
    /// cut / copy / (paste when targeting a folder with clipboard data) /
    /// rename / (share for local files only) / delete. Unavailable actions are
    /// omitted rather than greyed out.
    function rowQuickMenuItems() {
        const path = root.contextPath
        if (path === "")
            return []
        const isDir = root.contextIsDir
        const many = root.manySelection()
        const remote = root.rowMenuRemote()
        const ctxPath = root.contextTab !== null ? root.contextTab.listing.path : root.activePath
        const isArchiveCtx = /^archive:/i.test(ctxPath)
        const readOnlyCtx = (remote && !isArchiveCtx)
            || (isArchiveCtx && !Workspace.isWritableArchive(ctxPath))
            || (!remote && !isArchiveCtx && Workspace.isReadOnlyPath(path))
        const hasClipboard = Workspace.clipboardMode !== ""
            || (!remote && Workspace.clipboardPastable)
        const canShare = !isDir && !remote && Workspace.shareSupported
            && !root.selectionHasDirectory()
        const items = []
        if (!readOnlyCtx) {
            items.push({ id: "cut", glyph: "cut", label: qsTr("剪切"),
                         shortcut: root.shortcutDisplay("explorer.cut") })
        }
        items.push({ id: "copy", glyph: "copy", label: qsTr("复制"),
                     shortcut: root.shortcutDisplay("explorer.copy") })
        if (hasClipboard && isDir && !readOnlyCtx) {
            items.push({
                id: "paste",
                glyph: "paste",
                label: qsTr("粘贴"),
                tooltip: qsTr("粘贴到此处"),
                shortcut: root.shortcutDisplay("explorer.paste")
            })
        }
        if (!readOnlyCtx) {
            items.push({
                id: many ? "bulkRename" : "rename",
                glyph: "pencil",
                label: many ? qsTr("批量重命名") : qsTr("重命名"),
                shortcut: many ? "" : root.shortcutDisplay("explorer.rename")
            })
        }
        if (canShare) {
            items.push({
                id: "share",
                glyph: "external",
                label: qsTr("共享")
            })
        }
        if (!remote && !readOnlyCtx) {
            items.push({
                id: "trash",
                glyph: "trash",
                label: qsTr("删除"),
                tooltip: qsTr("移到回收站"),
                shortcut: root.shortcutDisplay("explorer.trash"),
                danger: true
            })
        } else if (!readOnlyCtx || !isArchiveCtx) {
            items.push({
                id: "remoteDelete",
                glyph: "trash",
                label: qsTr("删除"),
                tooltip: qsTr("永久删除"),
                shortcut: root.shortcutDisplay("explorer.deletePermanent"),
                danger: true
            })
        }
        return items
    }

    /// The row menu's first page, with unavailable verbs omitted and high-
    /// frequency file operations moved into `rowQuickMenuItems()`. Everything
    /// rarer sits on page 2 behind "更多…", which stays last.
    function rowMenuItems() {
        const path = root.contextPath
        const isDir = root.contextIsDir
        const many = (root.contextList !== null
            ? root.contextList.selectionCount : fileList.selectionCount) > 1
        const hasPath = path !== ""
        const remote = root.rowMenuRemote()
        const browsableArchive = hasPath && !isDir && !remote && Workspace.isBrowsableArchive(path)
        const canExtract = hasPath && !isDir && !remote && !many && root.isArchivePath(path)
        const contextActions = root.contextActionsForSelection(path, isDir)
        const customActions = root.partitionedCustomActions()
        const shellGroups = root.partitionedShellCommands()
        const topItems = contextActions.primary.concat(customActions.top)
        const inlineItems = contextActions.secondary.concat(customActions.inline)
        const items = []
        for (let index = 0; index < topItems.length; index += 1)
            items.push(topItems[index])
        if (topItems.length > 0)
            items.push({ separator: true })
        items.push(
            { id: "open", glyph: isDir ? "folder" : (browsableArchive ? "archive" : "external"),
              label: isDir ? qsTr("打开")
                  : (browsableArchive ? qsTr("打开压缩包") : qsTr("用默认应用打开")),
              icon: isDir || browsableArchive || !hasPath || remote
                  ? "" : Workspace.defaultOpenIcon(path),
              enabled: hasPath && (!remote || isDir), shortcut: root.chord("Enter") },
            { id: "openTab", glyph: "plus", label: qsTr("在新标签页打开"),
              enabled: hasPath && (isDir || browsableArchive) },
            { id: "openWindow", glyph: "window", label: qsTr("在新窗口打开"),
              enabled: hasPath && (isDir || browsableArchive) }
        )
        if (canExtract) {
            items.push(
                { id: "extractHere", glyph: "extract", label: qsTr("解压到此处") },
                { id: "extractTo", glyph: "folder", label: qsTr("解压到新文件夹…") }
            )
        }
        // Folders have no "open with": like Explorer, only files offer it.
        if (!isDir)
            items.push(Qt.platform.os === "windows"
                ? { id: "openWith", glyph: "exe", label: qsTr("打开方式"),
                    enabled: hasPath && !remote, submenu: root.openWithSubmenu() }
                : { id: "openWith", glyph: "exe", label: qsTr("选择打开方式…"),
                    enabled: hasPath && !remote })
        if (inlineItems.length > 0) {
            items.push({ separator: true })
            for (let index = 0; index < inlineItems.length; index += 1)
                items.push(inlineItems[index])
        }
        items.push(
            { separator: true },
            { id: "addToShelf", glyph: "plus", label: qsTr("加入暂存篮"),
              enabled: hasPath && !remote },
            { id: "moveTo", glyph: "arrowRight", label: qsTr("移动到…"),
              enabled: hasPath },
            { separator: true },
            { id: "tags", glyph: "star", label: qsTr("标签"),
              enabled: hasPath, submenu: root.tagSubmenu() }
        )
        if (!canExtract) {
            items.push({ id: "compress", glyph: "archive", label: qsTr("压缩为…"),
                         enabled: hasPath && !remote, submenu: root.compressSubmenu() })
        }
        items.push(
            { separator: true },
            { id: "fileLocksmith", glyph: "exe", label: qsTr("查看占用进程"),
              enabled: hasPath && !remote },
            { id: "properties", glyph: "info", label: qsTr("属性"),
              shortcut: root.shortcutDisplay("explorer.properties"),
              enabled: hasPath && !many }
        )
        if (shellGroups.promoted.length > 0) {
            items.push({ separator: true })
            for (let index = 0; index < shellGroups.promoted.length; index += 1)
                items.push(shellGroups.promoted[index])
        }
        if (shellGroups.submenu.length > 0)
            items.push({ id: "shellCommands", glyph: "external",
                         label: qsTr("应用扩展"), submenu: shellGroups.submenu })
        items.push({ id: "moreMenu", glyph: "more", label: qsTr("更多…") })
        return root.compactMenuItems(items)
    }

    /// The templates submenu, rebuilt every time the menu opens so a template
    /// just dropped into the folder is already there. Rows carry the template
    /// path in the id; the menu itself has no state once it is open.
    function templateSubmenu() {
        let templates = []
        try {
            templates = JSON.parse(Workspace.templatesJson())
        } catch (error) {
            templates = []
        }

        const entries = []
        for (let index = 0; index < templates.length; index += 1) {
            const template = templates[index]
            entries.push({
                id: "template:" + template.path,
                glyph: template.isDir ? "folder" : "file",
                label: template.name
            })
        }
        if (entries.length === 0)
            entries.push({ id: "templateNone", label: qsTr("尚无模板"), enabled: false })
        entries.push({ separator: true })
        entries.push({ id: "openTemplates", glyph: "folder", label: qsTr("打开模板文件夹") })
        entries.push({ id: "chooseTemplates", glyph: "gear",
                       label: qsTr("选择模板文件夹…") })
        return entries
    }

    /// The tag rows, rebuilt from the singleton every time the menu opens so a
    /// definition created a moment ago is already there. Clicking toggles the
    /// tag on the whole selection.
    function tagSubmenu() {
        let tags = []
        try {
            tags = JSON.parse(TagStore.tagsJson)
        } catch (error) {
            tags = []
        }
        const entries = []
        for (let index = 0; index < tags.length; index += 1)
            entries.push({ id: "tag:" + tags[index].id, label: tags[index].name })
        if (entries.length === 0)
            entries.push({ id: "tag:none", label: qsTr("尚无标签"), enabled: false })
        entries.push({ separator: true })
        entries.push({ id: "tag:__clear", label: qsTr("清除标签") })
        return entries
    }

    /// Partitions matching `[[actions]]` entries by `placement` (`top`, `inline`,
    /// or default `submenu`) so page 1 and `更多…` share one source of truth.
    function partitionedCustomActions() {
        let entries = []
        try {
            entries = JSON.parse(Workspace.customActionsFor(root.currentSelection(),
                                                           root.contextDirectory()))
        } catch (error) {
            entries = []
        }
        const top = []
        const inline = []
        const submenu = []
        for (let index = 0; index < entries.length; index += 1) {
            const entry = entries[index]
            const glyph = (entry.glyph && entry.glyph !== "") ? entry.glyph : "exe"
            const item = {
                id: "customAction:" + entry.id,
                glyph: glyph,
                label: Localize.message(entry.name)
            }
            if (entry.placement === "top")
                top.push(item)
            else if (entry.placement === "inline")
                inline.push(item)
            else
                submenu.push(item)
        }
        return { top: top, inline: inline, submenu: submenu }
    }

    /// The user's `[[actions]]` rows that remain in `更多… -> 自定义动作`.
    /// Availability (platform, program on PATH, selection kind, categories,
    /// extensions) is decided in Rust; the menu only paints what it gets.
    function customActionSubmenu() {
        return root.partitionedCustomActions().submenu
    }

    /// The row menu's second page. It swaps the panel's rows in place instead
    /// of opening a flyout, so the submenus here — installed apps, archive
    /// formats, spaces — stay one level deep, which is what the menu overlay
    /// supports.
    function rowMoreMenuItems() {
        const path = root.contextPath
        const isDir = root.contextIsDir
        const hasPath = path !== ""
        const remote = root.rowMenuRemote()
        const hasClipboard = Workspace.clipboardMode !== ""
            || (!remote && Workspace.clipboardPastable)
        // Archiving streams remote sources into a local container, so the
        // sources may be remote but the destination (here) may not.
        const canExtract = hasPath && !isDir && !remote && !manySelection() && root.isArchivePath(path)
        const items = [
            { id: "menuBack", glyph: "chevronLeft", label: qsTr("返回") },
            { separator: true },
            { id: "reveal", glyph: "folder", label: qsTr("在资源管理器中显示"),
              enabled: hasPath && !remote },
            { id: "terminal", glyph: "terminal", label: qsTr("在终端中打开"),
              enabled: hasPath && isDir && !remote },
            { id: "preview", glyph: "eye",
              label: root.inspectorShows(path) ? qsTr("隐藏预览") : qsTr("预览"),
              enabled: hasPath && !manySelection(), shortcut: root.shortcutDisplay("explorer.preview") },
            { id: "copyPath", glyph: "copy", label: qsTr("复制路径"), enabled: hasPath },
            { id: "measureSize", glyph: "info", label: qsTr("计算大小"),
              enabled: hasPath && !remote && root.selectionHasDirectory() },
            { id: "compareHashes", glyph: "check", label: qsTr("比较 SHA-256"),
              enabled: root.currentSelection().length === 2 && !remote
                  && !root.selectionHasDirectory() },
            { id: "generateChecksums", glyph: "check",
              label: qsTr("生成校验清单 (.sha256 / .md5)…"),
              enabled: hasPath && !remote },
            { id: "verifyChecksum", glyph: "check",
              label: qsTr("校验当前清单"),
              enabled: hasPath && !isDir && !manySelection() && !remote
                  && Workspace.isChecksumManifest(path) }
        ]

        // 打开方式、压缩、移动到 and the applications' verbs are on the first
        // page now (the §7.5 group order); what remains here is what a
        // right-click should not carry.
        const custom = root.customActionSubmenu()
        if (custom.length > 0) {
            items.push({ id: "customActions", glyph: "exe",
                         label: qsTr("自定义动作"), submenu: custom })
        }

        items.push({ separator: true })
        items.push({ id: "pasteShortcut", glyph: "paste", label: qsTr("粘贴快捷方式"),
                     enabled: hasClipboard && isDir && !remote })
        items.push({ id: "duplicate", glyph: "copy", label: qsTr("创建副本"), enabled: hasPath })
        items.push({ id: "createShortcut", glyph: "link", label: qsTr("创建快捷方式"),
                     enabled: hasPath && !remote })
        if (canExtract) {
            items.push({ id: "compress", glyph: "archive", label: qsTr("压缩为…"),
                         submenu: root.compressSubmenu() })
        }
        items.push({ separator: true })
        items.push({ id: "favorite", glyph: "star", label: qsTr("固定到侧边栏"),
                     enabled: hasPath && isDir })
        items.push({ separator: true })
        items.push({ id: "delete", glyph: "trash", label: qsTr("永久删除"),
                     shortcut: root.shortcutDisplay("explorer.deletePermanent"),
                     enabled: hasPath, danger: true })
        return root.compactMenuItems(items)
    }

    /// The row menu opens on the right-clicked selection; the second page can
    /// be reached with a multi-selection too, so it asks the same question.
    function manySelection() {
        return (root.contextList !== null
            ? root.contextList.selectionCount : fileList.selectionCount) > 1
    }

    /// Splits `shellCommands` into up to three type-specific commands promoted to
    /// page 1 and the remaining commands kept under `应用扩展` (with headers
    /// rebuilt from the unpromoted rows so no empty group header remains).
    ///
    /// A header carries the app's own icon — the first command in the group
    /// that has one, which is always after the backend's app-logo fallback.
    function partitionedShellCommands() {
        const promoted = []
        const promotedIndices = ({})
        const groupIcons = ({})
        for (let index = 0; index < shellCommands.count; index += 1) {
            const name = shellCommands.groupAt(index)
            if (name !== "" && groupIcons[name] === undefined) {
                const groupIcon = shellCommands.iconAt(index)
                if (groupIcon !== "")
                    groupIcons[name] = groupIcon
            }
            if (promoted.length < 3
                    && shellCommands.specificAt(index)
                    && !shellCommands.disabledAt(index)) {
                promotedIndices[index] = true
                promoted.push(root.shellCommandEntry(index))
            }
        }
        const submenu = []
        let group = ""
        for (let index = 0; index < shellCommands.count; index += 1) {
            if (promotedIndices[index] || shellCommands.disabledAt(index))
                continue
            const next = shellCommands.groupAt(index)
            if (next !== group) {
                group = next
                if (group !== "")
                    submenu.push({ header: true, label: group, icon: groupIcons[group] || "" })
            }
            root.appendShellCommand(submenu, index)
        }
        return { promoted: promoted, submenu: submenu }
    }

    /// One installed app's command as a menu entry. The provider's own flyout,
    /// when it has one, becomes the entry's `submenu`.
    function shellCommandEntry(index) {
        const icon = shellCommands.iconAt(index)
        const entry = {
            id: "shell:" + shellCommands.idAt(index),
            label: shellCommands.labelAt(index),
            enabled: !shellCommands.disabledAt(index)
        }
        if (icon !== "")
            entry.icon = icon
        else
            entry.glyph = "external"
        const children = root.shellFlyout(index)
        if (children.length > 0)
            entry.submenu = children
        return entry
    }

    /// Appends one command, with Explorer's separator above it when the
    /// provider asked for one.
    function appendShellCommand(items, index) {
        if (shellCommands.separatorBeforeAt(index) && items.length > 0
                && items[items.length - 1].separator !== true)
            items.push({ separator: true })
        items.push(root.shellCommandEntry(index))
    }

    /// The provider flyout behind one row, as menu entries.
    ///
    /// The model hands it over as JSON because a flyout is a tree and the model
    /// is flat. `Menu.qml` renders one flyout level, so a provider that nests
    /// deeper is flattened here: the nested parent becomes a header row and its
    /// commands follow it, keeping every command clickable.
    function shellFlyout(index) {
        const encoded = shellCommands.submenuAt(index)
        if (encoded === "")
            return []
        let children = []
        try {
            children = JSON.parse(encoded)
        } catch (error) {
            return []
        }
        return root.flattenShellFlyout(children)
    }

    function flattenShellFlyout(entries) {
        const items = []
        for (let index = 0; index < entries.length; index += 1) {
            const entry = entries[index]
            if (entry.submenu !== undefined && Array.isArray(entry.submenu)
                    && entry.submenu.length > 0) {
                items.push({ header: true, label: entry.label })
                const nested = root.flattenShellFlyout(entry.submenu)
                for (let child = 0; child < nested.length; child += 1)
                    items.push(nested[child])
            } else {
                items.push(entry)
            }
        }
        return items
    }

    /// The installed apps' commands as a submenu: unpromoted rows grouped per app.
    function shellCommandSubmenu() {
        return root.partitionedShellCommands().submenu
    }

    /// Windows' Explorer-style "Open with" submenu: the shell's recommended
    /// handlers, then the native dialog behind "choose another app". The rows
    /// arrive off the Qt thread; `onOpenWithAppsLoadedChanged` rebuilds the
    /// menu in place when they land.
    function openWithSubmenu() {
        const items = []
        for (let index = 0; index < openWithApps.count; index += 1) {
            const appId = openWithApps.appIdAt(index)
            if (appId === "")
                continue
            items.push({
                id: "openWithApp:" + appId,
                label: openWithApps.labelAt(index),
                icon: openWithApps.iconAt(index)
            })
        }
        if (items.length === 0 && openWithApps.loading)
            items.push({ id: "openWithLoading", label: qsTr("正在查找应用…"), enabled: false })
        // No recommended apps: the dialog row stands alone, without a
        // separator band above it.
        if (items.length > 0)
            items.push({ separator: true })
        items.push({ id: "openWithMore", label: qsTr("选择其他应用") })
        return items
    }

    /// True when the inspector is already showing exactly this entry.
    function inspectorShows(path) {
        return root.inspectorVisible && inspector.paths.length === 1
            && inspector.paths[0] === path
    }

    /// Feeds the inspector the selection and, for several entries, the list's
    /// own breakdown. The breakdown comes from the model that made the
    /// selection: in split view the other pane's model does not know it.
    function syncInspector(paths, model) {
        const several = paths.length > 1 && model !== null
            && typeof model.selectionBreakdown === "function"
        const neighbors = paths.length === 1 ? root.neighborPaths(paths[0], model) : []
        inspector.showPaths(paths, several ? model.selectionBreakdown() : "", neighbors)
    }

    /// The rows the selection is likely to move to next: the two below and
    /// the one above, in that order. The preview controller reads them ahead
    /// at low priority, so arrowing through a folder finds them already read.
    function neighborPaths(path, model) {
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
    function focusRegions() {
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
    function regionOf(item) {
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

    function focusRegion(name) {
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
    function setSidebarVisible(shown: bool): void {
        root.sidebarUserToggled = true
        root.sidebarVisible = shown
    }

    function toggleSidebar(): void {
        root.setSidebarVisible(!root.sidebarShown)
    }

    /// Ctrl+I and the status bar button (proposal §11.5). Opening with no
    /// selection describes the directory rather than showing an empty pane.
    function toggleInspector() {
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

    function toggleFlatten() {
        const target = root.splitActive && root.splitFocused && root.splitTab !== null
            ? root.splitTab : root.activeTab
        if (target === null || target.listing === null || target.listing.remote)
            return
        target.listing.toggleFlattened()
    }

    function toggleShelf() {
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

    function openFindDuplicates(directory) {
        const targetDir = directory !== undefined && directory !== ""
            ? directory : root.activeDirectory()
        if (targetDir === "" || root.remoteLocation || root.isRemotePath(targetDir)) {
            toast.show(qsTr("查找重复文件仅支持本地目录"), true)
            return
        }
        duplicateFinderDialog.open(targetDir)
    }

    function openSpaceAnalyzer(directory) {
        const targetDir = directory !== undefined && directory !== ""
            ? directory : root.activeDirectory()
        if (targetDir === "" || root.isRemotePath(targetDir)) {
            toast.show(qsTr("空间占用分析仅支持本地磁盘或文件夹"), true)
            return
        }
        spaceAnalyzerDialog.open(targetDir)
    }

    function openWorkspaceManager() {
        workspaceManagerDialog.open()
    }

    function captureWorkspaceSnapshotJson(): string {
        const mainTabs = []
        for (let i = 0; i < root.tabs.length; i += 1)
            mainTabs.push(root.tabState(root.tabs[i]))
        const splitTabStates = []
        for (let j = 0; j < root.splitTabs.length; j += 1)
            splitTabStates.push(root.tabState(root.splitTabs[j]))
        return JSON.stringify({
            "activeIndex": root.activeIndex,
            "tabs": mainTabs,
            "splitEnabled": ExplorerPrefs.splitEnabled,
            "splitRatio": root.splitRatio,
            "splitActiveIndex": root.splitActiveIndex,
            "splitTabs": splitTabStates
        })
    }

    function applyWorkspaceLayout(id: string, name: string, layoutJson: string): void {
        let layout = null
        try {
            layout = JSON.parse(layoutJson)
        } catch (error) {
            toast.show(qsTr("工作区配置解析失败"), true)
            return
        }
        if (!layout || !layout.tabs || layout.tabs.length === 0)
            return
        const nextTabs = []
        for (let i = 0; i < layout.tabs.length; i += 1) {
            const tab = root.createTab("")
            if (tab !== null) {
                root.restoreTabState(tab, layout.tabs[i])
                nextTabs.push(tab)
            }
        }
        if (nextTabs.length === 0)
            return
        const oldTabs = root.tabs
        root.tabs = nextTabs
        root.activeIndex = Math.max(0, Math.min(layout.activeIndex || 0, nextTabs.length - 1))
        for (let k = 0; k < oldTabs.length; k += 1) {
            if (oldTabs[k])
                oldTabs[k].dispose()
        }

        if (CompareBridge.active)
            CompareBridge.clear()

        if (layout.splitEnabled && layout.splitTabs && layout.splitTabs.length > 0) {
            const nextSplit = []
            for (let s = 0; s < layout.splitTabs.length; s += 1) {
                const st = root.createTab("")
                if (st !== null) {
                    root.restoreTabState(st, layout.splitTabs[s])
                    nextSplit.push(st)
                }
            }
            const oldSplit = root.splitTabs
            root.splitLoaded = true
            root.splitTabs = nextSplit
            root.splitActiveIndex = Math.max(0, Math.min(layout.splitActiveIndex || 0, nextSplit.length - 1))
            if (layout.splitRatio !== undefined && layout.splitRatio >= 0.1 && layout.splitRatio <= 0.9)
                root.splitRatio = layout.splitRatio
            for (let m = 0; m < oldSplit.length; m += 1) {
                if (oldSplit[m])
                    oldSplit[m].dispose()
            }
            ExplorerPrefs.setBool("splitEnabled", true)
        } else {
            ExplorerPrefs.setBool("splitEnabled", false)
        }

        root.applyRemotePolicy()
        root.syncFavorite()
        root.syncLayoutForActiveTab()
        toast.show(qsTr("已切换到工作区“%1”").arg(name), false)
    }

    /// The one path for the "属性" verb. The built-in sheet is the default;
    /// the native Windows property sheet is opt-in from settings and falls
    /// back to the built-in sheet when the shell has nothing to show.
    function openProperties(path) {
        if (path === undefined || path === null || path === "")
            return
        if (ExplorerPrefs.nativeProperties && Workspace.showNativeProperties(path))
            return
        propertiesDialog.open(path)
    }

    function openGenerateChecksums(paths, directory) {
        const list = paths !== undefined ? paths : root.shortcutSelection()
        if (list.length === 0) {
            toast.show(qsTr("请先选择要计算校验和的文件或文件夹"), true)
            return
        }
        const dir = directory !== undefined && directory !== ""
            ? directory : root.activeDirectory()
        if (dir === "" || root.remoteLocation || root.isRemotePath(dir)) {
            toast.show(qsTr("校验清单仅支持本地文件"), true)
            return
        }
        checksumDialog.openGenerate(list, dir)
    }

    function openVerifyChecksum(path) {
        const sel = path !== undefined && path !== ""
            ? path : (root.shortcutSelection().length === 1 ? root.shortcutSelection()[0] : "")
        if (sel === "" || root.remoteLocation || root.isRemotePath(sel)
                || !Workspace.isChecksumManifest(sel)) {
            toast.show(qsTr("请选择一个本地 .sha256 / .md5 / .sha1 清单文件"), true)
            return
        }
        checksumDialog.openVerify(sel)
    }

    /// Applies a measured folder total to whichever listing shows that path.
    /// Both panes are told; a model ignores paths it does not list.
    function applyFolderSize(path, size) {
        if (root.activeTab !== null)
            root.activeTab.listing.setDirectorySize(path, size)
        if (root.splitTab !== null)
            root.splitTab.listing.setDirectorySize(path, size)
    }

    function previewContext(path) {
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
        if (!quickPreview.open || quickPreview.paths.length !== 1)
            return
        const current = String(quickPreview.paths[0])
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
        quickPreview.show([nextPath], nextIndex, ctx.count,
                          root.neighborPaths(nextPath, ctx.model))
    }

    function togglePreview(path) {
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
            quickPreview.show([path], ctx.index, ctx.count, ctx.neighbors)
            return
        }
        root.inspectorVisible = true
        root.inspectorUserClosed = false
        inspector.showPaths([path], "", root.neighborPaths(path,
            root.activeTab !== null ? root.activeTab.listing : null))
    }

    /// The ancestors the breadcrumb bar folded into its `…`. The bar draws the
    /// button; the menu is the window's, the way every other menu here is.
    /// `split` says which pane the chosen ancestor belongs to, because the two
    /// panes keep separate trails.
    function openBreadcrumbMenu(x, y, names, paths, split) {
        root.expandedCrumbPath = ""
        root.contextKind = "breadcrumb"
        const items = []
        for (let index = 0; index < paths.length; index += 1)
            items.push({ id: "crumb:" + paths[index], label: names[index] })
        if (items.length === 0)
            return
        root.contextTab = split ? root.splitTab : null
        menu.openAt(x, y, items)
    }

    /// A segment's `>` lists the subdirectories inside it and flips to `⌄`
    /// while open.
    function openCrumbChildrenMenu(x, y, path, split) {
        root.expandedCrumbPath = ""
        if (!path || path === "")
            return
        const names = Workspace.subdirectories(path)
        if (names.length === 0) {
            toast.show(qsTr("这个位置没有子目录"), false)
            return
        }
        root.contextKind = "breadcrumb"
        root.contextTab = split ? root.splitTab : null
        const base = /^archive:/i.test(path)
            ? (path.endsWith("/") ? path : path + "/")
            : (/[\\/]$/.test(path)
                ? path
                : path + (path.indexOf("\\") >= 0 ? "\\" : "/"))
        const items = []
        for (let index = 0; index < names.length; index += 1) {
            const name = String(names[index])
            items.push({
                id: "crumb:" + base + name,
                glyph: "folder",
                label: name
            })
        }
        root.expandedCrumbSplit = split
        root.expandedCrumbPath = path
        menu.openAt(x, y, items)
    }

    /// A right-click anywhere on the breadcrumb bar. The trail is the folder
    /// itself, so the menu acts on that path rather than on an entry inside it:
    /// copy its path or name, open a terminal there, or turn the bar into the
    /// path editor. `split` says which pane's trail was clicked; only the
    /// primary bar has an editor to open.
    function openBreadcrumbBarMenu(x, y, split) {
        const tab = split ? root.splitTab : root.activeTab
        if (tab === null)
            return
        const path = tab.listing.path
        if (path === "")
            return
        const names = tab.listing.breadcrumbNames
        root.contextKind = "breadcrumbBar"
        root.contextTab = split ? tab : null
        root.contextList = null
        root.contextPath = path
        root.contextName = names.length > 0 ? names[names.length - 1] : path
        root.contextIsDir = true
        const remote = tab.listing.remote || root.isRemotePath(path)
        const items = [
            { id: "copyPath", glyph: "copy", label: qsTr("复制路径") },
            { id: "copyName", glyph: "text", label: qsTr("复制名称") },
            { id: "terminal", glyph: "terminal", label: qsTr("在终端中打开"), enabled: !remote }
        ]
        if (!split) {
            items.push({ separator: true })
            items.push({ id: "editPath", glyph: "pencil", label: qsTr("编辑路径") })
        }
        // A short menu keeps the hairline between its groups (§A4): with three
        // rows on one side and one on the other, a gap reads as nothing.
        menu.openAt(x, y, root.compactMenuItems(items), [], true)
    }

    function showTrashRowMenu(id, originalParent, x, y) {
        root.contextKind = "trash"
        root.contextTrashId = id
        root.contextTrashParent = originalParent
        menu.openAt(x, y, root.compactMenuItems([
            { id: "trashRestore", glyph: "undo", label: qsTr("恢复"),
              shortcut: root.chord("Enter") },
            { id: "trashOpenOriginal", glyph: "external", label: qsTr("打开原位置"),
              enabled: originalParent !== "" },
            { separator: true },
            { id: "trashPurge", glyph: "trash", label: qsTr("永久删除"),
              shortcut: root.chord("Delete"), danger: true }
        ]), [], true)
    }

    function showEmptyMenu(x, y) {
        root.openEmptyMenu(null, null, x, y)
    }

    function showSplitEmptyMenu(x, y) {
        root.openEmptyMenu(root.splitTab, root.splitList, x, y)
    }

    function openEmptyMenu(paneTab, paneList, x, y) {
        root.contextKind = "empty"
        root.contextTab = paneTab
        root.contextList = paneList
        root.contextPath = ""
        root.contextIsDir = true
        const panePath = paneTab !== null ? paneTab.listing.path : root.activePath
        const remote = paneTab !== null
            ? (paneTab.listing.remote || root.isRemotePath(panePath))
            : root.remoteLocation
        const isArchive = /^archive:/i.test(panePath)
        const writableArchive = isArchive && Workspace.isWritableArchive(panePath)
        root.contextBackgroundPath = panePath
        root.contextBackgroundReadOnly = (remote && !isArchive)
            || (isArchive && !writableArchive)
            || (!remote && !isArchive && Workspace.isReadOnlyPath(panePath))
        // The installed apps' `Directory\Background` commands belong to this
        // surface, not to the last row that was right-clicked. They arrive
        // asynchronously; the revision hook rebuilds this menu in place.
        if (!root.isRemotePath(panePath) && !isArchive)
            shellCommands.loadBackground(panePath)
        else
            shellCommands.clear()
        menu.openAt(x, y, root.emptyMenuItems(root.contextBackgroundReadOnly))
    }

    function emptyMenuItems(readOnlyPane) {
        const panePath = root.contextBackgroundPath
        const remote = root.contextBackgroundReadOnly || root.isRemotePath(panePath)
        const items = [
            { id: "newFolder", glyph: "folder", label: qsTr("新建文件夹"),
              enabled: !readOnlyPane, shortcut: root.chord("Mod+Shift+N") },
            { id: "newFile", glyph: "file", label: qsTr("新建文件"),
              enabled: !readOnlyPane },
            { id: "newFromTemplate", glyph: "file", label: qsTr("从模板新建"),
              enabled: !remote, submenu: root.templateSubmenu() },
            { separator: true },
            { id: "paste", glyph: "paste", label: qsTr("粘贴"),
              shortcut: root.shortcutDisplay("explorer.paste"),
              enabled: (!readOnlyPane && Workspace.clipboardMode !== "")
                  || (!remote && Workspace.clipboardPastable) },
            { id: "pasteShortcut", glyph: "link", label: qsTr("粘贴快捷方式"),
              enabled: Workspace.clipboardMode !== "" && !remote && !readOnlyPane },
            { id: "selectAll", glyph: "check", label: qsTr("全选"),
              shortcut: root.shortcutDisplay("explorer.selectAll") },
            { id: "refresh", glyph: "refresh", label: qsTr("刷新"),
              shortcut: root.shortcutDisplay("explorer.refresh") },
            { id: "toggleFlatten", glyph: "branch", label: qsTr("压平视图（展开子目录）"),
              checked: root.flattenActive,
              enabled: !remote,
              shortcut: root.shortcutDisplay("explorer.toggleFlatten") },
            { id: "findDuplicates", glyph: "copy", label: qsTr("查找重复文件…"),
              enabled: !remote,
              shortcut: root.shortcutDisplay("explorer.findDuplicates") },
            { id: "analyzeSpace", glyph: "drive", label: qsTr("空间占用分析…"),
              enabled: !remote,
              shortcut: root.shortcutDisplay("explorer.analyzeSpace") },
            { separator: true },
            { id: "terminal", glyph: "terminal", label: qsTr("在终端中打开"),
              enabled: !remote }
        ]
        // The applications' own background verbs, grouped per app. Absent when
        // nothing is registered, rather than an empty flyout.
        const extensions = root.shellCommandSubmenu()
        if (extensions.length > 0) {
            items.push({ separator: true })
            items.push({ id: "shellExtensions", label: qsTr("应用扩展"),
                         submenu: extensions })
        }
        return root.compactMenuItems(items)
    }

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

    function showSidebarMenu(kind, path, device, mounted, removable, x, y) {
        root.contextBackgroundPath = ""
        if (kind === "volume") {
            const caps = root.driveCapabilities
            const items = []
            if (mounted) {
                items.push({ id: "open", glyph: "drive", label: qsTr("打开") })
                items.push({ id: "openTab", glyph: "plus", label: qsTr("在新标签页打开") })
                items.push({ id: "openWindow", glyph: "window", label: qsTr("在新窗口打开") })
            } else {
                // An unmounted row has no path to open; mounting it is the
                // action, and the shell navigates once the mount point is known.
                items.push({ id: "mountDrive", glyph: "drive",
                             label: qsTr("挂载并打开") })
            }
            if (mounted)
                items.push({ separator: true })
            if (mounted && caps.eject && removable === true)
                items.push({ id: "ejectDrive", glyph: "drive", label: qsTr("弹出") })
            if (mounted && caps.unmount && path !== "/")
                items.push({ id: "unmountDrive", glyph: "drive", label: qsTr("卸载") })
            if (mounted && caps.format && removable === true)
                items.push({ id: "formatDrive", glyph: "archive", label: qsTr("格式化…"),
                             danger: true })
            if (caps.cleanup)
                items.push({ id: "cleanupDrive", glyph: "refresh", label: qsTr("存储清理…") })
            if (mounted && caps.encryption)
                items.push({ id: "encryptionDrive", glyph: "info", label: qsTr("磁盘加密状态") })
            if (mounted && caps.previousVersions)
                items.push({ id: "previousVersionsDrive", glyph: "clock",
                             label: qsTr("以前的版本…") })
            if (mounted && path !== "" && !root.isRemotePath(path))
                items.push({ id: "analyzeSpace", glyph: "drive", label: qsTr("空间占用分析…") })
            if (path !== "") {
                items.push({ separator: true })
                items.push({ id: "copyPath", glyph: "copy", label: qsTr("复制路径") })
            }
            menu.openAt(x, y, items)
            root.contextPath = path
            root.contextDevice = device !== undefined ? device : ""
            root.contextIsDir = true
            root.contextKind = "sidebar"
            root.contextTab = null
            root.contextList = null
            return
        }
        root.contextKind = "sidebar"
        root.contextTab = null
        root.contextList = null
        root.contextPath = path
        root.contextDevice = ""
        root.contextIsDir = true
        if (kind === "connection" || kind === "cloud") {
            menu.openAt(x, y, [
                { id: "open", glyph: kind === "connection" ? "network" : "cloud",
                  label: qsTr("打开") },
                { id: "openTab", glyph: "plus", label: qsTr("在新标签页打开") },
                { id: "openWindow", glyph: "window", label: qsTr("在新窗口打开") },
                { id: "copyPath", glyph: "copy", label: qsTr("复制路径") },
                { separator: true },
                { id: kind === "connection" ? "removeConnection" : "removeCloud",
                  glyph: "trash",
                  label: kind === "connection" ? qsTr("移除连接") : qsTr("移除云盘账户"),
                  danger: true }
            ])
            return
        }
        // Place rows carry their icon name after `place:`; the menu needs the
        // kind itself so it can offer "hide" and the model can resolve it back.
        const placeKind = kind.indexOf("place:") === 0
            ? kind.substring("place:".length) : ""
        const rowKind = placeKind !== "" ? "place" : kind
        const items = []
        if (rowKind === "favorite")
            items.push({ id: "removeFavorite", glyph: "star", label: qsTr("取消固定"),
                         danger: true })
        if (rowKind === "recent" && !root.isRemotePath(path))
            items.push({ id: "reveal", glyph: "folder", label: qsTr("在资源管理器中显示") })
        items.push({ id: "openTab", glyph: "plus", label: qsTr("在新标签页打开") })
        items.push({ id: "openWindow", glyph: "window", label: qsTr("在新窗口打开") })
        if (rowKind !== "favorite")
            items.push({ id: "favorite", glyph: "star", label: qsTr("固定到侧边栏") })
        if (!root.isRemotePath(path))
            items.push({ id: "analyzeSpace", glyph: "drive", label: qsTr("空间占用分析…") })
        items.push({ separator: true })
        items.push({ id: "copyPath", glyph: "copy", label: qsTr("复制路径") })
        if (placeKind !== "") {
            items.push({ separator: true })
            items.push({ id: "hidePlace:" + placeKind, glyph: "eye",
                         label: qsTr("从侧栏隐藏"), danger: true })
        }
        menu.openAt(x, y, items)
    }

    /// Forgets which entry the menu was opened on. Every action that reaches
    /// the window through the menu ends here, including the ones that only
    /// needed the path for a moment.
    function clearContext() {
        root.contextTab = null
        root.contextList = null
        root.contextKind = ""
        root.contextName = ""
        root.contextDevice = ""
        root.expandedCrumbPath = ""
    }

    /// The action bar's verbs, on the live selection rather than on a menu's
    /// captured target: the bar describes what is selected right now, and a
    /// click that opened a menu a moment ago must not redirect it. The long
    /// tail stays in the context menu; this runs only what the footer shows.
    function runActionBarAction(id) {
        const list = root.actionList
        if (list === null)
            return
        const paths = list.selectedPathList()
        if (paths.length === 0)
            return
        // Miller columns select across several models. Ask the pane that owns
        // the first selected row, not the tab's root listing: otherwise the
        // footer looked at the wrong index and treated folders as files.
        const model = list.selectionModel(paths)
        const first = paths[0]
        const firstIndex = list.selectionIndex(model, first)
        const firstIsDir = model !== null && model !== undefined
            && firstIndex >= 0 && model.isDirectoryAt(firstIndex)
        const many = paths.length > 1
        const directory = list.actionDirectory(paths)
        switch (id) {
        case "open":
            // One row: the same act as Enter. Several: open every file and
            // leave folders alone — navigating has no meaning for a set.
            if (!many) {
                list.activateSelectionPath(first)
                break
            }
            for (let index = 0; index < paths.length; index += 1) {
                if (!list.selectionIsDirectory(paths[index]))
                    list.activateSelectionPath(paths[index])
            }
            break
        case "cut":
            Workspace.setClipboard("cut", paths)
            break
        case "copy":
            Workspace.setClipboard("copy", paths)
            break
        case "paste":
            // A single folder is its own destination; anything else pastes
            // into the folder the bar belongs to.
            Workspace.pasteInto(!many && firstIsDir ? first : directory)
            break
        case "rename":
            if (many)
                bulkRenameDialog.open(paths)
            else
                root.renameInList(list, first)
            break
        case "trash":
            root.requestTrash(paths)
            break
        case "moveTo":
            moveToDialog.open(!many && firstIsDir ? first : directory, paths)
            break
        case "compress":
            // The format picker lives in the menu; the bar's one verb is the
            // default archive, which is what most compressions are.
            Workspace.compressEntries(paths, directory, "zip", "")
            break
        case "compareHashes":
            if (paths.length === 2 && !list.remote)
                Workspace.compareHashes(paths)
            break
        case "addToShelf":
            if (!list.remote && paths.length > 0) {
                ShelfStore.addPaths(paths)
                if (!root.sidebarShown)
                    root.setSidebarVisible(true)
                toast.show(qsTr("已加入暂存篮（%1 项）").arg(paths.length), false)
            }
            break
        }
    }

    /// The action bar's two menu buttons. 标签 reuses the row menu's tag rows;
    /// 更多 opens the complete first page, including commands that the footer
    /// folded away at this width. The menu's target is seeded from the live
    /// selection first, because `runMenuAction` resolves against the captured
    /// context, not against the bar.
    function openActionBarMenu(kind, x, y) {
        const list = root.actionList
        if (list === null)
            return
        const paths = list.selectedPathList()
        if (paths.length === 0)
            return
        const model = list.selectionModel(paths)
        const index = list.selectionIndex(model, paths[0])
        root.contextTab = root.splitList !== null && list === root.splitList
            ? root.splitTab : root.activeTab
        root.contextList = list
        root.contextPath = paths[0]
        root.contextIsDir = model !== null && model !== undefined
            && index >= 0 && model.isDirectoryAt(index)
        root.contextKind = "row"
        root.contextBackgroundPath = ""
        root.rowMenuMore = false
        if (kind === "tags") {
            menu.openAt(x, y, root.tagSubmenu())
            return
        }
        shellCommands.load(root.currentSelection(), paths[0])
        menu.openAt(x, y, root.rowMenuItems(), root.rowQuickMenuItems())
    }

    function openNewMenu(x: real, y: real): void {
        root.contextTab = root.activeTab
        root.contextList = root.actionList
        root.contextKind = "empty"
        root.contextBackgroundPath = root.activePath
        root.contextBackgroundReadOnly = root.remoteLocation
        const items = [
            { id: "newFolder", glyph: "folder", label: qsTr("新建文件夹"),
              enabled: root.folderActive && !root.remoteLocation,
              shortcut: root.chord("Mod+Shift+N") },
            { id: "newFile", glyph: "file", label: qsTr("新建文件"),
              enabled: root.folderActive && !root.remoteLocation },
            { id: "newFromTemplate", glyph: "file", label: qsTr("从模板新建"),
              enabled: root.folderActive && !root.remoteLocation,
              submenu: root.templateSubmenu() },
            { separator: true },
            { id: "newTab", glyph: "plus", label: qsTr("新建标签页"),
              shortcut: root.shortcutDisplay("app.newTab") },
            { id: "connectNetwork", glyph: "network", label: qsTr("连接网络存储…") }
        ]
        newMenu.openAt(x, y, items)
    }

    function runMenuAction(id) {
        if (id.indexOf("context:") === 0) {
            Workspace.invokeContextAction(id.substring("context:".length),
                                          root.currentSelection())
            root.clearContext()
            return
        }
        if (id.indexOf("customAction:") === 0) {
            Workspace.runCustomAction(id.substring("customAction:".length),
                                      root.currentSelection(), root.contextDirectory())
            root.clearContext()
            return
        }
        const path = root.contextPath
        const isDir = root.contextIsDir
        // A folded ancestor carries its destination in the id: the menu is
        // rebuilt from whatever the bar hid, so there is no state to look up.
        if (id.indexOf("crumb:") === 0) {
            root.navigatePane(root.contextTab, id.substring("crumb:".length))
            root.clearContext()
            return
        }
        // The installed apps' commands carry their own id after the prefix;
        // the selection captured by the menu is what they run on.
        if (id.indexOf("shell:") === 0) {
            // A background command's item is the folder itself: the menu's
            // target row does not exist there.
            const selection = root.contextKind === "empty"
                ? [root.contextBackgroundPath] : root.currentSelection()
            Workspace.invokeShellCommand(id.substring("shell:".length), selection)
            root.clearContext()
            return
        }
        if (id.indexOf("hidePlace:") === 0) {
            Workspace.hidePlace(id.substring("hidePlace:".length))
            root.clearContext()
            return
        }
        // The templates submenu carries the template path in the id; the menu
        // has no per-row state once it is open.
        if (id.indexOf("template:") === 0) {
            root.promptFromTemplate(id.substring("template:".length))
            root.clearContext()
            return
        }
        if (id === "openTemplates") {
            Workspace.openTemplatesDirectory()
            root.clearContext()
            return
        }
        if (id === "chooseTemplates") {
            root.clearContext()
            root.chooseTemplatesFolder()
            return
        }
        if (id === "templateNone") {
            root.clearContext()
            return
        }
        // The palette's type menu: the id says which family, because the menu
        // itself carries no state once it is open.
        if (id.indexOf("family:") === 0) {
            const list = root.actionList
            if (list !== null) {
                const count = list.selectFamily(id.substring("family:".length))
                if (count === 0)
                    toast.show(qsTr("没有这类文件"), false)
            }
            root.clearContext()
            return
        }
        // The tag submenu toggles one tag over the captured selection.
        if (id.indexOf("tag:") === 0) {
            const tag = id.substring("tag:".length)
            const paths = root.currentSelection()
            if (tag === "__clear")
                TagStore.clearTags(paths)
            else if (tag !== "none")
                TagStore.toggleTag(paths, tag)
            root.clearContext()
            return
        }
        // The open-with submenu carries the handler's executable path in the
        // id; the menu has no per-row state once it is open.
        if (id.indexOf("openWithApp:") === 0) {
            Workspace.openWithApp(path, id.substring("openWithApp:".length), false)
            root.clearContext()
            return
        }
        // The row menu's second page: the same panel, different rows, at the
        // coordinates it already occupies.
        if (id === "moreMenu") {
            root.rowMenuMore = true
            menu.openAt(menu.openX, menu.openY, root.rowMoreMenuItems(), [])
            return
        }
        if (id === "menuBack") {
            root.rowMenuMore = false
            menu.openAt(menu.openX, menu.openY, root.rowMenuItems(), root.rowQuickMenuItems())
            return
        }
        if (id.indexOf("tabSwitch:") === 0) {
            const targetIndex = parseInt(id.substring("tabSwitch:".length), 10)
            if (!isNaN(targetIndex) && targetIndex >= 0 && targetIndex < root.tabs.length)
                root.activeIndex = targetIndex
            root.clearContext()
            return
        }
        if (id === "tabNew") {
            root.addTabHere()
            root.clearContext()
            return
        }
        switch (id) {
        case "open":
            if (isDir)
                root.navigatePane(root.contextTab, path)
            else if (!root.rowMenuRemote() && Workspace.isBrowsableArchive(path))
                root.navigatePane(root.contextTab, "archive:" + path + "!")
            else
                Workspace.openPath(path)
            break
        case "openTab":
            root.addTab(!isDir && !root.rowMenuRemote() && Workspace.isBrowsableArchive(path)
                ? "archive:" + path + "!" : path)
            break
        case "openWindow":
            root.newWindowAt(!isDir && !root.rowMenuRemote() && Workspace.isBrowsableArchive(path)
                ? "archive:" + path + "!" : path)
            break
        case "reveal":
            // A row menu reveals the whole selection; other menus address the
            // one row they name.
            Workspace.revealPaths(root.contextKind === "row" ? root.currentSelection() : [path])
            break
        case "openWith":
            if (Workspace.openWithPickerSupported) {
                openWithDialog.open(path)
            } else {
                // Windows: the native dialog also owns the association UI.
                Workspace.openWith(path)
            }
            break
        case "openWithMore":
            Workspace.openWith(path)
            break
        case "terminal":
            Workspace.openTerminal(path !== "" ? path : root.contextDirectory())
            break
        case "preview":
            root.togglePreview(path)
            break
        case "copyPath":
            if (Workspace.copyText(path))
                toast.show(qsTr("已复制路径"), false)
            else
                toast.show(qsTr("无法写入剪贴板"), true)
            break
        case "share":
            root.shareSelection()
            break
        case "copyName":
            if (Workspace.copyText(root.contextName))
                toast.show(qsTr("已复制名称"), false)
            else
                toast.show(qsTr("无法写入剪贴板"), true)
            break
        case "editPath":
            root.beginPathEditing()
            break
        case "moveTo":
            moveToDialog.open(root.contextDirectory(), root.currentSelection())
            break
        case "addToShelf":
            if (!root.rowMenuRemote()) {
                const chosen = root.currentSelection()
                if (chosen.length > 0) {
                    ShelfStore.addPaths(chosen)
                    if (!root.sidebarShown)
                        root.setSidebarVisible(true)
                    toast.show(qsTr("已加入暂存篮（%1 项）").arg(chosen.length), false)
                }
            }
            break
        case "toggleFlatten":
            root.toggleFlatten()
            break
        case "bulkRename":
            bulkRenameDialog.open(root.currentSelection())
            break
        case "fileLocksmith":
            locksmithDialog.open(root.currentSelection())
            break
        case "properties":
            root.openProperties(path)
            break
        case "copy":
            Workspace.setClipboard("copy", root.currentSelection())
            break
        case "cut":
            Workspace.setClipboard("cut", root.currentSelection())
            break
        case "paste":
            Workspace.pasteInto(isDir && path !== "" ? path : root.contextDirectory())
            break
        case "pasteShortcut":
            Workspace.pasteShortcutInto(isDir && path !== "" ? path : root.contextDirectory())
            break
        case "createShortcut":
            Workspace.createShortcuts(root.currentSelection(), root.contextDirectory())
            break
        case "duplicate":
            Workspace.duplicateEntries(root.currentSelection())
            break
        case "compressZip":
            root.startCompress("zip", false)
            break
        case "compressZipEncrypted":
            root.startCompress("zip", true)
            break
        case "compressTar":
            root.startCompress("tar", false)
            break
        case "compressTarGz":
            root.startCompress("tar.gz", false)
            break
        case "compress7z":
            root.startCompress("7z", false)
            break
        case "compress7zEncrypted":
            root.startCompress("7z", true)
            break
        case "extractHere":
            root.startExtract(path)
            break
        case "extractTo":
            root.startExtractTo(path)
            break
        case "rename":
            root.renameInList(root.contextList, path)
            break
        case "ejectDrive":
            Workspace.ejectDrive(path)
            break
        case "unmountDrive":
            Workspace.unmountDrive(path)
            break
        case "mountDrive":
            Workspace.mountDrive(root.contextDevice !== "" ? root.contextDevice : path)
            break
        case "formatDrive":
            Workspace.formatDrive(path)
            break
        case "cleanupDrive":
            Workspace.openStorageCleanup()
            break
        case "encryptionDrive":
            Workspace.driveEncryptionStatus(path)
            break
        case "previousVersionsDrive":
            Workspace.openPreviousVersions(path)
            break
        case "measureSize":
            Workspace.measureFolders(root.currentSelection())
            break
        case "compareHashes":
            Workspace.compareHashes(root.currentSelection())
            break
        case "findDuplicates":
            root.openFindDuplicates(root.contextDirectory())
            break
        case "analyzeSpace":
            root.openSpaceAnalyzer(root.contextIsDir && path !== "" ? path : root.contextDirectory())
            break
        case "generateChecksums":
            root.openGenerateChecksums(root.currentSelection(), root.contextDirectory())
            break
        case "verifyChecksum":
            root.openVerifyChecksum(path)
            break
        case "tabDuplicate":
            root.duplicateTab(root.tabMenuIndex)
            break
        case "tabPin":
            root.toggleTabPin(root.tabMenuIndex)
            break
        case "tabLockRoot":
            root.toggleTabLock(root.tabMenuIndex)
            break
        case "tabGoLockedRoot":
            if (root.tabMenuIndex >= 0 && root.tabMenuIndex < root.tabs.length
                    && root.tabs[root.tabMenuIndex] !== null)
                root.tabs[root.tabMenuIndex].goLockedRoot()
            break
        case "tabClose":
            root.closeTab(root.tabMenuIndex)
            break
        case "tabCloseOthers":
            root.closeOtherTabs(root.tabMenuIndex)
            break
        case "tabCloseLeft":
            root.closeTabsBeside(root.tabMenuIndex, -1)
            break
        case "tabCloseRight":
            root.closeTabsBeside(root.tabMenuIndex, 1)
            break
        case "tabReopen":
            root.reopenClosedTab()
            break
        case "favorite":
            Workspace.addFavorite(path)
            break
        case "removeFavorite":
            Workspace.removeFavorite(path)
            break
        case "removeConnection":
            Workspace.deleteConnection(path)
            break
        case "removeCloud":
            Workspace.deleteCloudAccount(path)
            break
        case "trash":
            root.requestTrash(root.currentSelection())
            break
        case "remoteDelete":
            root.requestRemoteDelete(root.currentSelection())
            break
        case "delete":
            root.requestPermanentDelete(root.currentSelection())
            break
        case "newFolder":
            root.promptCreate(true)
            break
        case "newFile":
            root.promptCreate(false)
            break
        case "selectAll":
            if (root.contextList !== null)
                root.contextList.selectAll()
            else
                fileList.selectAll()
            break
        case "refresh":
            if (root.contextTab !== null)
                root.contextTab.listing.reload()
            else if (root.activeTab !== null)
                root.activeTab.listing.reload()
            break
        case "trashRestore":
            root.restoreTrash(root.trashTargetIds())
            break
        case "trashOpenOriginal":
            if (root.contextTrashParent !== "")
                root.navigate(root.contextTrashParent)
            break
        case "trashPurge":
            root.requestTrashPurge(root.trashTargetIds())
            break
        }
        root.clearContext()
    }

    function reloadAfterOperation(kind, focus) {
        if (root.activeTab === null)
            return
        const trashKinds = ["trash", "restore_trash", "purge_trash", "empty_trash"]
        // The sidebar shows the bin's item count too, so the model has to be
        // re-read after a trash operation even while another folder is on
        // screen.
        if (trashKinds.indexOf(kind) >= 0)
            trashModel.refresh()
        const reloadKinds = ["create", "rename", "trash", "delete", "copy", "move",
                             "duplicate", "shortcut", "compress", "extract", "undo", "redo",
                             "properties", "contextReload"]
        if (reloadKinds.indexOf(kind) < 0)
            return
        root.activeTab.listing.reload()
        if (root.splitTab !== null)
            root.splitTab.listing.reload()
        if (focus !== "") {
            fileList.focusPath(focus)
            // §7.1.7: the row a creation just landed on keeps one beat of
            // highlight. A rename is not a new row, so it only takes focus.
            if (kind === "create")
                fileList.flashRow(focus)
        }
    }

    function modalClosed() {
        Qt.callLater(function () {
            if (root.modalOpen)
                return
            // "Edit path" opened the editor from the bar's menu. The menu is
            // gone by now, so the field can take the caret that would otherwise
            // fall through to the listing below.
            if (root.pathEditing) {
                locator.focusAddress()
                return
            }
            if (root.overviewActive)
                overviewView.takeFocus()
            else if (root.trashActive)
                trashView.takeFocus()
            else if (root.settingsActive)
                settingsView.takeFocus()
            else if (root.splitActive && root.splitFocused && root.splitList !== null)
                root.splitList.takeFocus()
            else
                fileList.takeFocus()
        })
    }

    function openSystemTerminal(path) {
        if (root.remoteLocation) {
            toast.show(qsTr("终端只能打开本地目录"), false)
            return
        }
        const target = path !== "" ? path : root.activePath
        if (target !== "")
            Workspace.openTerminal(target)
    }

    function toggleTerminal() {
        if (!root.folderActive)
            return
        if (root.remoteLocation) {
            toast.show(qsTr("终端只能打开本地目录"), false)
            return
        }
        root.terminalActive = !root.terminalActive
        if (root.terminalActive) {
            root.terminalLoaded = true
            Qt.callLater(root.focusTerminalPanel)
        } else if (root.trashActive) {
            trashView.takeFocus()
        } else {
            fileList.takeFocus()
        }
    }

    function focusTerminalPanel() {
        const panel = terminalLoader.item as TerminalPanel
        if (panel !== null)
            panel.focusTerminal()
    }

    function jumpTerminalToFolder() {
        const panel = terminalLoader.item as TerminalPanel
        if (panel !== null)
            panel.jumpToFolder()
    }

    Connections {
        target: Workspace

        function onFavoritesChanged() {
            root.syncFavorite()
            overviewModelInstance.refresh()
        }

        function onPlacesChanged() {
            overviewModelInstance.refresh()
        }

        function onVolumesChanged() {
            overviewModelInstance.refresh()
        }

        function onDriveEncryptionReady(status) {
            confirmDialog.open(qsTr("磁盘加密状态"), status, qsTr("关闭"), false)
            root.confirmMode = ""
        }

        function onChecksumVerifyRequested(path) {
            checksumDialog.openVerify(path)
        }

        function onOperationFinished(kind, focus) {
            if (ShelfStore.count > 0)
                ShelfStore.refresh()
            if (kind === "openWith" && openWithDialog.shown) {
                openWithDialog.close()
                root.modalClosed()
            }
            if (kind === "compress" || kind === "extract") {
                root.resetArchiveState()
                if (passwordDialog.shown) {
                    passwordDialog.close()
                    root.modalClosed()
                }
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
                Qt.callLater(function () { root.refreshCompareIfActive(true) })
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

        function onCompareFinished(equal) {
            toast.show(equal
                ? qsTr("SHA-256 相同：两个文件内容一致")
                : qsTr("SHA-256 不同：两个文件内容不一致"), !equal)
        }

        function onFolderSizesMeasured(sizes) {
            let entries = []
            try {
                entries = JSON.parse(sizes)
            } catch (error) {
                return
            }
            for (let index = 0; index < entries.length; ++index)
                root.applyFolderSize(entries[index].path, entries[index].size)
        }

        function onOperationFailed(kind, message) {
            if (kind === "openWith" && openWithDialog.shown) {
                openWithDialog.showError(message)
                return
            }
            if (passwordDialog.shown && kind === root.archiveMode) {
                passwordDialog.showError(message)
                return
            }
            if (kind === "compress" || kind === "extract")
                root.resetArchiveState()
            toast.show(root.localizeBackend(message), true)
        }

        function onOperationInUse(recordId, kind, targetName, paths, detail, holdersJson, retryable) {
            if (kind === "compress" || kind === "extract")
                root.resetArchiveState()
            if (passwordDialog.shown && kind === root.archiveMode) {
                passwordDialog.close()
                root.modalClosed()
            }
            // Clear any optimistic trash banner before presenting the blocking lock.
            toast.dismissAll()
            locksmithDialog.openInUse(recordId, kind, targetName, paths, detail, holdersJson, retryable)
        }

        function onArchivePasswordRequired(target, message) {
            root.requestArchivePassword(target, message)
        }

        function onConnectionTestFinished(ok, message) {
            if (connectDialog.shown)
                connectDialog.applyTestResult(ok, message)
        }

        function onConnectionSaveFinished(ok, id, message) {
            if (!ok) {
                if (connectDialog.shown)
                    connectDialog.applySaveError(message)
                else
                    toast.show(root.localizeBackend(message), true)
                return
            }
            if (connectDialog.shown) {
                connectDialog.close()
                root.modalClosed()
            }
            toast.show(qsTr("连接已保存"), false)
            if (id !== "")
                root.navigate(id)
        }

        function onCloudAuthorizeFinished(ok, message) {
            const pending = root.cloudPending
            root.cloudPending = false
            if (!ok) {
                if (cloudDialog.shown)
                    cloudDialog.applyError(message)
                else
                    toast.show(root.localizeBackend(message), true)
                return
            }
            if (cloudDialog.shown) {
                cloudDialog.close()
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

        function onGitOperationFailed(operation, message) {
            if (operation === "create" && gitPanel.shown && gitPanel.creating)
                return
            toast.show(root.localizeBackend(message), true)
        }

        function onOperationInUse(recordId, kind, targetName, paths, detail, holdersJson, retryable) {
            if (kind === "compress" || kind === "extract")
                root.resetArchiveState()
            if (passwordDialog.shown && kind === root.archiveMode) {
                passwordDialog.close()
                root.modalClosed()
            }
            // Clear any optimistic trash banner before presenting the blocking lock.
            toast.dismissAll()
            locksmithDialog.openInUse(recordId, kind, targetName, paths, detail, holdersJson, retryable)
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
                title: root.title
                tabs: root.tabs
                activeIndex: root.activeIndex
                hostWindow: root
                accent: root.accent

                // Native hit test input. Without this the chips sit inside the
                // caption and a click on a tab starts a window drag instead of
                // activating it. The bar is full-width, so its own numbers are
                // already window coordinates; the native setter clamps the
                // right edge against the button columns. The chips and the
                // pinned `+` are separate bands, so the blank strip between
                // them stays a native drag handle.
                function pushCaptionBand() {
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

        Rectangle {
            id: pathBar
            width: parent.width
            height: Theme.shellNav
            color: Theme.toolbar
            /// The address field's completion list hangs below the bar, so the
            /// bar has to paint above the body that follows it in the column.
            z: 20

            Rectangle {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                visible: !searchFilterBar.visible
                height: Theme.ruleWidth(Screen.devicePixelRatio)
                color: Theme.hairline
            }

            // The toolbar is a model, not a fixed row: every action is a
            // Loader over `toolbarLeadingItems`/`toolbarTrailingItems`, so a
            // drag reorders it and the order survives a restart. The nav
            // buttons keep their box when they cannot act, so the address bar
            // never shifts under the pointer. The action components are
            // declared first so both Repeaters can bind `sourceComponent`
            // directly during creation without `Qt.callLater`.
            function toolbarComponent(id) {
                switch (id) {
                case "back": return backToolbarComponent
                case "forward": return forwardToolbarComponent
                case "up": return upToolbarComponent
                case "refresh": return refreshToolbarComponent
                case "search": return searchToolbarComponent
                case "trash": return trashToolbarComponent
                case "view": return viewToolbarComponent
                case "more": return moreToolbarComponent
                case "newFolder": return newFolderToolbarComponent
                case "split": return splitToolbarComponent
                case "terminal": return terminalToolbarComponent
                case "copyPath": return copyPathToolbarComponent
                case "hidden": return hiddenToolbarComponent
                }
                return null
            }

            Component {
                id: backToolbarComponent
                Rectangle {
                    width: Theme.toolbarButton
                    height: Theme.toolbarButton
                    implicitWidth: width
                    implicitHeight: height
                    radius: width / 2
                    color: root.canGoBack && backMouse.containsMouse
                        ? Theme.hover : "transparent"
                    opacity: root.canGoBack ? 1 : 0.34

                    Behavior on color {
                        enabled: Theme.motion
                        ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                    }

                    InkRipple { id: backRipple; radius: Theme.toolbarButton / 2 }

                    readonly property bool canGo: root.canGoBack

                    Glyph {
                        anchors.centerIn: parent
                        width: Theme.toolbarIcon
                        height: Theme.toolbarIcon
                        kind: "arrowLeft"
                        tint: backMouse.containsMouse && parent.canGo
                            ? root.textColor : root.mutedColor
                    }

                    Accessible.role: Accessible.Button
                    Accessible.name: qsTr("后退")

                    activeFocusOnTab: canGo || activeFocus
                    border.width: activeFocus ? 2 : 0
                    border.color: Theme.accent
                    Keys.onReturnPressed: {
                        if (canGo) {
                            backRipple.pulse()
                            root.goBack()
                        }
                    }
                    Keys.onSpacePressed: {
                        if (canGo) {
                            backRipple.pulse()
                            root.goBack()
                        }
                    }

                    MouseArea {
                        id: backMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                        enabled: parent.canGo
                        onPressed: function (mouse) { backRipple.burst(mouse.x, mouse.y) }
                        onReleased: backRipple.release()
                        onCanceled: backRipple.release()
                        onClicked: root.goBack()
                    }

                    ToolTip { text: qsTr("后退") }
                }
            }

            Component {
                id: forwardToolbarComponent
                Rectangle {
                    width: Theme.toolbarButton
                    height: Theme.toolbarButton
                    implicitWidth: width
                    implicitHeight: height
                    radius: width / 2
                    color: root.canGoForward && forwardMouse.containsMouse
                        ? Theme.hover : "transparent"
                    opacity: root.canGoForward ? 1 : 0.34

                    Behavior on color {
                        enabled: Theme.motion
                        ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                    }

                    InkRipple { id: forwardRipple; radius: Theme.toolbarButton / 2 }

                    readonly property bool canGo: root.canGoForward

                    Glyph {
                        anchors.centerIn: parent
                        width: Theme.toolbarIcon
                        height: Theme.toolbarIcon
                        kind: "arrowRight"
                        tint: forwardMouse.containsMouse && parent.canGo
                            ? root.textColor : root.mutedColor
                    }

                    Accessible.role: Accessible.Button
                    Accessible.name: qsTr("前进")

                    activeFocusOnTab: canGo || activeFocus
                    border.width: activeFocus ? 2 : 0
                    border.color: Theme.accent
                    Keys.onReturnPressed: {
                        if (canGo) {
                            forwardRipple.pulse()
                            root.goForward()
                        }
                    }
                    Keys.onSpacePressed: {
                        if (canGo) {
                            forwardRipple.pulse()
                            root.goForward()
                        }
                    }

                    MouseArea {
                        id: forwardMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                        enabled: parent.canGo
                        onPressed: function (mouse) { forwardRipple.burst(mouse.x, mouse.y) }
                        onReleased: forwardRipple.release()
                        onCanceled: forwardRipple.release()
                        onClicked: root.goForward()
                    }

                    ToolTip { text: qsTr("前进") }
                }
            }

            Component {
                id: upToolbarComponent
                Rectangle {
                    width: Theme.toolbarButton
                    height: Theme.toolbarButton
                    implicitWidth: width
                    implicitHeight: height
                    radius: width / 2
                    color: root.folderActive && upMouse.containsMouse
                        ? Theme.hover : "transparent"
                    opacity: root.folderActive ? 1 : 0.34

                    Behavior on color {
                        enabled: Theme.motion
                        ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                    }

                    InkRipple { id: upRipple; radius: Theme.toolbarButton / 2 }

                    Glyph {
                        anchors.centerIn: parent
                        width: Theme.toolbarIcon
                        height: Theme.toolbarIcon
                        kind: "arrowUp"
                        tint: upMouse.containsMouse && root.folderActive
                            ? root.textColor : root.mutedColor
                    }

                    Accessible.role: Accessible.Button
                    Accessible.name: qsTr("上一级")

                    activeFocusOnTab: root.folderActive || activeFocus
                    border.width: activeFocus ? 2 : 0
                    border.color: Theme.accent
                    Keys.onReturnPressed: {
                        if (root.folderActive) {
                            upRipple.pulse()
                            root.goUp()
                        }
                    }
                    Keys.onSpacePressed: {
                        if (root.folderActive) {
                            upRipple.pulse()
                            root.goUp()
                        }
                    }

                    MouseArea {
                        id: upMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                        enabled: root.folderActive
                        onPressed: function (mouse) { upRipple.burst(mouse.x, mouse.y) }
                        onReleased: upRipple.release()
                        onCanceled: upRipple.release()
                        onClicked: root.goUp()
                    }

                    ToolTip { text: qsTr("上一级") }
                }
            }

            Component {
                id: refreshToolbarComponent
                Rectangle {
                    id: refreshToolbarButton
                    width: Theme.toolbarButton
                    height: Theme.toolbarButton
                    implicitWidth: width
                    implicitHeight: height
                    radius: width / 2
                    color: root.folderActive && refreshMouse.containsMouse
                        ? Theme.hover : "transparent"
                    opacity: root.folderActive ? 1 : 0.34

                    Behavior on color {
                        enabled: Theme.motion
                        ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                    }

                    InkRipple { id: refreshRipple; radius: Theme.toolbarButton / 2 }

                    function trigger() {
                        if (root.folderActive && root.activeTab !== null)
                            root.activeTab.listing.reload()
                        else if (root.trashActive)
                            trashModel.refresh()
                        else if (root.overviewActive)
                            overviewModelInstance.refresh()
                    }

                    Glyph {
                        anchors.centerIn: parent
                        width: Theme.toolbarIcon
                        height: Theme.toolbarIcon
                        kind: "refresh"
                        tint: refreshMouse.containsMouse && root.folderActive
                            ? root.textColor : root.mutedColor
                    }

                    Accessible.role: Accessible.Button
                    Accessible.name: qsTr("刷新")

                    activeFocusOnTab: root.folderActive || activeFocus
                    border.width: activeFocus ? 2 : 0
                    border.color: Theme.accent
                    Keys.onReturnPressed: {
                        refreshRipple.pulse()
                        trigger()
                    }
                    Keys.onSpacePressed: {
                        refreshRipple.pulse()
                        trigger()
                    }

                    MouseArea {
                        id: refreshMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onPressed: function (mouse) { refreshRipple.burst(mouse.x, mouse.y) }
                        onReleased: refreshRipple.release()
                        onCanceled: refreshRipple.release()
                        onClicked: refreshToolbarButton.trigger()
                    }

                    ToolTip { text: qsTr("刷新") }
                }
            }

            // ── Search ────────────────────────────────────────────────────
            Component {
                id: searchToolbarComponent
                Item {
                    id: searchSlot

                    height: Theme.toolbarButton
                    width: Theme.toolbarButton
                    implicitWidth: width
                    implicitHeight: height
                    visible: root.folderActive

                    opacity: root.remoteLocation ? 0.35 : 1

                    activeFocusOnTab: !root.remoteLocation || activeFocus
                    Keys.onReturnPressed: {
                        searchRipple.pulse()
                        root.openSearch()
                    }
                    Keys.onSpacePressed: {
                        searchRipple.pulse()
                        root.openSearch()
                    }

                    Rectangle {
                        anchors.fill: parent
                        radius: width / 2
                        color: root.searchOpen
                            ? Theme.selection
                            : (searchIconMouse.containsMouse ? Theme.hover : "transparent")
                        border.width: searchSlot.activeFocus ? 2 : 0
                        border.color: Theme.accent

                        Behavior on color {
                            enabled: Theme.motion
                            ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                        }

                        InkRipple { id: searchRipple; radius: Theme.toolbarButton / 2 }

                        Glyph {
                            anchors.centerIn: parent
                            width: Theme.toolbarIcon
                            height: Theme.toolbarIcon
                            kind: "search"
                            tint: root.searchOpen ? Theme.selectionInk
                                : (searchIconMouse.containsMouse && !root.remoteLocation
                                    ? root.textColor : root.mutedColor)
                        }

                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("搜索")

                        MouseArea {
                            id: searchIconMouse
                            anchors.fill: parent
                            enabled: !root.remoteLocation
                            hoverEnabled: true
                            cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                            onPressed: function (mouse) { searchRipple.burst(mouse.x, mouse.y) }
                            onReleased: searchRipple.release()
                            onCanceled: searchRipple.release()
                            onClicked: root.openSearch()
                        }

                        ToolTip { text: qsTr("搜索") }
                    }
                }
            }

            // ── Trash ─────────────────────────────────────────────────────
            // Emptying the bin is a text action that only exists here, and only
            // while there is something to empty. The hover is the only place it
            // turns dangerous.
            Component {
                id: trashToolbarComponent
                Rectangle {
                    id: trashClear
                    // Longer translations (e.g. "Очистить", "空にする") widen
                    // this text action instead of overflowing a fixed 44 dp.
                    width: visible ? Math.max(48, trashClearLabel.implicitWidth + 24) : 0
                    height: Theme.toolbarButton
                    implicitWidth: width
                    implicitHeight: height
                    radius: height / 2
                    visible: root.trashActive && trashModel.count > 0
                    color: trashClearMouse.containsMouse ? Theme.hover : "transparent"

                    Text {
                        id: trashClearLabel
                        anchors.centerIn: parent
                        text: qsTr("清空")
                        color: trashClearMouse.containsMouse ? Theme.danger : root.mutedColor
                        font.pixelSize: Theme.typeCaption
                    }

                    Accessible.role: Accessible.Button
                    Accessible.name: qsTr("清空回收站")

                    activeFocusOnTab: trashClear.visible || trashClear.activeFocus
                    border.width: trashClear.activeFocus ? 2 : 0
                    border.color: Theme.accent
                    Keys.onReturnPressed: root.requestEmptyTrash()
                    Keys.onSpacePressed: root.requestEmptyTrash()

                    ToolTip { text: qsTr("清空回收站…") }

                    MouseArea {
                        id: trashClearMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        onClicked: root.requestEmptyTrash()
                    }
                }
            }

            // ── View ──────────────────────────────────────────────────────
            // An M3 Expressive connected button group switches the view
            // directly (list / grid / column), the way Finder and Files put a
            // segmented view switcher in the toolbar; the trailing chevron
            // opens the full display menu (sort, group, density, columns).
            Component {
                id: viewToolbarComponent
                Item {
                    id: viewSlot
                    width: viewGroup.implicitWidth + 24
                    height: Theme.toolbarButton
                    implicitWidth: width
                    implicitHeight: height
                    visible: root.folderActive

                    ButtonGroup {
                        id: viewGroup
                        anchors.left: parent.left
                        anchors.verticalCenter: parent.verticalCenter
                        segmentHeight: Theme.toolbarButton
                        iconEdge: 18
                        model: [
                            { id: "list", glyph: "list", tip: qsTr("列表视图") },
                            { id: "grid", glyph: "grid", tip: qsTr("网格视图") },
                            { id: "column", glyph: "column", tip: qsTr("分栏视图") }
                        ]
                        currentId: ExplorerPrefs.viewMode
                        onSelected: function (id) { ExplorerPrefs.setString("viewMode", id) }
                    }

                    Item {
                        id: viewMenuButton
                        anchors.right: parent.right
                        anchors.verticalCenter: parent.verticalCenter
                        width: 24
                        height: Theme.toolbarButton

                        activeFocusOnTab: root.folderActive || activeFocus
                        Keys.onReturnPressed: root.openDisplayMenu()
                        Keys.onSpacePressed: root.openDisplayMenu()

                        Rectangle {
                            anchors.fill: parent
                            radius: width / 2
                            color: viewMenuMouse.containsMouse || displayMenu.shown
                                ? Theme.hover : "transparent"
                            border.width: viewMenuButton.activeFocus ? 2 : 0
                            border.color: Theme.accent

                            Glyph {
                                anchors.centerIn: parent
                                width: 11
                                height: 11
                                kind: "chevronDown"
                                tint: viewMenuMouse.containsMouse || displayMenu.shown
                                    ? root.textColor : root.mutedColor
                            }
                        }

                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("显示菜单")
                        Accessible.onPressAction: root.openDisplayMenu()

                        MouseArea {
                            id: viewMenuMouse
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: root.openDisplayMenu()
                        }

                        ToolTip { text: qsTr("排序、分组与密度") }
                    }
                }
            }

            // ── More ──────────────────────────────────────────────────────
            // Refresh, the visibility toggles, filters and settings live here
            // now that the sidebar gives up its hamburger and the status bar
            // gives up its settings text.
            Component {
                id: moreToolbarComponent
                Item {
                    id: moreSlot
                    width: Theme.toolbarButton
                    height: Theme.toolbarButton
                    implicitWidth: width
                    implicitHeight: height

                    activeFocusOnTab: true
                    Keys.onReturnPressed: {
                        moreRipple.pulse()
                        moreSlot.openMenu()
                    }
                    Keys.onSpacePressed: {
                        moreRipple.pulse()
                        moreSlot.openMenu()
                    }

                    function openMenu() {
                        root.openMoreMenu()
                    }

                    Rectangle {
                        anchors.fill: parent
                        radius: width / 2
                        color: moreMouse.containsMouse || moreMenu.shown
                            ? Theme.hover : "transparent"
                        border.width: moreSlot.activeFocus ? 2 : 0
                        border.color: Theme.accent

                        Behavior on color {
                            enabled: Theme.motion
                            ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                        }

                        InkRipple { id: moreRipple; radius: Theme.toolbarButton / 2 }

                        Glyph {
                            anchors.centerIn: parent
                            width: Theme.toolbarIcon
                            height: Theme.toolbarIcon
                            kind: "more"
                            tint: moreMouse.containsMouse || moreMenu.shown
                                ? root.textColor : root.mutedColor
                        }
                    }

                    Accessible.role: Accessible.Button
                    Accessible.name: qsTr("更多")
                    Accessible.onPressAction: moreSlot.openMenu()

                    MouseArea {
                        id: moreMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onPressed: function (mouse) { moreRipple.burst(mouse.x, mouse.y) }
                        onReleased: moreRipple.release()
                        onCanceled: moreRipple.release()
                        onClicked: moreSlot.openMenu()
                    }

                    ToolTip { text: qsTr("更多") }
                }
            }

            component ToolbarExtraButton: Item {
                id: extraBtn
                property string glyph: "folder"
                property string tip: ""
                property bool active: false
                property bool available: true
                /// Whether the action belongs on the bar for this surface.
                /// `visible` is not enough: a narrow window or open search
                /// hides the Loader, and that hides the child item's
                /// `visible` too, while the overflow menu still needs to
                /// know which folded actions exist.
                property bool present: true
                signal triggered()

                visible: present
                width: visible ? Theme.toolbarButton : 0
                height: Theme.toolbarButton
                implicitWidth: width
                implicitHeight: height
                opacity: available ? 1 : 0.42
                activeFocusOnTab: visible && available
                Keys.onReturnPressed: if (available) { extraRipple.pulse(); triggered() }
                Keys.onSpacePressed: if (available) { extraRipple.pulse(); triggered() }

                Accessible.role: Accessible.Button
                Accessible.name: extraBtn.tip
                Accessible.checkable: true
                Accessible.checked: extraBtn.active
                Accessible.onPressAction: if (extraBtn.available) extraBtn.triggered()

                Rectangle {
                    anchors.fill: parent
                    radius: width / 2
                    color: extraBtn.active
                        ? Theme.accentSoft
                        : (extraMouse.containsMouse && extraBtn.available ? Theme.hover : "transparent")
                    border.width: extraBtn.activeFocus ? 2 : 0
                    border.color: Theme.accent

                    InkRipple { id: extraRipple; radius: Theme.toolbarButton / 2 }

                    Glyph {
                        anchors.centerIn: parent
                        width: Theme.toolbarIcon
                        height: Theme.toolbarIcon
                        kind: extraBtn.glyph
                        tint: extraBtn.active ? Theme.accent : root.mutedColor
                    }
                }

                MouseArea {
                    id: extraMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    enabled: extraBtn.available
                    cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                    onPressed: function (mouse) { extraRipple.burst(mouse.x, mouse.y) }
                    onReleased: extraRipple.release()
                    onCanceled: extraRipple.release()
                    onClicked: extraBtn.triggered()
                }

                ToolTip { text: extraBtn.tip }
            }

            Component {
                id: newFolderToolbarComponent
                ToolbarExtraButton {
                    present: root.folderActive && !root.remoteLocation
                    glyph: "plus"
                    tip: qsTr("新建文件夹")
                    onTriggered: root.promptCreateIn(root.activePath, true)
                }
            }

            Component {
                id: splitToolbarComponent
                ToolbarExtraButton {
                    present: root.folderActive
                    glyph: "split"
                    tip: qsTr("分栏")
                    active: ExplorerPrefs.splitEnabled
                    onTriggered: ExplorerPrefs.setBool("splitEnabled", !ExplorerPrefs.splitEnabled)
                }
            }

            Component {
                id: terminalToolbarComponent
                ToolbarExtraButton {
                    present: root.folderActive && !root.remoteLocation
                    glyph: "terminal"
                    tip: qsTr("终端")
                    active: root.terminalActive
                    onTriggered: root.toggleTerminal()
                }
            }

            Component {
                id: copyPathToolbarComponent
                ToolbarExtraButton {
                    present: root.folderActive && root.activePath !== ""
                    glyph: "copy"
                    tip: qsTr("复制当前路径")
                    onTriggered: {
                        if (Workspace.copyText(root.activePath))
                            toast.show(qsTr("已复制路径"), false)
                    }
                }
            }

            Component {
                id: hiddenToolbarComponent
                ToolbarExtraButton {
                    present: root.folderActive
                    glyph: "eye"
                    tip: qsTr("显示隐藏文件")
                    active: ExplorerPrefs.showHiddenFiles
                    onTriggered: ExplorerPrefs.setBool("showHiddenFiles", !ExplorerPrefs.showHiddenFiles)
                }
            }

            // Narrow-window (< 840 dp) sidebar drawer trigger: gives a clear
            // top-left affordance whenever the docked rail auto-collapses.
            M3Button {
                id: narrowSidebarBtn
                anchors.left: parent.left
                anchors.leftMargin: 6
                anchors.verticalCenter: parent.verticalCenter
                visible: root.narrowWindow && !root.settingsActive
                variant: root.sidebarShown ? "tonal" : "icon"
                size: "lg"
                glyph: "panel"
                tip: root.sidebarShown ? qsTr("收起侧栏") : qsTr("展开侧栏")
                onClicked: root.toggleSidebar()
            }

            Row {
                id: leadingToolbar
                anchors.left: narrowSidebarBtn.visible ? narrowSidebarBtn.right : parent.left
                anchors.leftMargin: narrowSidebarBtn.visible ? 2 : 8
                anchors.verticalCenter: parent.verticalCenter
                // A positioner does not take its implicit width as `width`;
                // the path field anchors to this row's right edge.
                width: implicitWidth
                spacing: 2

                Repeater {
                    id: leadingToolbarRepeater
                    model: root.toolbarLeadingItems
                    delegate: Loader {
                        id: leadingToolbarLoader
                        required property int index
                        required property string modelData
                        sourceComponent: pathBar.toolbarComponent(modelData)

                        DragHandler {
                            target: null
                            xAxis.enabled: true
                            yAxis.enabled: false
                            property real pressX: 0
                            onActiveChanged: {
                                if (active) {
                                    pressX = centroid.scenePosition.x
                                } else {
                                    root.finishToolbarDrag("leading",
                                                           leadingToolbarLoader.index,
                                                           pressX + activeTranslation.x)
                                }
                            }
                        }
                    }
                }
            }

            Item {
                id: navSeparator
                anchors.left: leadingToolbar.right
                anchors.leftMargin: 0
                anchors.verticalCenter: parent.verticalCenter
                width: 0
                height: 16
                visible: false
            }

            Item {
                id: pathField
                anchors.left: navSeparator.right
                anchors.leftMargin: 6
                anchors.right: toolbarRightCluster.left
                anchors.rightMargin: 8
                anchors.verticalCenter: parent.verticalCenter
                // Chrome Desktop Omnibox pill height.
                height: Theme.locationBarHeight

                // One Chrome-style capsule Omnibox, three modes + surface state.
                Locator {
                    id: locator
                    anchors.fill: parent
                    compactTrail: root.narrowWindow
                    mode: !root.folderActive ? "surface"
                        : (root.searchOpen ? "search"
                            : (root.pathEditing ? "address" : "breadcrumb"))
                    interactive: root.folderActive
                    surfaceTitle: root.surfaceTitle
                    surfaceGlyph: root.settingsActive ? "gear"
                        : (root.trashActive ? "trash" : "home")
                    isRemote: root.remoteLocation
                    isFavorite: root.currentFavorite
                    names: root.activeTab !== null
                        ? root.activeTab.listing.breadcrumbNames : []
                    paths: root.activeTab !== null
                        ? root.activeTab.listing.breadcrumbPaths : []
                    dark: root.dark
                    accent: root.accent
                    textColor: root.textColor
                    mutedColor: root.mutedColor
                    paneFocused: root.splitActive && !root.splitFocused
                    addressPath: root.activePath
                    searchMode: root.searchMode
                    searchBusy: root.searchBusy
                    searchText: root.searchQuery
                    expandedPath: (menu.shown && root.contextKind === "breadcrumb"
                        && !root.expandedCrumbSplit) ? root.expandedCrumbPath : ""

                    onCrumbActivated: function (path) {
                        root.navigate(path)
                    }
                    onAncestorsRequested: function (x, y, names, paths) {
                        root.openBreadcrumbMenu(x, y, names, paths, false)
                    }
                    onChildrenRequested: function (x, y, path) {
                        root.openCrumbChildrenMenu(x, y, path, false)
                    }
                    onFilesDropped: function (paths, path) {
                        root.dropFilesOnPath(paths, path)
                    }
                    onContextMenuRequested: function (x, y) {
                        root.openBreadcrumbBarMenu(x, y, false)
                    }
                    onAddressRequested: root.beginPathEditing()
                    onAddressAccepted: function (path) {
                        root.navigate(path)
                    }
                    onAddressCanceled: root.pathEditing = false
                    onSearchEdited: function (value) {
                        root.acceptSearchText(value)
                    }
                    onSearchCleared: root.acceptSearchText("")
                    onSearchDismissed: root.closeSearch()
                    onModeRequested: function (mode) { root.setSearchMode(mode) }
                    onFavoriteToggled: {
                        if (root.folderActive && root.activePath !== "")
                            Workspace.toggleFavorite(root.activePath)
                    }
                    onCopyPathRequested: {
                        if (root.folderActive && root.activePath !== "" && Workspace.copyText(root.activePath))
                            toast.show(qsTr("已复制路径"), false)
                    }
                }
            }

            // The trailing actions are the same model as the leading ones,
            // mirrored on the other side of the address bar. The address field
            // is measured against this box, so the box — not the row — is what
            // moves: opening search, or a narrow window, folds the extras into
            // "更多" and the field takes the room they used (§A3, §B1).
            // Right-side toolbar cluster: primary "新建" split button and the
            // customizable trailing actions (which already own the view mode
            // switcher + display menu chevron). Secondary chrome yields while
            // searching so the Omnibox capsule expands smoothly across the bar.
            Row {
                id: toolbarRightCluster

                anchors.right: parent.right
                anchors.rightMargin: 8
                anchors.verticalCenter: parent.verticalCenter
                spacing: Theme.space100

                M3SplitButton {
                    id: newSplitButton
                    anchors.verticalCenter: parent.verticalCenter
                    visible: root.folderActive && !root.remoteLocation && !root.searchOpen
                    compact: root.narrowWindow
                    menuOpen: newMenu.shown
                    tone: "filled"
                    onPrimaryClicked: root.promptCreateIn(root.activePath, true)
                    onMenuRequested: function (x, y) { root.openNewMenu(x, y) }
                }

                Item {
                    id: trailingToolbar

                    readonly property real targetWidth: trailingRow.implicitWidth
                    /// The width the box last left, so the next change knows how far
                    /// it travels (§B2). It only moves when the target does, which
                    /// keeps the duration stable while the animation runs.
                    property real settledWidth: 0

                    anchors.verticalCenter: parent.verticalCenter
                    width: trailingToolbar.targetWidth
                    height: trailingRow.implicitHeight

                    onTargetWidthChanged: trailingToolbar.settledWidth = trailingToolbar.width

                    Behavior on width {
                        enabled: Theme.motion
                        NumberAnimation {
                            duration: Theme.motionFor(
                                Math.abs(trailingToolbar.targetWidth
                                         - trailingToolbar.settledWidth),
                                trailingToolbar.targetWidth)
                            easing.type: Easing.OutCubic
                        }
                    }

                    Row {
                        id: trailingRow
                        anchors.right: parent.right
                        anchors.verticalCenter: parent.verticalCenter
                        width: implicitWidth
                        spacing: 2

                        Repeater {
                            id: extraToolbarRepeater
                            model: root.toolbarExtraItems
                            delegate: Loader {
                                required property string modelData
                                sourceComponent: pathBar.toolbarComponent(modelData)
                                visible: !root.searchOpen && !root.narrowWindow
                            }
                        }

                        Repeater {
                            id: trailingToolbarRepeater
                            model: root.toolbarTrailingItems
                            delegate: Loader {
                                id: trailingToolbarLoader
                                required property int index
                                required property string modelData
                                sourceComponent: pathBar.toolbarComponent(modelData)

                                DragHandler {
                                    target: null
                                    xAxis.enabled: true
                                    yAxis.enabled: false
                                    property real pressX: 0
                                    onActiveChanged: {
                                        if (active) {
                                            pressX = centroid.scenePosition.x
                                        } else {
                                            root.finishToolbarDrag("trailing",
                                                                   trailingToolbarLoader.index,
                                                                   pressX + activeTranslation.x)
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // ── Search filters ────────────────────────────────────────────
        // One bar for both modes, and only while the query is live. It sits
        // on the canvas rather than the chrome because it belongs to the
        // field that opened it, not to the window's frame.
        SearchFilterBar {
            id: searchFilterBar

            width: parent.width
            height: visible ? 32 : 0
            visible: root.folderActive && !root.remoteLocation
                && (root.searchOpen || root.searchQuery.length > 0)

            mode: root.searchMode
            caseSensitive: root.searchCase
            regex: root.searchRegex
            typeId: root.searchType
            scope: root.searchScope
            indexAvailable: Workspace.searchIndexAvailable
            hasHistory: root.searchHistoryEntries.length > 0
            busy: root.searchBusy
            matchCount: root.searchMatchCount
            query: root.searchQuery.trim()

            onHistoryRequested: function (x, y) {
                searchHistoryMenu.openAt(x, y, root.searchHistoryItems())
            }
            onSaveRequested: root.requestSaveSearch()
            onFiltersRequested: function (x, y) {
                filterMenu.openAbove(x, y)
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
            onTypeMenuRequested: function (x, y) {
                searchTypeMenu.openAt(x, y, root.searchTypeMenuItems())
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

            Sidebar {
                id: sidebar
                // The settings tab carries its own navigation; the places
                // sidebar beside it would be a second, competing one.
                readonly property bool wanted: root.sidebarShown && !root.settingsActive
                /// §B2: the column's show and hide travel its own width, so the
                /// duration scales with it. Dragging the handle writes the
                /// preference and never touches this factor, so a drag is not
                /// animated behind the pointer.
                property real reveal: sidebar.wanted ? 1 : 0
                width: Math.round(root.sidebarTargetWidth * sidebar.reveal)
                height: parent.height
                visible: width > 0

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
                        bulkRenameDialog.open(paths)
                }
                onTrashRequested: root.openTrash()
                onTagActivated: function (name) {
                    root.searchTag(name)
                }
                onSavedSearchActivated: function (id) {
                    root.applySavedSearch(id)
                }
                onSavedSearchRemoveRequested: function (id) {
                    ExplorerPrefs.deleteSavedSearch(id)
                }
                onAddRequested: function (kind) {
                    if (kind === "cloud")
                        root.openCloudDialog()
                    else
                        root.openConnectDialog()
                }
                onRestorePlacesRequested: Workspace.showAllPlaces()
                onMountRequested: function (device) {
                    Workspace.mountDrive(device)
                }
                onContextRequested: function (kind, path, device, mounted, removable, x, y) {
                    root.showSidebarMenu(kind, path, device, mounted, removable, x, y)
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
                    connectDialog.openWith(protocol, host, port)
                }
                onErrorRequested: function (message) {
                    toast.show(root.localizeBackend(message), true)
                }
            }

            Column {
                id: contentColumn
                width: parent.width - sidebar.width - inspector.width
                height: parent.height

                Item {
                    width: parent.width
                    height: parent.height - terminalHost.height

                    Rectangle {
                        id: compareBanner
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: parent.top
                        height: visible ? 38 : 0
                        visible: root.splitActive && CompareBridge.active
                        color: Theme.surface
                        z: 22

                        Rectangle {
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.bottom: parent.bottom
                            height: Theme.ruleWidth(Screen.devicePixelRatio)
                            color: root.hairline
                        }

                        Row {
                            anchors.left: parent.left
                            anchors.leftMargin: 12
                            anchors.right: compareControls.left
                            anchors.rightMargin: 10
                            anchors.verticalCenter: parent.verticalCenter
                            height: parent.height
                            spacing: 8
                            Accessible.ignored: true

                            Rectangle {
                                width: 7
                                height: 7
                                radius: 3.5
                                y: Math.round((parent.height - height) / 2)
                                color: CompareBridge.busy ? Theme.accent
                                    : (CompareBridge.error !== "" ? Theme.danger
                                        : (CompareBridge.totalDiffs > 0 ? Theme.warning : Theme.success))
                            }

                            Text {
                                width: Math.max(0, parent.width - 15)
                                y: Math.round((parent.height - height) / 2)
                                text: CompareBridge.error !== ""
                                    ? Localize.message(CompareBridge.error)
                                    : (CompareBridge.busy
                                        ? qsTr("正在对比目录…")
                                        : (CompareBridge.totalDiffs === 0
                                            ? qsTr("两栏目录完全一致")
                                            : Localize.message(CompareBridge.summaryText)))
                                color: CompareBridge.error !== "" ? Theme.danger : Theme.ink
                                font.family: Theme.uiFamily
                                font.pixelSize: Theme.typeCaption
                                elide: Text.ElideRight
                            }
                        }

                        Row {
                            id: compareControls
                            anchors.right: parent.right
                            anchors.rightMargin: 10
                            anchors.verticalCenter: parent.verticalCenter
                            height: 26
                            spacing: 6
                            Accessible.ignored: true

                            Rectangle {
                                width: diffOnlyLabel.implicitWidth + 18
                                height: 26
                                radius: Theme.radiusFull
                                color: CompareBridge.diffOnly
                                    ? Theme.accentSoftStrong
                                    : (diffOnlyMouse.containsMouse ? Theme.hover : Theme.field)
                                border.width: 1
                                border.color: CompareBridge.diffOnly ? Theme.accent : root.hairline
                                Accessible.ignored: true

                                Text {
                                    id: diffOnlyLabel
                                    anchors.centerIn: parent
                                    text: qsTr("只看差异")
                                    font.family: Theme.uiFamily
                                    font.pixelSize: Theme.typeMicro
                                    font.weight: CompareBridge.diffOnly ? Font.DemiBold : Font.Normal
                                    color: CompareBridge.diffOnly ? Theme.accent : Theme.inkSecondary
                                    Accessible.ignored: true
                                }

                                MouseArea {
                                    id: diffOnlyMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    Accessible.role: Accessible.Button
                                    Accessible.name: qsTr("只看差异")
                                    onClicked: CompareBridge.setDiffOnly(!CompareBridge.diffOnly)
                                }
                            }

                            Rectangle {
                                width: hashCheckLabel.implicitWidth + 18
                                height: 26
                                radius: Theme.radiusFull
                                color: CompareBridge.checkHashes
                                    ? Theme.accentSoft
                                    : (hashCheckMouse.containsMouse ? Theme.hover : Theme.field)
                                border.width: 1
                                border.color: CompareBridge.checkHashes ? Theme.accent : root.hairline
                                Accessible.ignored: true

                                Text {
                                    id: hashCheckLabel
                                    anchors.centerIn: parent
                                    text: qsTr("SHA-256 校验")
                                    font.family: Theme.uiFamily
                                    font.pixelSize: Theme.typeMicro
                                    color: CompareBridge.checkHashes ? Theme.accent : Theme.inkSecondary
                                    Accessible.ignored: true
                                }

                                MouseArea {
                                    id: hashCheckMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    Accessible.role: Accessible.Button
                                    Accessible.name: qsTr("切换 SHA-256 内容哈希校验")
                                    onClicked: {
                                        CompareBridge.setCheckHashes(!CompareBridge.checkHashes)
                                        root.refreshCompareIfActive(true)
                                    }
                                }
                            }

                            Rectangle {
                                width: syncLRLabel.implicitWidth + 18
                                height: 26
                                radius: Theme.radiusFull
                                enabled: !CompareBridge.busy && CompareBridge.totalDiffs > 0
                                opacity: enabled ? 1 : 0.45
                                color: syncLRMouse.containsMouse ? Theme.hover : Theme.field
                                border.width: 1
                                border.color: root.hairline
                                Accessible.ignored: true

                                Text {
                                    id: syncLRLabel
                                    anchors.centerIn: parent
                                    text: qsTr("左 → 右")
                                    font.family: Theme.uiFamily
                                    font.pixelSize: Theme.typeMicro
                                    color: Theme.ink
                                    Accessible.ignored: true
                                }

                                MouseArea {
                                    id: syncLRMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    Accessible.role: Accessible.Button
                                    Accessible.name: qsTr("同步左栏差异到右栏")
                                    onClicked: CompareBridge.requestSyncPlan("leftToRight")
                                }
                            }

                            Rectangle {
                                width: syncRLLabel.implicitWidth + 18
                                height: 26
                                radius: Theme.radiusFull
                                enabled: !CompareBridge.busy && CompareBridge.totalDiffs > 0
                                opacity: enabled ? 1 : 0.45
                                color: syncRLMouse.containsMouse ? Theme.hover : Theme.field
                                border.width: 1
                                border.color: root.hairline
                                Accessible.ignored: true

                                Text {
                                    id: syncRLLabel
                                    anchors.centerIn: parent
                                    text: qsTr("右 → 左")
                                    font.family: Theme.uiFamily
                                    font.pixelSize: Theme.typeMicro
                                    color: Theme.ink
                                    Accessible.ignored: true
                                }

                                MouseArea {
                                    id: syncRLMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    Accessible.role: Accessible.Button
                                    Accessible.name: qsTr("同步右栏差异到左栏")
                                    onClicked: CompareBridge.requestSyncPlan("rightToLeft")
                                }
                            }

                            Rectangle {
                                width: syncBiLabel.implicitWidth + 18
                                height: 26
                                radius: Theme.radiusFull
                                enabled: !CompareBridge.busy && CompareBridge.totalDiffs > 0
                                opacity: enabled ? 1 : 0.45
                                color: syncBiMouse.containsMouse ? Theme.hover : Theme.accentSoft
                                border.width: 1
                                border.color: Theme.accent
                                Accessible.ignored: true

                                Text {
                                    id: syncBiLabel
                                    anchors.centerIn: parent
                                    text: qsTr("双向同步")
                                    font.family: Theme.uiFamily
                                    font.pixelSize: Theme.typeMicro
                                    font.weight: Font.DemiBold
                                    color: Theme.accent
                                    Accessible.ignored: true
                                }

                                MouseArea {
                                    id: syncBiMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    Accessible.role: Accessible.Button
                                    Accessible.name: qsTr("双向同步较新与缺失文件")
                                    onClicked: CompareBridge.requestSyncPlan("bidirectional")
                                }
                            }

                            Rectangle {
                                width: 26
                                height: 26
                                radius: Theme.radiusFull
                                color: closeCompareMouse.containsMouse ? Theme.hover : "transparent"
                                Accessible.ignored: true

                                Glyph {
                                    anchors.centerIn: parent
                                    kind: "close"
                                    width: 12
                                    height: 12
                                    tint: Theme.inkSecondary
                                }

                                MouseArea {
                                    id: closeCompareMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    Accessible.role: Accessible.Button
                                    Accessible.name: qsTr("关闭目录对比")
                                    onClicked: CompareBridge.clear()
                                }
                            }
                        }
                    }

                    FileList {
                        id: fileList
                        anchors.left: parent.left
                        anchors.top: compareBanner.visible ? compareBanner.bottom : parent.top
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
                                ? qsTr("已将 %1 项移到回收站").arg(count)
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
                    Item {
                        id: splitPane
                        anchors.fill: parent
                        readonly property alias list: splitListItem
                        readonly property alias locator: splitLocatorItem

                        /// §11.4: the pane's own tab strip. It is one row and
                        /// scrolls horizontally like the primary one; the
                        /// chips name their directory, close on middle click
                        /// or their own ×, and keep the whole strip usable
                        /// when several tabs are open in a narrow pane.
                        Rectangle {
                            id: splitStrip
                            width: parent.width
                            height: 32
                            color: root.chromeColor

                            function reveal(chip) {
                                if (chip.x < splitTabFlick.contentX)
                                    splitTabFlick.contentX = chip.x
                                else if (chip.x + chip.width
                                         > splitTabFlick.contentX + splitTabFlick.width)
                                    splitTabFlick.contentX = chip.x + chip.width
                                        - splitTabFlick.width
                            }

                            Flickable {
                                id: splitTabFlick
                                anchors.left: parent.left
                                anchors.leftMargin: 8
                                anchors.right: splitTabPlus.left
                                anchors.rightMargin: 6
                                anchors.verticalCenter: parent.verticalCenter
                                height: 24
                                contentWidth: splitStripRow.width
                                contentHeight: height
                                clip: true
                                boundsBehavior: Flickable.StopAtBounds
                                flickableDirection: Flickable.HorizontalFlick

                                Row {
                                    id: splitStripRow
                                    width: implicitWidth
                                    height: splitTabFlick.height
                                    spacing: 2

                                    Repeater {
                                        model: root.splitTabs

                                        Rectangle {
                                            id: splitChip
                                            required property int index
                                            required property var modelData

                                            readonly property bool active:
                                                root.splitActiveIndex === splitChip.index
                                            readonly property string label:
                                                root.tabLabelOf(splitChip.modelData)
                                            readonly property bool closeShown:
                                                splitChip.active || chipMouse.containsMouse
                                                || splitChip.activeFocus
                                            width: Math.min(176,
                                                Math.max(88, splitChipText.implicitWidth + 32))
                                            height: 24
                                            radius: Theme.radiusSm
                                            color: active ? Theme.selection
                                                : (chipMouse.containsMouse ? Theme.hover : "transparent")
                                            border.width: splitChip.activeFocus ? 2 : 0
                                            border.color: Theme.accent

                                            Accessible.role: Accessible.PageTab
                                            Accessible.name: splitChip.modelData
                                                ? splitChip.modelData.title : ""
                                            Accessible.selectable: true
                                            Accessible.selected: splitChip.active
                                            Accessible.onPressAction:
                                                root.splitSelectTab(splitChip.index)

                                            activeFocusOnTab: true
                                            Keys.onReturnPressed:
                                                root.splitSelectTab(splitChip.index)
                                            Keys.onSpacePressed:
                                                root.splitSelectTab(splitChip.index)
                                            onActiveFocusChanged: {
                                                if (activeFocus)
                                                    splitStrip.reveal(splitChip)
                                            }

                                            Text {
                                                id: splitChipText
                                                anchors.left: parent.left
                                                anchors.leftMargin: 8
                                                anchors.right: splitChipClose.left
                                                anchors.rightMargin: 2
                                                anchors.verticalCenter: parent.verticalCenter
                                                text: splitChip.label
                                                color: splitChip.active
                                                    ? Theme.selectionInk : root.mutedColor
                                                font.pixelSize: Theme.typeCaption
                                                font.weight: splitChip.active
                                                    ? Theme.weightEmphasis : Font.Normal
                                                elide: Text.ElideMiddle
                                            }

                                            Item {
                                                id: splitChipClose
                                                anchors.right: parent.right
                                                anchors.rightMargin: 2
                                                anchors.verticalCenter: parent.verticalCenter
                                                width: 20
                                                height: 20
                                                visible: splitChip.closeShown

                                                Accessible.role: Accessible.Button
                                                Accessible.name: qsTr("关闭标签页")
                                                Accessible.onPressAction:
                                                    root.splitCloseTab(splitChip.index)

                                                Rectangle {
                                                    anchors.fill: parent
                                                    radius: Theme.radiusFull
                                                    color: splitChipCloseMouse.containsMouse
                                                        ? Theme.hover : "transparent"
                                                }

                                                Glyph {
                                                    anchors.centerIn: parent
                                                    width: 10
                                                    height: 10
                                                    kind: "close"
                                                    tint: splitChipCloseMouse.containsMouse
                                                        ? root.textColor : Theme.inkTertiary
                                                }

                                                MouseArea {
                                                    id: splitChipCloseMouse
                                                    anchors.fill: parent
                                                    hoverEnabled: true
                                                    onClicked:
                                                        root.splitCloseTab(splitChip.index)
                                                }
                                            }

                                            ToolTip {
                                                text: splitChip.modelData
                                                    ? String(splitChip.modelData.title) : ""
                                            }

                                            MouseArea {
                                                id: chipMouse
                                                anchors.left: parent.left
                                                anchors.right: splitChipClose.left
                                                anchors.top: parent.top
                                                anchors.bottom: parent.bottom
                                                hoverEnabled: true
                                                acceptedButtons: Qt.LeftButton
                                                    | Qt.MiddleButton
                                                onClicked: function (mouse) {
                                                    if (mouse.button === Qt.MiddleButton)
                                                        root.splitCloseTab(splitChip.index)
                                                    else
                                                        root.splitSelectTab(splitChip.index)
                                                }
                                            }
                                        }
                                    }
                                }
                            }

                            WheelHandler {
                                acceptedDevices: PointerDevice.Mouse
                                    | PointerDevice.TouchPad
                                onWheel: function (event) {
                                    const step = event.pixelDelta.x !== 0
                                        ? event.pixelDelta.x
                                        : (event.angleDelta.x !== 0
                                            ? event.angleDelta.x : event.angleDelta.y)
                                    splitTabFlick.contentX = Math.max(0,
                                        Math.min(splitTabFlick.contentWidth - splitTabFlick.width,
                                                 splitTabFlick.contentX - step))
                                }
                            }

                            Item {
                                id: splitTabPlus
                                anchors.right: parent.right
                                anchors.rightMargin: 8
                                anchors.verticalCenter: parent.verticalCenter
                                width: 22
                                height: 22

                                Rectangle {
                                    anchors.fill: parent
                                    radius: Theme.radiusFull
                                    color: splitPlusMouse.containsMouse
                                        ? Theme.hover : "transparent"
                                    border.width: splitTabPlus.activeFocus ? 1 : 0
                                    border.color: Theme.accent
                                }

                                Glyph {
                                    anchors.centerIn: parent
                                    width: 12
                                    height: 12
                                    kind: "plus"
                                    tint: splitPlusMouse.containsMouse
                                        ? root.textColor : Theme.inkSecondary
                                }

                                Accessible.role: Accessible.Button
                                Accessible.name: qsTr("在此窗格新建标签页")
                                Accessible.onPressAction: root.splitAddTab()

                                activeFocusOnTab: true
                                Keys.onReturnPressed: root.splitAddTab()
                                Keys.onSpacePressed: root.splitAddTab()

                                MouseArea {
                                    id: splitPlusMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    onClicked: root.splitAddTab()
                                }
                            }

                            Rectangle {
                                anchors.left: parent.left
                                anchors.right: parent.right
                                anchors.bottom: parent.bottom
                                height: Theme.ruleWidth(Screen.devicePixelRatio)
                                color: root.hairline
                            }
                        }

                        Rectangle {
                            id: splitPathBar
                            anchors.top: splitStrip.bottom
                            width: parent.width
                            height: Theme.shellNav
                            color: root.chromeColor
                            /// Same rule as the primary bar: the pane's field
                            /// completion list hangs over the pane's list.
                            z: 20

                            Item {
                                id: splitClose
                                anchors.right: parent.right
                                anchors.rightMargin: 8
                                anchors.verticalCenter: parent.verticalCenter
                                width: 28
                                height: 28

                                Accessible.role: Accessible.Button
                                Accessible.name: qsTr("关闭分屏")
                                Accessible.onPressAction: root.closeSplitView()
                                activeFocusOnTab: true
                                Keys.onReturnPressed: root.closeSplitView()
                                Keys.onSpacePressed: root.closeSplitView()

                                Rectangle {
                                    anchors.fill: parent
                                    radius: Theme.radiusFull
                                    color: splitCloseMouse.containsMouse ? Theme.hover
                                        : "transparent"
                                    border.width: splitClose.activeFocus ? 2 : 0
                                    border.color: Theme.accent
                                }

                                Glyph {
                                    anchors.centerIn: parent
                                    width: 12
                                    height: 12
                                    kind: "close"
                                    tint: splitCloseMouse.containsMouse
                                        ? root.textColor : root.mutedColor
                                }

                                ToolTip { text: qsTr("关闭分屏") }

                                MouseArea {
                                    id: splitCloseMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    acceptedButtons: Qt.LeftButton
                                    onClicked: root.closeSplitView()
                                }
                            }

                            /// The pane's own locator: a breadcrumb trail, the
                            /// `⌄` sibling menus, the address editor and the
                            /// segment drop targets, all against the pane's
                            /// path instead of the primary tab's (§11.4).
                            Locator {
                                id: splitLocatorItem
                                anchors.left: parent.left
                                anchors.leftMargin: 8
                                anchors.right: splitClose.left
                                anchors.rightMargin: 12
                                anchors.verticalCenter: parent.verticalCenter
                                height: Theme.controlLg
                                compactTrail: root.narrowWindow
                                mode: root.splitPathEditing ? "address" : "breadcrumb"
                                paneFocused: root.splitFocused
                                names: root.splitTab !== null
                                    ? root.splitTab.listing.breadcrumbNames : []
                                paths: root.splitTab !== null
                                    ? root.splitTab.listing.breadcrumbPaths : []
                                addressPath: root.splitTab !== null
                                    ? root.splitTab.listing.path : ""
                                dark: root.dark
                                textColor: root.textColor
                                mutedColor: root.mutedColor
                                accent: root.accent
                                expandedPath: (menu.shown && root.contextKind === "breadcrumb"
                                    && root.expandedCrumbSplit) ? root.expandedCrumbPath : ""

                                onCrumbActivated: function (path) {
                                    root.navigateSplit(path)
                                }
                                onAncestorsRequested: function (x, y, names, paths) {
                                    root.openBreadcrumbMenu(x, y, names, paths, true)
                                }
                                onChildrenRequested: function (x, y, path) {
                                    root.openCrumbChildrenMenu(x, y, path, true)
                                }
                                onFilesDropped: function (paths, path) {
                                    root.dropFilesOnPath(paths, path)
                                }
                                onContextMenuRequested: function (x, y) {
                                    root.openBreadcrumbBarMenu(x, y, true)
                                }
                                onAddressRequested: {
                                    root.splitFocused = true
                                    root.splitPathEditing = true
                                }
                                onAddressAccepted: function (path) {
                                    root.splitPathEditing = false
                                    root.navigateSplit(path)
                                }
                                onAddressCanceled: root.splitPathEditing = false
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
                            id: splitListItem
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.top: splitPathBar.bottom
                            anchors.bottom: parent.bottom
                            visible: root.splitTab !== null
                            dpr: root.dpr
                            tab: root.splitTab
                            shortcutMap: root.shortcutMap
                            enterArchive: root.enterArchivePath

                            onNavigateRequested: function (path) {
                                root.navigateSplit(path)
                            }
                            onUpRequested: root.goUpSplit()
                            onRenameRequested: function (path, name) {
                                root.promptRename(path, name)
                            }
                            onRenameSubmitted: function (path, text) {
                                Workspace.renameEntry(path, text)
                            }
                            onCreateFolderRequested: root.promptCreateIn(
                                root.splitTab !== null ? root.splitTab.listing.path : "", true)
                            onContextRequested: function (path, isDir, x, y) {
                                root.showSplitRowMenu(path, isDir, x, y)
                            }
                            onEmptyContextRequested: function (x, y) {
                                root.showSplitEmptyMenu(x, y)
                            }
                            onSelectionChanged: {
                                if (!root.inspectorVisible && !root.inspectorAutoOpens)
                                    return
                                const paths = splitListItem.selectedPathList()
                                if (!root.inspectorVisible) {
                                    if (paths.length === 0)
                                        return
                                    root.inspectorVisible = true
                                }
                                root.syncInspector(paths, splitListItem.selectionModel(paths))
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
                            onRemoteOpenRequested: function (path) {
                                root.acceptRemotePreview(path)
                            }
                            onOpenTerminalRequested: function (path) {
                                root.openSystemTerminal(path)
                            }
                            onTerminalJumpRequested: {
                                if (root.terminalActive)
                                    root.jumpTerminalToFolder()
                            }

                            // Focus follows the pointer; the pane itself carries
                            // the accessible name.
                            // a11y:decorative
                            TapHandler {
                                acceptedButtons: Qt.LeftButton
                                onTapped: root.splitFocused = true
                            }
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

                    Rectangle {
                        id: splitQuickBar
                        visible: root.splitActive && splitDivider.height >= 260
                        z: 25
                        width: 30
                        height: splitQuickCol.implicitHeight + 10
                        x: Math.round(splitDivider.x + (splitDivider.width - width) / 2)
                        y: Math.round(splitDivider.y + (splitDivider.height - height) / 2)
                        radius: Theme.radiusMd
                        color: Theme.field
                        border.width: 1
                        border.color: root.hairline
                        Accessible.ignored: true

                        Column {
                            id: splitQuickCol
                            anchors.centerIn: parent
                            spacing: 4

                            Rectangle {
                                id: quickCopyBtn
                                width: 24
                                height: 24
                                radius: Theme.radiusSm
                                color: quickCopyMouse.containsMouse || activeFocus ? Theme.hover : "transparent"
                                border.width: activeFocus ? 2 : 0
                                border.color: Theme.primary
                                opacity: root.splitTransferActive ? 1 : 0.45
                                activeFocusOnTab: splitQuickBar.visible && root.splitTransferActive
                                Keys.onReturnPressed: if (root.splitTransferActive) root.transferToOtherPane("copy")
                                Keys.onSpacePressed: if (root.splitTransferActive) root.transferToOtherPane("copy")
                                Accessible.role: Accessible.Button
                                Accessible.name: qsTr("复制到对侧窗格 (F5)")
                                Accessible.onPressAction: if (root.splitTransferActive) root.transferToOtherPane("copy")

                                Glyph {
                                    anchors.centerIn: parent
                                    kind: root.splitFocused ? "arrowLeft" : "arrowRight"
                                    width: 13
                                    height: 13
                                    tint: Theme.ink
                                }

                                MouseArea {
                                    id: quickCopyMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    enabled: root.splitTransferActive
                                    cursorShape: Qt.PointingHandCursor
                                    Accessible.ignored: true
                                    onClicked: root.transferToOtherPane("copy")
                                }

                                ToolTip { text: qsTr("复制到对侧窗格 (F5)") }
                            }

                            Rectangle {
                                id: quickMoveBtn
                                width: 24
                                height: 24
                                radius: Theme.radiusSm
                                color: quickMoveMouse.containsMouse || activeFocus ? Theme.hover : "transparent"
                                border.width: activeFocus ? 2 : 0
                                border.color: Theme.primary
                                opacity: root.splitTransferActive ? 1 : 0.45
                                activeFocusOnTab: splitQuickBar.visible && root.splitTransferActive
                                Keys.onReturnPressed: if (root.splitTransferActive) root.transferToOtherPane("cut")
                                Keys.onSpacePressed: if (root.splitTransferActive) root.transferToOtherPane("cut")
                                Accessible.role: Accessible.Button
                                Accessible.name: qsTr("移动到对侧窗格 (Ctrl+F5)")
                                Accessible.onPressAction: if (root.splitTransferActive) root.transferToOtherPane("cut")

                                Glyph {
                                    anchors.centerIn: parent
                                    kind: "cut"
                                    width: 13
                                    height: 13
                                    tint: Theme.ink
                                }

                                MouseArea {
                                    id: quickMoveMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    enabled: root.splitTransferActive
                                    cursorShape: Qt.PointingHandCursor
                                    Accessible.ignored: true
                                    onClicked: root.transferToOtherPane("cut")
                                }

                                ToolTip { text: qsTr("移动到对侧窗格 (Ctrl+F5)") }
                            }

                            Rectangle {
                                id: quickSwapBtn
                                width: 24
                                height: 24
                                radius: Theme.radiusSm
                                color: quickSwapMouse.containsMouse || activeFocus ? Theme.hover : "transparent"
                                border.width: activeFocus ? 2 : 0
                                border.color: Theme.primary
                                activeFocusOnTab: splitQuickBar.visible
                                Keys.onReturnPressed: root.swapSplitPanes()
                                Keys.onSpacePressed: root.swapSplitPanes()
                                Accessible.role: Accessible.Button
                                Accessible.name: qsTr("交换左右窗格目录")
                                Accessible.onPressAction: root.swapSplitPanes()

                                Glyph {
                                    anchors.centerIn: parent
                                    kind: "refresh"
                                    width: 13
                                    height: 13
                                    tint: Theme.ink
                                }

                                MouseArea {
                                    id: quickSwapMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    Accessible.ignored: true
                                    onClicked: root.swapSplitPanes()
                                }

                                ToolTip { text: qsTr("交换左右窗格目录") }
                            }

                            Rectangle {
                                id: quickSyncBtn
                                width: 24
                                height: 24
                                radius: Theme.radiusSm
                                color: ExplorerPrefs.syncBrowsing
                                    ? Theme.accentSoftStrong
                                    : (quickSyncMouse.containsMouse || activeFocus ? Theme.hover : "transparent")
                                border.width: activeFocus ? 2 : (ExplorerPrefs.syncBrowsing ? 1 : 0)
                                border.color: activeFocus ? Theme.primary : Theme.accent
                                activeFocusOnTab: splitQuickBar.visible
                                Keys.onReturnPressed: ExplorerPrefs.setBool("syncBrowsing", !ExplorerPrefs.syncBrowsing)
                                Keys.onSpacePressed: ExplorerPrefs.setBool("syncBrowsing", !ExplorerPrefs.syncBrowsing)
                                Accessible.role: Accessible.Button
                                Accessible.name: ExplorerPrefs.syncBrowsing
                                    ? qsTr("关闭同步浏览") : qsTr("开启同步浏览")
                                Accessible.onPressAction: ExplorerPrefs.setBool("syncBrowsing", !ExplorerPrefs.syncBrowsing)

                                Glyph {
                                    anchors.centerIn: parent
                                    kind: "link"
                                    width: 13
                                    height: 13
                                    tint: ExplorerPrefs.syncBrowsing ? Theme.accent : Theme.ink
                                }

                                MouseArea {
                                    id: quickSyncMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    Accessible.ignored: true
                                    onClicked: ExplorerPrefs.setBool("syncBrowsing", !ExplorerPrefs.syncBrowsing)
                                }

                                ToolTip {
                                    text: ExplorerPrefs.syncBrowsing
                                        ? qsTr("同步浏览：已开启") : qsTr("同步浏览：已关闭")
                                }
                            }

                            Rectangle {
                                id: quickCompareBtn
                                width: 24
                                height: 24
                                radius: Theme.radiusSm
                                color: CompareBridge.active
                                    ? Theme.accentSoftStrong
                                    : (quickCompareMouse.containsMouse || activeFocus ? Theme.hover : "transparent")
                                border.width: activeFocus ? 2 : (CompareBridge.active ? 1 : 0)
                                border.color: activeFocus ? Theme.primary : Theme.accent
                                activeFocusOnTab: splitQuickBar.visible
                                Keys.onReturnPressed: root.toggleCompareDirectories()
                                Keys.onSpacePressed: root.toggleCompareDirectories()
                                Accessible.role: Accessible.Button
                                Accessible.name: CompareBridge.active
                                    ? qsTr("关闭目录对比") : qsTr("对比左右目录")
                                Accessible.onPressAction: root.toggleCompareDirectories()

                                Glyph {
                                    anchors.centerIn: parent
                                    kind: "check"
                                    width: 13
                                    height: 13
                                    tint: CompareBridge.active ? Theme.accent : Theme.ink
                                }

                                MouseArea {
                                    id: quickCompareMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    Accessible.ignored: true
                                    onClicked: root.toggleCompareDirectories()
                                }

                                ToolTip {
                                    text: CompareBridge.active
                                        ? qsTr("关闭目录对比") : qsTr("对比左右目录")
                                }
                            }
                        }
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

                                onPreviewRequested: function (path) {
                                    inspector.showPaths([path])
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
                        readonly property int selectionCount: content !== null ? content.selectionCount : 0
                        function selectedIdList() {
                            return content !== null ? content.selectedIdList() : [];
                        }
                        function clearSelection() {
                            if (content !== null)
                                content.clearSelection();
                        }
                        function takeFocus() {
                            if (content !== null)
                                content.takeFocus();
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
                                filePicker: filePickerLayer
                            }
                        }

                        // Read from the Escape and open-settings shortcuts'
                        // `enabled`, which have to answer before the page
                        // has ever been built.
                        readonly property bool capturing: content !== null && content.capturing
                        function activate(page: string): void {
                            const panel = instantiate()
                            if (panel !== null)
                                panel.show(page)
                        }
                        function takeFocus() {
                            if (content !== null)
                                content.forceActiveFocus()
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
                                onCommandPaletteRequested: commandPalette.openPalette()
                            }
                        }

                        function takeFocus() {
                            if (content !== null)
                                content.takeFocus()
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

            /// The pane is a 1386-line column and is hidden until Ctrl+I, so
            /// it is built the first time it is shown instead of with the
            /// window (~96 ms per window in the qmlprofiler trace). Calls that
            /// arrive while it is hidden — clearing the selection on every
            /// navigation — are kept and replayed when it loads.
            Item {
                id: inspector

                readonly property bool wanted: root.inspectorVisible
                    && (root.folderActive || root.trashActive)
                    && root.width >= Theme.bpExpanded
                readonly property int targetWidth: Math.min(ExplorerPrefs.previewWidth,
                    Math.max(260, parent.width * 0.5))
                /// §B2: like the sidebar, the pane's show and hide travel its
                /// own width; the drag handle never touches this factor.
                property real reveal: inspector.wanted ? 1 : 0
                width: Math.round(inspector.targetWidth * inspector.reveal)
                height: parent.height
                visible: width > 0

                Behavior on reveal {
                    enabled: Theme.motion
                    NumberAnimation {
                        duration: Theme.motionFor(inspector.targetWidth,
                                                  inspector.targetWidth)
                        easing.type: Easing.OutCubic
                    }
                }

                property bool onceShown: false
                property list<string> pendingPaths: []
                property string pendingBreakdown: ""
                property list<string> pendingNeighbors: []
                property var pendingTrash: null
                /// What the shell reads to ask what the pane is showing.
                readonly property list<string> paths: pendingPaths

                onVisibleChanged: if (visible)
                    onceShown = true
                Component.onCompleted: if (visible)
                    onceShown = true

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
                    if (inspector.pendingTrash === null
                            && samePathList(inspector.pendingPaths, nextPaths)
                            && inspector.pendingBreakdown === nextBreakdown
                            && samePathList(inspector.pendingNeighbors, nextNeighbors))
                        return
                    inspector.pendingPaths = nextPaths.slice()
                    inspector.pendingBreakdown = nextBreakdown
                    inspector.pendingNeighbors = nextNeighbors.slice()
                    inspector.pendingTrash = null
                    if (loader.item !== null) {
                        // qmllint disable missing-property
                        loader.item.showPaths(inspector.pendingPaths,
                                              inspector.pendingBreakdown,
                                              inspector.pendingNeighbors)
                        // qmllint enable missing-property
                    }
                }

                function showTrash(item) {
                    inspector.pendingPaths = []
                    inspector.pendingBreakdown = ""
                    inspector.pendingNeighbors = []
                    inspector.pendingTrash =
                        item && item.name !== undefined && item.name !== "" ? item : null
                    if (loader.item !== null) {
                        // qmllint disable missing-property
                        loader.item.showTrash(inspector.pendingTrash)
                        // qmllint enable missing-property
                    }
                }

                function takeFocus() {
                    if (loader.item !== null) {
                        // qmllint disable missing-property
                        loader.item.takeFocus()
                        // qmllint enable missing-property
                    }
                }

                Loader {
                    id: loader

                    anchors.fill: parent
                    active: inspector.onceShown
                    sourceComponent: Component {
                        Inspector {
                            anchors.fill: parent
                            dark: root.dark
                            accent: root.accent
                            inTrash: root.trashActive
                            occluded: root.modalOpen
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
                    }

                    onLoaded: {
                        // qmllint disable missing-property
                        if (inspector.pendingTrash !== null)
                            item.showTrash(inspector.pendingTrash)
                        else
                            item.showPaths(inspector.pendingPaths,
                                           inspector.pendingBreakdown,
                                           inspector.pendingNeighbors)
                        // qmllint enable missing-property
                    }
                }
            }
            }

            // Drag handles sit directly over the 1 px pane seams so they
            // offer a 6 px hit target without cutting a gap into headers.
            Item {
                id: sidebarHandle

                readonly property bool live: root.sidebarShown && !root.settingsActive

                z: 10
                x: sidebar.width - 3
                width: 6
                height: parent.height
                visible: live

                Rectangle {
                    anchors.horizontalCenter: parent.horizontalCenter
                    width: Theme.ruleWidth(Screen.devicePixelRatio)
                    height: parent.height
                    color: sidebarHandleMouse.containsMouse ? root.accent : "transparent"
                }

                MouseArea {
                    id: sidebarHandleMouse
                    Accessible.ignored: true
                    anchors.fill: parent
                    enabled: sidebarHandle.live
                    hoverEnabled: true
                    cursorShape: Qt.SizeHorCursor

                    property real startX: 0
                    property int startWidth: 0

                    onPressed: function (mouse) {
                        startX = mapToItem(null, mouse.x, 0).x
                        startWidth = ExplorerPrefs.sidebarWidth
                    }
                    onPositionChanged: function (mouse) {
                        if (!pressed)
                            return
                        const dx = mapToItem(null, mouse.x, 0).x - startX
                        ExplorerPrefs.setNumber("sidebarWidth", Math.round(startWidth + dx))
                    }
                    onDoubleClicked: ExplorerPrefs.setNumber("sidebarWidth", 240)
                }
            }

            Item {
                id: inspectorHandle

                readonly property bool live: root.inspectorVisible
                    && (root.folderActive || root.trashActive)
                    && root.width >= Theme.bpExpanded

                z: 10
                x: parent.width - inspector.width - 3
                width: 6
                height: parent.height
                visible: live

                Rectangle {
                    anchors.horizontalCenter: parent.horizontalCenter
                    width: Theme.ruleWidth(Screen.devicePixelRatio)
                    height: parent.height
                    color: handleMouse.containsMouse ? root.accent : "transparent"
                }

                MouseArea {
                    id: handleMouse
                    Accessible.ignored: true
                    anchors.fill: parent
                    enabled: inspectorHandle.live
                    hoverEnabled: true
                    cursorShape: Qt.SizeHorCursor

                    property real startX: 0
                    property int startWidth: 0

                    onPressed: function (mouse) {
                        startX = mapToItem(null, mouse.x, 0).x
                        startWidth = ExplorerPrefs.previewWidth
                    }
                    onPositionChanged: function (mouse) {
                        if (!pressed)
                            return
                        const dx = mapToItem(null, mouse.x, 0).x - startX
                        ExplorerPrefs.setNumber("previewWidth", Math.round(startWidth - dx))
                    }
                    onDoubleClicked: ExplorerPrefs.setNumber("previewWidth", 300)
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
                onOpenQueueRequested: function (qx, qy) { transferQueue.openAbove(qx, qy) }
            }
        }

        Rectangle {
            id: statusBar
            width: parent.width
            // Persistent status strip: selection actions now float above the
            // listing in `FloatingActionBar`, so counts, Git status, filters,
            // transfers and pane switches remain visible at all times.
            height: Theme.shellStatus
            clip: true
            enabled: true
            Accessible.ignored: false
            color: root.chromeColor

            // A hairline instead of a colour step: the strip is the same surface
            // as the path bar above, and two shades of chrome would read as a
            // third region rather than as the bottom of the window.
            Rectangle {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: parent.top
                height: Theme.ruleWidth(Screen.devicePixelRatio)
                color: Theme.hairline
            }

            /// The shared operation's bar. Everything the shell runs that is not
            /// a transfer — a delete, a trash purge, an extraction, a size walk —
            /// reports into `progressDone` / `progressTotal`, and until now only
            /// its caption reached the strip: a purge said what it was doing but
            /// never how much was left. The bottom edge is the track, so the bar
            /// takes no horizontal room and cannot push the transfer chip or the
            /// pane switches aside on a narrow window.
            M3Progress {
                id: operationLine

                /// Held back for a blink, the same rule the listing's loading
                /// line follows: a rename or a single-file delete finishes
                /// inside it and must not flash a bar. Shown only when the
                /// floating `TaskProgressCard` is collapsed or not yet shown.
                property bool armed: false
                readonly property real total: Workspace.progressTotal
                readonly property real done: Workspace.progressDone
                /// No total yet — the operation is still working out how much
                /// work there is (a trash purge lists the bin first) — so the
                /// segment sweeps instead of sitting at zero.
                readonly property bool pending: operationLine.total <= 0

                anchors.left: parent.left
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                height: 6
                visible: (operationLine.armed || taskProgressCard.userCollapsed)
                    && Workspace.operationActive && !taskProgressCard.shown
                thickness: 2.5
                wavy: true
                animateWave: operationLine.visible
                value: operationLine.pending ? 0
                    : Math.max(0, Math.min(1, operationLine.done / operationLine.total))
                indeterminate: operationLine.pending
                z: 5

                Timer {
                    repeat: false
                    interval: 220
                    running: Workspace.operationActive && !taskProgressCard.shown
                    onTriggered: operationLine.armed = true
                }

                Connections {
                    target: Workspace

                    function onOperationActiveChanged() {
                        if (!Workspace.operationActive)
                            operationLine.armed = false
                    }
                }
            }

            // ── Left: what the listing holds ──────────────────────────────
            Text {
                id: statusText
                x: 12
                anchors.verticalCenter: parent.verticalCenter
                text: {
                    if (root.activeTab === null)
                        return ""
                    // A command the shell is running outranks whatever the page
                    // would otherwise say, so it is asked here rather than at the
                    // end: the per-surface summaries below return early, which is
                    // why a purge started from the bin used to leave the bin's own
                    // line on the strip while its entries were counted down.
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
                            return bin + " · " + qsTr("已选 %1 项").arg(trashView.selectionCount)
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
                    const base = root.listingSummary(listing)
                    return base
                }
                color: Theme.inkSecondary
                font.family: Theme.uiFamily
                font.pixelSize: Theme.typeCaption
                font.features: { "tnum": 1 }
                elide: Text.ElideRight
                Accessible.role: Accessible.StaticText
                Accessible.name: text
                width: Math.min(implicitWidth,
                    Math.max(0, statusRight.x - x - 12))
            }

            // Restore chip when the user collapsed the floating progress card
            // during a non-transfer operation (emptying Trash, delete, etc.).
            Rectangle {
                id: operationChip
                anchors.left: statusText.right
                anchors.leftMargin: 10
                anchors.verticalCenter: parent.verticalCenter
                visible: Workspace.operationActive && taskProgressCard.userCollapsed
                width: opChipRow.implicitWidth + 16
                height: Theme.controlSm
                radius: opChipMouse.pressed ? Theme.radiusButtonPress : height / 2
                color: opChipMouse.pressed ? Theme.accentSoftStrong
                    : (opChipMouse.containsMouse ? Theme.secondaryContainer : Theme.surfaceContainer)
                border.width: operationChip.activeFocus ? 2 : 1
                border.color: operationChip.activeFocus ? Theme.accent : Theme.outlineVariant

                Behavior on color {
                    enabled: Theme.motion
                    ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                }
                Behavior on radius {
                    enabled: Theme.motion
                    SpringAnimation {
                        spring: Theme.springSpatialFast
                        damping: Theme.dampSpatialFast
                        epsilon: 0.25
                    }
                }

                InkRipple { id: opChipRipple; radius: operationChip.radius }

                activeFocusOnTab: operationChip.visible || operationChip.activeFocus
                Keys.onReturnPressed: { opChipRipple.pulse(); taskProgressCard.expand() }
                Keys.onEnterPressed: { opChipRipple.pulse(); taskProgressCard.expand() }
                Keys.onSpacePressed: { opChipRipple.pulse(); taskProgressCard.expand() }

                Accessible.role: Accessible.Button
                Accessible.name: qsTr("展开任务进度卡片")
                Accessible.onPressAction: taskProgressCard.expand()

                Row {
                    id: opChipRow
                    anchors.centerIn: parent
                    spacing: 6

                    M3Loader {
                        anchors.verticalCenter: parent.verticalCenter
                        visible: Workspace.progressTotal <= 0
                        width: 13
                        height: 13
                        color: opChipMouse.containsMouse
                            ? Theme.inkOnSecondaryContainer : Theme.accent
                        running: operationChip.visible && Workspace.progressTotal <= 0
                    }

                    M3Progress {
                        anchors.verticalCenter: parent.verticalCenter
                        visible: Workspace.progressTotal > 0
                        width: 36
                        height: 8
                        thickness: 2
                        wavy: true
                        animateWave: operationChip.visible && Workspace.progressTotal > 0
                        value: Workspace.progressTotal > 0
                            ? Math.max(0, Math.min(1, Workspace.progressDone / Workspace.progressTotal))
                            : 0
                    }

                    Text {
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("任务进度")
                        color: opChipMouse.containsMouse
                            ? Theme.inkOnSecondaryContainer : Theme.inkSecondary
                        font.pixelSize: Theme.typeMicro
                        font.weight: Theme.weightStrong
                        textFormat: Text.PlainText
                    }
                }

                ToolTip { text: qsTr("展开任务进度") }

                MouseArea {
                    id: opChipMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onPressed: function (mouse) { opChipRipple.burst(mouse.x, mouse.y) }
                    onReleased: opChipRipple.release()
                    onCanceled: opChipRipple.release()
                    onClicked: taskProgressCard.expand()
                }
            }

            /// What is on the clipboard, while something is. The in-app
            /// clipboard outlives the menu that filled it, so the footer is the
            /// only place that says a paste is still possible — and, per
            /// §10.5, the place to clear it.
            Rectangle {
                id: clipboardChip
                anchors.left: operationChip.visible ? operationChip.right : statusText.right
                anchors.leftMargin: 10
                anchors.verticalCenter: parent.verticalCenter
                visible: Workspace.clipboardMode !== "" && root.width > 900
                width: clipboardRow.implicitWidth + 16
                height: Theme.controlSm
                radius: clipboardMouse.pressed ? Theme.radiusButtonPress : height / 2
                color: clipboardMouse.pressed ? Theme.accentSoftStrong
                    : (clipboardMouse.containsMouse ? Theme.accentSoft : Theme.secondaryContainer)
                border.width: clipboardChip.activeFocus ? 2 : 0
                border.color: Theme.accent

                Behavior on color {
                    enabled: Theme.motion
                    ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                }
                Behavior on radius {
                    enabled: Theme.motion
                    SpringAnimation {
                        spring: Theme.springSpatialFast
                        damping: Theme.dampSpatialFast
                        epsilon: 0.25
                    }
                }

                InkRipple { id: clipboardRipple; radius: clipboardChip.radius }

                activeFocusOnTab: clipboardChip.visible || clipboardChip.activeFocus
                Keys.onReturnPressed: { clipboardRipple.pulse(); root.clearClipboard() }
                Keys.onEnterPressed: { clipboardRipple.pulse(); root.clearClipboard() }
                Keys.onSpacePressed: { clipboardRipple.pulse(); root.clearClipboard() }

                Accessible.role: Accessible.Button
                Accessible.name: qsTr("剪贴板 %1 项，点击清空").arg(
                    clipboardCount)
                Accessible.onPressAction: root.clearClipboard()

                /// QStringList exposes `.length` to QML; qmllint's type model
                /// does not (same caveat as the transfer chip).
                // qmllint disable missing-property
                readonly property int clipboardCount: Workspace.clipboardPaths.length
                // qmllint enable missing-property

                Row {
                    id: clipboardRow
                    anchors.centerIn: parent
                    spacing: 5

                    Glyph {
                        anchors.verticalCenter: parent.verticalCenter
                        width: 11
                        height: 11
                        kind: Workspace.clipboardMode === "cut" ? "cut" : "copy"
                        tint: Theme.inkOnSecondaryContainer
                    }

                    Text {
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("剪贴板") + " " + clipboardChip.clipboardCount
                            + " · " + (Workspace.clipboardMode === "cut"
                                       ? qsTr("剪切") : qsTr("复制"))
                        color: Theme.inkOnSecondaryContainer
                        font.pixelSize: Theme.typeMicro
                        font.weight: Theme.weightStrong
                        font.features: { "tnum": 1 }
                        textFormat: Text.PlainText
                    }

                    Glyph {
                        anchors.verticalCenter: parent.verticalCenter
                        width: 9
                        height: 9
                        kind: "close"
                        tint: Theme.inkOnSecondaryContainer
                        opacity: clipboardMouse.containsMouse ? 1 : 0.65
                    }
                }

                ToolTip { text: qsTr("清空剪贴板") }

                MouseArea {
                    id: clipboardMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onPressed: function (mouse) { clipboardRipple.burst(mouse.x, mouse.y) }
                    onReleased: clipboardRipple.release()
                    onCanceled: clipboardRipple.release()
                    onClicked: root.clearClipboard()
                }
            }

            // ── Centre: the running transfer ──────────────────────────────
            // The capsule is shared with the action bar (TransferChip.qml):
            // both footer states must keep the queue's only door visible, and
            // a paste is exactly what a selection leads to.
            TransferChip {
                id: statusTransfer
                anchors.verticalCenter: parent.verticalCenter
                x: Math.max(clipboardChip.visible
                        ? clipboardChip.x + clipboardChip.width + 12
                        : (operationChip.visible
                            ? operationChip.x + operationChip.width + 12
                            : statusText.x + statusText.width + 12),
                    (parent.width - width) / 2)
                visible: statusTransfer.count > 0
                    && statusTransfer.x + statusTransfer.width < statusRight.x - 8
                onOpenRequested: function (x, y) { transferQueue.openAbove(x, y) }
            }

            // ── Right: repository and pane switches ───────────────────────
            Row {
                id: statusRight
                anchors.right: parent.right
                anchors.rightMargin: 8
                anchors.verticalCenter: parent.verticalCenter
                spacing: 2

                // The status center's door. The badge is the unread failure
                // count; opening the panel clears it, the rows stay until the
                // user clears the history.
                Item {
                    id: historyChip
                    width: historyRow.implicitWidth + 12
                    height: Theme.controlSm
                    visible: Workspace.operationCount > 0

                    Accessible.role: Accessible.Button
                    Accessible.name: Workspace.failureCount > 0
                        ? qsTr("状态中心，%1 项失败").arg(Workspace.failureCount)
                        : qsTr("状态中心")
                    Accessible.onPressAction: historyChip.openPanel()

                    activeFocusOnTab: historyChip.visible || historyChip.activeFocus
                    Keys.onReturnPressed: historyChip.openPanel()
                    Keys.onSpacePressed: historyChip.openPanel()

                    function openPanel() {
                        const point = historyChip.mapToItem(null, 0, 0)
                        statusCenter.openAbove(point.x, point.y)
                    }

                    Rectangle {
                        id: historyPlate
                        anchors.fill: parent
                        radius: historyMouse.pressed ? Theme.radiusButtonPress : height / 2
                        color: statusCenter.shown ? Theme.secondaryContainer
                            : (historyMouse.containsMouse ? Theme.hover : "transparent")
                        border.width: historyChip.activeFocus ? 2 : 0
                        border.color: Theme.accent

                        Behavior on color {
                            enabled: Theme.motion
                            ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                        }
                        Behavior on radius {
                            enabled: Theme.motion
                            SpringAnimation { spring: Theme.springSpatialFast; damping: Theme.dampSpatialFast; epsilon: 0.25 }
                        }

                        InkRipple { id: historyRipple; radius: historyPlate.radius }
                    }

                    Row {
                        id: historyRow
                        anchors.centerIn: parent
                        spacing: 4

                        Glyph {
                            anchors.verticalCenter: parent.verticalCenter
                            kind: "clock"
                            implicitWidth: 12
                            implicitHeight: 12
                            tint: Workspace.failureCount > 0 ? Theme.danger
                                : (statusCenter.shown ? Theme.inkOnSecondaryContainer : Theme.inkSecondary)
                        }

                        Text {
                            visible: Workspace.failureCount > 0
                            anchors.verticalCenter: parent.verticalCenter
                            text: Workspace.failureCount
                            color: Theme.danger
                            font.pixelSize: Theme.typeMicro
                            font.family: Theme.monoFamily
                        }
                    }

                    ToolTip { text: qsTr("状态中心") }

                    MouseArea {
                        id: historyMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onPressed: function (mouse) { historyRipple.burst(mouse.x, mouse.y) }
                        onReleased: historyRipple.release()
                        onCanceled: historyRipple.release()
                        onClicked: historyChip.openPanel()
                    }
                }

                // The branch is a name, not a pill: the colour in this bar
                // belongs to the signal and to nothing else.
                Item {
                    id: gitStatus
                    width: gitStatusRow.implicitWidth + 14
                    height: Theme.controlSm
                    visible: root.gitVisible && root.width >= 900

                    Accessible.role: Accessible.Button
                    Accessible.name: qsTr("分支 %1，打开分支面板")
                        .arg(root.gitListing !== null ? root.gitListing.gitBranch : "")
                    Accessible.onPressAction: gitStatus.openPanel()

                    activeFocusOnTab: gitStatus.visible || gitStatus.activeFocus
                    Keys.onReturnPressed: { gitRipple.pulse(); gitStatus.openPanel() }
                    Keys.onSpacePressed: { gitRipple.pulse(); gitStatus.openPanel() }

                    function openPanel(): void {
                        const point = gitStatus.mapToItem(null, 0, 0)
                        gitPanel.openAbove(point.x, point.y)
                    }

                    Rectangle {
                        id: gitPlate
                        anchors.fill: parent
                        radius: gitStatusMouse.pressed ? Theme.radiusButtonPress : height / 2
                        color: gitPanel.shown ? Theme.secondaryContainer
                            : (gitStatusMouse.containsMouse ? Theme.hover : "transparent")
                        border.width: gitStatus.activeFocus ? 2 : 0
                        border.color: Theme.accent

                        Behavior on color {
                            enabled: Theme.motion
                            ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                        }
                        Behavior on radius {
                            enabled: Theme.motion
                            SpringAnimation { spring: Theme.springSpatialFast; damping: Theme.dampSpatialFast; epsilon: 0.25 }
                        }

                        InkRipple { id: gitRipple; radius: gitPlate.radius }
                    }

                    Row {
                        id: gitStatusRow
                        anchors.centerIn: parent
                        spacing: 4

                        Glyph {
                            anchors.verticalCenter: parent.verticalCenter
                            kind: "branch"
                            implicitWidth: 12
                            implicitHeight: 12
                            tint: gitPanel.shown ? Theme.inkOnSecondaryContainer : Theme.inkSecondary
                        }

                        Text {
                            anchors.verticalCenter: parent.verticalCenter
                            width: Math.min(implicitWidth, 120)
                            text: root.gitListing !== null ? root.gitListing.gitBranch : ""
                            color: gitPanel.shown ? Theme.inkOnSecondaryContainer
                                : (root.gitListing !== null && root.gitListing.gitDetached
                                    ? Theme.inkTertiary : Theme.inkSecondary)
                            font.family: Theme.monoFamily
                            font.pixelSize: Theme.typeMicro
                            textFormat: Text.PlainText
                            elide: Text.ElideMiddle
                        }
                    }

                    ToolTip { text: qsTr("Git 分支与状态") }

                    MouseArea {
                        id: gitStatusMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onPressed: function (mouse) { gitRipple.burst(mouse.x, mouse.y) }
                        onReleased: gitRipple.release()
                        onCanceled: gitRipple.release()
                        onClicked: gitStatus.openPanel()
                    }
                }

                Rectangle {
                    width: Theme.ruleWidth(Screen.devicePixelRatio)
                    height: 12
                    anchors.verticalCenter: parent.verticalCenter
                    color: Theme.hairline
                    visible: gitStatus.visible
                }

                // §7.3.3: tags, filters and the sidebar are status-bar
                // entries, not view-menu secrets. They only make sense over a
                // real listing, so the overview, a space and the bin keep
                // their own footers.
                StatusChip {
                    id: filtersStatus
                    label: qsTr("已筛选")
                    glyph: "filter"
                    checked: true
                    visible: root.folderActive && filterMenu.active
                    onActivated: {
                        const point = filtersStatus.mapToItem(null, 0, 0)
                        filterMenu.openAbove(point.x, point.y)
                    }
                }

                StatusChip {
                    id: flattenStatus
                    label: qsTr("压平")
                    glyph: "branch"
                    checked: root.flattenActive
                    visible: root.folderActive && !root.remoteLocation
                    onActivated: root.toggleFlatten()
                }

                StatusChip {
                    id: shelfStatus
                    label: ShelfStore.count > 0
                        ? qsTr("暂存篮 (%1)").arg(ShelfStore.count)
                        : qsTr("暂存篮")
                    glyph: "plus"
                    checked: ShelfStore.panelOpen
                    visible: ShelfStore.count > 0 || ShelfStore.panelOpen
                    onActivated: root.toggleShelf()
                }

                Rectangle {
                    width: Theme.ruleWidth(Screen.devicePixelRatio)
                    height: 12
                    anchors.verticalCenter: parent.verticalCenter
                    color: Theme.hairline
                    visible: filtersStatus.visible || flattenStatus.visible || shelfStatus.visible
                }

                Item {
                    id: inspectorToggle
                    width: inspectorToggleRow.implicitWidth + 12
                    height: Theme.controlSm
                    visible: root.folderActive || root.trashActive

                    Accessible.role: Accessible.Button
                    Accessible.name: root.inspectorVisible ? qsTr("隐藏检查器") : qsTr("显示检查器")

                    /// The status bar closes the tab chain, so its two pane
                    /// switches are the last stops: Enter flips them the way a
                    /// click does.
                    activeFocusOnTab: inspectorToggle.visible || inspectorToggle.activeFocus
                    Keys.onReturnPressed: root.toggleInspector()
                    Keys.onSpacePressed: root.toggleInspector()

                    Rectangle {
                        anchors.fill: parent
                        visible: inspectorToggle.activeFocus
                        color: "transparent"
                        border.width: 1
                        border.color: Theme.accent
                        radius: Theme.radiusSm
                    }

                    Rectangle {
                        anchors.fill: parent
                        radius: Theme.radiusSm
                        color: inspectorToggleMouse.containsMouse
                            ? Theme.hover : "transparent"
                    }

                    Row {
                        id: inspectorToggleRow
                        anchors.centerIn: parent
                        spacing: 4

                        Glyph {
                            anchors.verticalCenter: parent.verticalCenter
                            kind: "panel"
                            implicitWidth: 14
                            implicitHeight: 14
                            tint: root.inspectorVisible ? Theme.ink : Theme.inkTertiary
                        }

                        Text {
                            anchors.verticalCenter: parent.verticalCenter
                            text: qsTr("检查器")
                            visible: root.width >= 720
                            color: root.inspectorVisible ? Theme.ink : Theme.inkTertiary
                            font.pixelSize: Theme.typeMicro
                        }
                    }

                    MouseArea {
                        id: inspectorToggleMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        onClicked: root.toggleInspector()
                    }
                }

                Item {
                    id: terminalToggle
                    width: terminalToggleRow.implicitWidth + 12
                    height: Theme.controlSm
                    visible: root.folderActive
                    opacity: root.remoteLocation ? 0.35 : 1

                    Accessible.role: Accessible.Button
                    Accessible.name: root.terminalActive ? qsTr("隐藏终端") : qsTr("显示终端")

                    activeFocusOnTab: (terminalToggle.visible && !root.remoteLocation) || terminalToggle.activeFocus
                    Keys.onReturnPressed: root.toggleTerminal()
                    Keys.onSpacePressed: root.toggleTerminal()

                    Rectangle {
                        anchors.fill: parent
                        visible: terminalToggle.activeFocus
                        color: "transparent"
                        border.width: 1
                        border.color: Theme.accent
                        radius: Theme.radiusSm
                    }

                    Rectangle {
                        anchors.fill: parent
                        radius: Theme.radiusSm
                        color: terminalToggleMouse.containsMouse
                            ? Theme.hover : "transparent"
                    }

                    Row {
                        id: terminalToggleRow
                        anchors.centerIn: parent
                        spacing: 4

                        Glyph {
                            anchors.verticalCenter: parent.verticalCenter
                            kind: "terminal"
                            implicitWidth: 14
                            implicitHeight: 14
                            tint: root.terminalActive ? Theme.ink : Theme.inkTertiary
                        }

                        Text {
                            anchors.verticalCenter: parent.verticalCenter
                            text: qsTr("终端")
                            visible: root.width >= 720
                            color: root.terminalActive ? Theme.ink : Theme.inkTertiary
                            font.pixelSize: Theme.typeMicro
                        }
                    }

                    MouseArea {
                        id: terminalToggleMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        enabled: !root.remoteLocation
                        onClicked: root.toggleTerminal()
                    }
                }
            }
        }
    }
    }

    // The native resize border Windows gets from its hit test. Invisible there,
    // and only the six-pixel frame is interactive elsewhere.
    ResizeHandles {
        anchors.fill: parent
        window: root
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

        function draggedTab(drag) {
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
                "acceptable": token !== root.token || onStrip,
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

    DisplayMenu {
        id: displayMenu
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

    FilterMenu {
        id: filterMenu
        anchors.fill: parent
        dark: root.dark
        accent: root.accent
        hiddenShortcut: root.shortcutDisplay("explorer.toggleHidden")
    }

    Menu {
        id: moreMenu
        anchors.fill: parent
        dark: root.dark

        onActionTriggered: function (id) {
            root.runMoreAction(id)
        }
    }

    /// The status bar's tag filter. One row per defined tag; choosing one runs
    /// the same `tag:` search the inspector's tag list uses, so there is one
    /// meaning of "show me this tag" in the shell.
    Menu {
        id: tagsMenu
        anchors.fill: parent
        dark: root.dark

        onActionTriggered: function (id) {
            if (id.indexOf("tag:") === 0 && id !== "tag:none")
                root.searchTag(id.substring(4))
        }
    }

    /// The filter row's type categories. It is its own menu rather than a row
    /// of chips because the catalogue is six entries long and the bar has to
    /// stay one row; the entries are the categories the backend already
    /// filters by, not a second taxonomy.
    Menu {
        id: searchHistoryMenu
        anchors.fill: parent
        dark: root.dark

        onActionTriggered: function (id) {
            root.runHistoryEntry(id)
        }
    }

    Menu {
        id: newMenu
        anchors.fill: parent
        dark: root.dark

        onActionTriggered: function (id) {
            if (id === "newTab")
                root.addTabHere()
            else if (id === "connectNetwork")
                connectDialog.open()
            else
                root.runMenuAction(id)
        }
    }

    Menu {
        id: searchTypeMenu
        anchors.fill: parent
        dark: root.dark

        onActionTriggered: function (id) {
            root.setSearchType(id)
        }
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.viewList")
        enabled: !root.modalOpen && sequence !== ""
        onActivated: ExplorerPrefs.setString("viewMode", "list")
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.viewGrid")
        enabled: !root.modalOpen && sequence !== ""
        onActivated: ExplorerPrefs.setString("viewMode", "grid")
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.viewColumn")
        enabled: !root.modalOpen && sequence !== ""
        onActivated: ExplorerPrefs.setString("viewMode", "column")
    }

    // History comes before the pane switch: it is the gesture a file manager
    // is used most, and it has to work from the listing, the split pane and the
    // path bar alike, so it is a window-level Shortcut rather than a Key
    // handler inside one of them.
    Shortcut {
        sequence: root.shortcutSequence("explorer.goBack")
        enabled: !root.modalOpen && sequence !== "" && root.canGoBack && !root.headerResizeFocused
        onActivated: root.goBack()
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.goForward")
        enabled: !root.modalOpen && sequence !== "" && root.canGoForward && !root.headerResizeFocused
        onActivated: root.goForward()
    }

    Shortcut {
        /// §8.3 / §10.2: F6 cycles the window's regions — sidebar, listing,
        /// the second pane, inspector, terminal — and Shift+F6 walks the same
        /// ring backwards. The old behaviour (toggle the split panes) only
        /// worked while split view was on; the ring includes the second pane,
        /// so both panes are still one key apart.
        sequence: root.shortcutSequence("explorer.switchPane")
        enabled: !root.modalOpen && !root.pathEditing && !root.splitPathEditing
            && sequence !== ""
        onActivated: root.cycleFocus(false)
    }

    Shortcut {
        sequence: "Shift+F6"
        enabled: !root.modalOpen && !root.pathEditing && !root.splitPathEditing
        onActivated: root.cycleFocus(true)
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.displayOptions")
        enabled: sequence !== ""
        onActivated: root.openDisplayMenu()
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.filters")
        enabled: sequence !== ""
        onActivated: {
            // The filter menu lost its status-bar button; it now opens under
            // the nav bar's overflow button, where the rest of the listing
            // switches live.
            root.openFiltersMenu()
        }
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.toggleSplit")
        enabled: sequence !== ""
        onActivated: ExplorerPrefs.setBool("splitEnabled", !ExplorerPrefs.splitEnabled)
    }

    Shortcut {
        sequence: "F5"
        enabled: root.splitTransferActive
        onActivated: root.transferToOtherPane("copy")
    }

    // F6 belongs to the focus ring above (§10.2). The old "move to the other
    // pane" gesture moves to Ctrl+F5, which keeps the verb reachable without
    // fighting the cycle.
    Shortcut {
        sequence: "Ctrl+F5"
        enabled: root.splitTransferActive
        onActivated: root.transferToOtherPane("cut")
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.properties")
        enabled: !root.modalOpen && !root.pathEditing && !root.trashActive
                  && sequence !== ""
        onActivated: {
            const list = root.splitActive && root.splitFocused && root.splitList !== null
                ? root.splitList : fileList
            const path = list.currentPath()
            if (path !== "")
                root.openProperties(path)
        }
    }

    /// Bumped by every shell-command answer. The row menu is rebuilt in place
    /// when it lands, so the applications' rows appear under the pointer
    /// instead of on the next right-click.
    readonly property int shellCommandRevision: shellCommands.revision

    onShellCommandRevisionChanged: {
        if (!menu.shown)
            return
        if (root.contextKind === "row" && root.contextPath !== "")
            menu.replaceActions(root.rowMenuMore
                ? root.rowMoreMenuItems() : root.rowMenuItems())
        else if (root.contextKind === "empty")
            menu.replaceActions(root.emptyMenuItems(root.contextBackgroundReadOnly))
    }

    /// The open-with handlers land the same way: the submenu already shows
    /// "choose another app", and the applications' rows join it in place.
    Connections {
        target: openWithApps
        function onLoadedChanged() {
            if (openWithApps.loaded && menu.shown
                    && root.contextKind === "row" && root.contextPath !== "")
                menu.replaceActions(root.rowMenuMore
                    ? root.rowMoreMenuItems() : root.rowMenuItems())
        }
    }

    Connections {
        target: TagStore
        function onTagsChanged(paths) {
            root.syncTagsToLists(paths)
        }
        function onDefinitionsChanged() {
            root.syncTagDefinitions()
        }
    }

    Menu {
        id: menu
        anchors.fill: parent
        dark: root.dark

        onActionTriggered: function (id) {
            root.runMenuAction(id)
            root.modalClosed()
        }
        onShownChanged: {
            if (!menu.shown) {
                root.expandedCrumbPath = ""
                root.modalClosed()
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

    LazySurface {
        id: propertiesDialog
        anchors.fill: parent
        z: 1005
        surface: Component {
            PropertiesDialog {
                anchors.fill: parent
                dark: root.dark
                accent: root.accent

                onChanged: root.reloadAfterOperation("properties", "")
                onClosed: root.modalClosed()
                onBrowseRequested: function (path) {
                    propertiesDialog.close()
                    root.navigate(path)
                }
            }
        }
        function open(path: string): void {
            instantiate().open(path);
        }
        function close(): void {
            if (content !== null)
                content.close();
        }
    }

    LazySurface {
        id: bulkRenameDialog
        anchors.fill: parent
        z: 1006
        surface: Component {
            BulkRenameDialog {
                anchors.fill: parent
                dark: root.dark
                accent: root.accent

                onClosed: root.modalClosed()
            }
        }
        function open(paths: list<string>): void {
            instantiate().open(paths);
        }
        function close(): void {
            if (content !== null)
                content.close();
        }
    }

    LazySurface {
        id: moveToDialog
        anchors.fill: parent
        z: 1007
        surface: Component {
            MoveToDialog {
                anchors.fill: parent
                dark: root.dark
                accent: root.accent

                onClosed: root.modalClosed()
            }
        }
        function open(destination: string, moving: list<string>): void {
            instantiate().open(destination, moving);
        }
        function openExtract(destination: string, source: string): void {
            instantiate().openExtract(destination, source);
        }
        function close(): void {
            if (content !== null)
                content.close();
        }
    }

    LazySurface {
        id: filePickerLayer
        anchors.fill: parent
        z: 1008
        surface: Component {
            FilePicker {
                anchors.fill: parent
                dark: root.dark
                accent: root.accent

                onClosed: root.onFilePickerClosed()
            }
        }
        function pick(options: var, onAccepted: var): void {
            const picker = instantiate()
            if (picker !== null)
                picker.pick(options, onAccepted)
        }
        function close(): void {
            if (content !== null)
                content.close();
        }
    }

    LazySurface {
        id: locksmithDialog
        anchors.fill: parent
        z: 1008
        surface: Component {
            LocksmithDialog {
                anchors.fill: parent
                dark: root.dark

                onRetried: function (recordId) {
                    Workspace.retryOperation(recordId)
                    root.modalClosed()
                }
                onClosed: root.modalClosed()
            }
        }
        function open(paths: list<string>): void {
            instantiate().open(paths);
        }
        function openInUse(
            recordId: string,
            kind: string,
            targetName: string,
            paths: list<string>,
            detail: string,
            holdersJson: string,
            retryable: bool
        ): void {
            instantiate().openInUse(recordId, kind, targetName, paths, detail, holdersJson, retryable);
        }
        function close(): void {
            if (content !== null)
                content.close();
        }
    }

    LazySurface {
        id: duplicateFinderDialog
        anchors.fill: parent
        z: 1009
        surface: Component {
            DuplicateFinderDialog {
                anchors.fill: parent
                dark: root.dark
                accent: root.accent

                onClosed: root.modalClosed()
            }
        }
        function open(path: string): void {
            instantiate().open(path);
        }
        function close(): void {
            if (content !== null)
                content.close();
        }
    }

    LazySurface {
        id: checksumDialog
        anchors.fill: parent
        z: 1010
        surface: Component {
            ChecksumDialog {
                anchors.fill: parent
                dark: root.dark
                accent: root.accent

                onClosed: root.modalClosed()
            }
        }
        function openVerify(path: string): void {
            instantiate().openVerify(path);
        }
        function openGenerate(paths: list<string>, directory: string): void {
            instantiate().openGenerate(paths, directory);
        }
        function close(): void {
            if (content !== null)
                content.close();
        }
    }

    LazySurface {
        id: spaceAnalyzerDialog
        anchors.fill: parent
        z: 1011
        surface: Component {
            SpaceAnalyzerDialog {
                anchors.fill: parent
                dark: root.dark
                accent: root.accent

                onNavigateExplorerRequested: function (path, isDir) {
                    if (isDir) {
                        root.navigate(path)
                    } else {
                        const parent = root.parentOf(path)
                        if (parent !== "")
                            root.navigate(parent)
                        root.revealSelection(path)
                    }
                    spaceAnalyzerDialog.close()
                }
                onClosed: root.modalClosed()
            }
        }
        function open(path: string): void {
            instantiate().open(path);
        }
        function close(): void {
            if (content !== null)
                content.close();
        }
    }

    LazySurface {
        id: workspaceManagerDialog
        anchors.fill: parent
        z: 1012
        surface: Component {
            WorkspaceManagerDialog {
                anchors.fill: parent
                dark: root.dark
                accent: root.accent
                captureSnapshot: root.captureWorkspaceSnapshotJson

                onApplyLayoutRequested: function (id, name, layoutJson) {
                    root.applyWorkspaceLayout(id, name, layoutJson)
                }
                onClosed: root.modalClosed()
            }
        }
        function open(): void {
            instantiate().open();
        }
        function close(): void {
            if (content !== null)
                content.close();
        }
    }

    Connections {
        target: CompareBridge

        function onActiveChanged() {
            root.syncCompareToModels()
        }

        function onDiffOnlyChanged() {
            root.syncCompareToModels()
        }

        function onStatusesChanged() {
            root.syncCompareToModels()
        }

        function onSyncPlanReady(direction, copyToRight, copyToLeft) {
            if (copyToRight.length === 0 && copyToLeft.length === 0) {
                toast.show(qsTr("当前目录在此同步方向上没有需要复制的差异"), false)
                return
            }
            if (copyToRight.length > 0 && CompareBridge.rightRoot !== "")
                Workspace.transferEntries(copyToRight, CompareBridge.rightRoot, false)
            if (copyToLeft.length > 0 && CompareBridge.leftRoot !== "")
                Workspace.transferEntries(copyToLeft, CompareBridge.leftRoot, false)
            toast.show(qsTr("已提交 %1 个同步复制任务").arg(copyToRight.length + copyToLeft.length), false)
        }
    }

    Connections {
        target: SpaceAnalyzerBridge

        function onEntryRemoved(path) {
            if (root.activeTab !== null && root.activeTab.listing !== null && root.folderActive)
                root.activeTab.listing.reload()
            if (root.splitTab !== null && root.splitTab.listing !== null && root.splitActive)
                root.splitTab.listing.reload()
            trashModel.refresh()
        }
    }

    LazySurface {
        id: namePrompt
        anchors.fill: parent
        z: 1001
        surface: Component {
            NamePrompt {
                anchors.fill: parent
                dark: root.dark

                onAccepted: function (text) {
                    root.acceptName(text)
                    root.modalClosed()
                }
                onCanceled: root.modalClosed()
            }
        }
        function open(title: string, initial: string, placeholder: string): void {
            instantiate().open(title, initial, placeholder);
        }
        function close(): void {
            if (content !== null)
                content.close();
        }
    }

    LazySurface {
        id: confirmDialog
        anchors.fill: parent
        z: 1002
        surface: Component {
            ConfirmDialog {
                anchors.fill: parent
                dark: root.dark

                onAccepted: root.acceptConfirm()
                onCanceled: {
                    root.confirmMode = ""
                    root.confirmTrashIds = []
                    root.modalClosed()
                }
            }
        }
        function open(title: string, text: string, label: string, isDanger: bool): void {
            instantiate().open(title, text, label, isDanger);
        }
        function close(): void {
            if (content !== null)
                content.close();
        }
    }

    LazySurface {
        id: passwordDialog
        anchors.fill: parent
        z: 1003
        surface: Component {
            ArchivePasswordDialog {
                anchors.fill: parent
                dark: root.dark

                onAccepted: function (password) {
                    root.acceptArchivePassword(password)
                }
                onCanceled: {
                    root.resetArchiveState()
                    root.modalClosed()
                }
            }
        }
        function open(mode: string, archiveName: string, error: string): void {
            instantiate().open(mode, archiveName, error);
        }
        function close(): void {
            if (content !== null)
                content.close();
        }
        // A failed open arrives while the dialog is up, so the surface exists.
        function showError(message: string): void {
            if (content !== null)
                content.showError(message);
        }
    }


    LazySurface {
        id: commandPalette
        anchors.fill: parent
        z: 1200
        surface: Component {
            CommandPalette {
                anchors.fill: parent
                dark: root.dark
                accent: root.accent
                textColor: root.textColor
                mutedColor: root.mutedColor
                hairline: root.hairline
                overviewModel: overviewModelInstance
                folderActive: root.folderActive
                remoteLocation: root.remoteLocation
                scopePath: root.folderActive ? root.activePath : Workspace.homeDirectory
                shortcutMap: root.shortcutMap
                isMac: root.isMac

                onActivated: function (kind, value) {
                    commandPalette.closePalette()
                    root.handlePaletteActivation(kind, value)
                }
                onClosed: root.modalClosed()
            }
        }
        function openPalette(): void {
            instantiate().openPalette();
        }
        function closePalette(): void {
            if (content !== null)
                content.closePalette();
        }
        function rebuild(): void {
            if (content !== null)
                content.rebuild();
        }
    }

    LazySurface {
        id: connectDialog
        anchors.fill: parent
        z: 1001
        surface: Component {
            ConnectDialog {
                anchors.fill: parent
                dark: root.dark
                accent: root.accent

                onTestRequested: function (protocol, host, port, username, password) {
                    root.startConnectionTest(protocol, host, port, username, password)
                }
                onSaveRequested: function (protocol, host, port, username, password, remember) {
                    root.startConnectionSave(protocol, host, port, username, password, remember)
                }
                onCanceled: root.modalClosed()
            }
        }
        function open(): void {
            instantiate().open();
        }
        /// A discovered server opens the dialog with protocol, host and port
        /// already filled; the surface is created on this first use.
        function openWith(protocol, host, port) {
            instantiate().openWith(protocol, host, port);
        }
        function close(): void {
            if (content !== null)
                content.close();
        }
        function dismiss(): void {
            if (content !== null)
                content.dismiss();
        }
        // Replies from the connection test land after `open()`, so the surface
        // already exists; the guards cover a reply racing the first open.
        function setTesting(busy: bool): void {
            if (content !== null)
                content.setTesting(busy);
        }
        function setSaving(busy: bool): void {
            if (content !== null)
                content.setSaving(busy);
        }
        function applyTestResult(ok: bool, message: string): void {
            if (content !== null)
                content.applyTestResult(ok, message);
        }
        function applySaveError(message: string): void {
            if (content !== null)
                content.applySaveError(message);
        }
    }

    LazySurface {
        id: cloudDialog
        anchors.fill: parent
        z: 1005
        surface: Component {
            CloudAccountDialog {
                anchors.fill: parent
                dark: root.dark
                accent: root.accent

                onAuthorizeRequested: function (provider, clientId, clientSecret) {
                    root.startCloudAuthorize(provider, clientId, clientSecret)
                }
                onCanceled: {
                    root.cloudPending = false
                    root.modalClosed()
                }
            }
        }
        function open(): void {
            instantiate().open();
        }
        function close(): void {
            if (content !== null)
                content.close();
        }
        function dismiss(): void {
            if (content !== null)
                content.dismiss();
        }
        function setAuthorizing(busy: bool): void {
            if (content !== null)
                content.setAuthorizing(busy);
        }
        function applyError(message: string): void {
            if (content !== null)
                content.applyError(message);
        }
    }

    LazySurface {
        id: openWithDialog
        anchors.fill: parent
        z: 1004
        surface: Component {
            OpenWithDialog {
                anchors.fill: parent
                dark: root.dark
                accent: root.accent

                onCanceled: root.modalClosed()
            }
        }
        function open(targetPath: string): void {
            instantiate().open(targetPath);
        }
        function close(): void {
            if (content !== null)
                content.close();
        }
        function dismiss(): void {
            if (content !== null)
                content.dismiss();
        }
        function showError(message: string): void {
            if (content !== null)
                content.showError(message);
        }
    }

    LazySurface {
        id: updateDialog
        anchors.fill: parent
        z: 1005
        surface: Component {
            UpdateDialog {
                anchors.fill: parent
                dark: root.dark
                accent: root.accent

                onCanceled: root.modalClosed()
            }
        }
        function open(): void {
            instantiate().open();
        }
        function close(): void {
            if (content !== null)
                content.close();
        }
        function dismiss(): void {
            if (content !== null)
                content.dismiss();
        }
    }

    // Both are bound to `Workspace` rather than opened by a function: the
    // pending batch and the queue live in the command surface, so a dialog that
    // also kept its own open flag could disagree with them.
    LazySurface {
        id: transferConflict
        anchors.fill: parent
        z: 1003
        visible: Workspace.conflictIndex > 0
        loadWhenShown: visible
        surface: Component {
            TransferConflictDialog {
                anchors.fill: parent
                dark: root.dark
                accent: root.accent

                onModalClosed: root.modalClosed()
            }
        }
    }

    QuickPreview {
        id: quickPreview
        anchors.fill: parent
        dark: root.dark
        accent: root.accent
        onOpenRequested: function (path, isDir) {
            root.acceptPreview(path, isDir)
        }
        onStepRequested: function (delta) {
            root.stepQuickPreview(delta)
        }
    }

    LazySurface {
        id: statusCenter

        anchors.fill: parent
        z: 1003
        surface: Component {
            StatusCenter {
                anchors.fill: parent
                dark: root.dark
                accent: root.accent

                onVisibleChanged: {
                    if (!visible)
                        root.modalClosed()
                }
            }
        }

        function openAbove(x: real, y: real): void {
            instantiate().openAbove(x, y)
        }

        function close(): void {
            if (content !== null)
                content.close()
        }
    }

    LazySurface {
        id: transferQueue
        anchors.fill: parent
        z: 1002
        surface: Component {
            TransferQueue {
                anchors.fill: parent
                dark: root.dark
                accent: root.accent

                onVisibleChanged: {
                    if (!visible)
                        root.modalClosed()
                }
            }
        }

        function openAbove(x: real, y: real): void {
            instantiate().openAbove(x, y)
        }

        function close(): void {
            if (content !== null)
                content.close()
        }
    }

    LazySurface {
        id: gitPanel
        anchors.fill: parent
        z: 1002
        surface: Component {
            GitPanel {
                anchors.fill: parent
                repo: root.gitListing
                dark: root.dark
                accent: root.accent

                onVisibleChanged: {
                    if (!visible)
                        root.modalClosed()
                }
            }
        }
        readonly property bool creating: content !== null && content.creating
        function openAbove(x: real, y: real): void {
            instantiate().openAbove(x, y);
        }
        function close(): void {
            if (content !== null)
                content.close()
        }
    }

    // The detached installer is already waiting for this process to exit; the
    // quit is what lets it replace the mapped Qt libraries and relaunch.
    Connections {
        target: Updater
        enabled: root.firstWindow

        function onRestartRequested() {
            Qt.quit()
        }

        function onAvailableChanged() {
            if (Updater.available && !updateDialog.shown)
                toast.show(qsTr("发现新版本 v") + Updater.latestVersion, false)
        }
    }

    Toast {
        id: toast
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

    Shortcut {
        sequence: root.shortcutSequence("app.newTab")
        enabled: !root.modalOpen && sequence !== ""
        onActivated: root.addTabHere()
    }

    Shortcut {
        sequence: root.shortcutSequence("app.newWindow")
        enabled: !root.modalOpen && sequence !== ""
        onActivated: root.newWindowAt(root.activePath)
    }

    Shortcut {
        sequence: root.shortcutSequence("app.commandBar")
        enabled: !root.modalOpen && sequence !== ""
        onActivated: commandPalette.openPalette()
    }

    Shortcut {
        sequence: root.shortcutSequence("app.closeTab")
        enabled: !root.modalOpen && sequence !== ""
        onActivated: root.closeTab(root.activeIndex)
    }

    /// The browser gesture for a tab closed by mistake. It is in the action
    /// table like every other binding, so the settings panel can change it.
    Shortcut {
        sequence: root.shortcutSequence("app.reopenTab")
        enabled: !root.modalOpen && sequence !== ""
        onActivated: root.reopenClosedTab()
    }

    Shortcut {
        sequence: root.shortcutSequence("app.nextTab")
        enabled: !root.modalOpen && sequence !== ""
        onActivated: root.cycleTab(1)
    }

    Shortcut {
        sequence: root.shortcutSequence("app.previousTab")
        enabled: !root.modalOpen && sequence !== ""
        onActivated: root.cycleTab(-1)
    }

    Shortcut {
        sequence: root.shortcutSequence("app.pathJump")
        enabled: !root.modalOpen && root.folderActive && sequence !== ""
        onActivated: root.beginPathEditing()
    }

    Shortcut {
        sequence: root.shortcutSequence("app.toggleTerminal")
        enabled: !root.modalOpen && root.folderActive && !root.remoteLocation
            && sequence !== ""
        onActivated: root.toggleTerminal()
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.focusSearch")
        enabled: !root.modalOpen && root.folderActive
            && !root.remoteLocation && sequence !== ""
        onActivated: root.openSearch()
    }

    Shortcut {
        sequence: root.shortcutSequence("app.toggleSidebar")
        enabled: !root.modalOpen && sequence !== ""
        onActivated: root.toggleSidebar()
    }

    Shortcut {
        sequence: root.shortcutSequence("app.toggleInspector")
        enabled: !root.modalOpen && (root.folderActive || root.trashActive)
            && sequence !== ""
        onActivated: root.toggleInspector()
    }

    Shortcut {
        sequence: root.shortcutSequence("app.openSettings")
        enabled: !root.modalOpen && !settingsView.capturing && sequence !== ""
        onActivated: root.openSettingsTab()
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.newFolder")
        enabled: !root.modalOpen && root.folderActive && sequence !== ""
        onActivated: root.promptCreate(true)
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.refresh")
        /// In split view F5 and F6 belong to the pane transfer (§11.4), so a
        /// refresh binding on either key yields to it instead of leaving Qt
        /// with an ambiguous shortcut that fires neither.
        enabled: !root.modalOpen && sequence !== ""
                 && !(root.splitTransferActive
                      && (sequence === "F5" || sequence === "F6"))
        onActivated: {
            if (root.activeTab !== null)
                root.activeTab.listing.reload()
        }
    }


    // Rows that used to be menu-only. The dispatchers reuse the same bridge
    // calls the context menu makes; the guards keep a shortcut from acting on
    // an empty selection or a modal.
    Shortcut {
        sequence: root.shortcutSequence("explorer.copyPath")
        enabled: !root.modalOpen && sequence !== ""
        onActivated: {
            const path = root.shortcutPath()
            if (path === "")
                return
            if (Workspace.copyText(path))
                toast.show(qsTr("已复制路径"), false)
            else
                toast.show(qsTr("无法写入剪贴板"), true)
        }
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.copyName")
        enabled: !root.modalOpen && sequence !== ""
        onActivated: {
            const path = root.shortcutPath()
            if (path === "")
                return
            const name = path.split(/[\\/]/).pop()
            if (Workspace.copyText(name))
                toast.show(qsTr("已复制名称"), false)
            else
                toast.show(qsTr("无法写入剪贴板"), true)
        }
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.openWith")
        enabled: !root.modalOpen && sequence !== "" && root.shortcutSelection().length === 1
        onActivated: {
            const path = root.shortcutPath()
            if (Workspace.openWithPickerSupported)
                openWithDialog.open(path)
            else
                Workspace.openWith(path)
        }
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.compressZip")
        enabled: !root.modalOpen && sequence !== "" && root.shortcutSelection().length > 0
        onActivated: root.startCompress("zip", false)
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.extractHere")
        enabled: !root.modalOpen && sequence !== "" && root.shortcutSelection().length === 1
        onActivated: root.startExtract(root.shortcutPath())
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.measureSize")
        enabled: !root.modalOpen && sequence !== "" && root.shortcutSelection().length > 0
        onActivated: Workspace.measureFolders(root.shortcutSelection())
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.compareHashes")
        enabled: !root.modalOpen && sequence !== "" && root.shortcutSelection().length === 2
        onActivated: Workspace.compareHashes(root.shortcutSelection())
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.duplicate")
        enabled: !root.modalOpen && sequence !== "" && root.shortcutSelection().length > 0
        onActivated: Workspace.duplicateEntries(root.shortcutSelection())
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.createShortcut")
        enabled: !root.modalOpen && sequence !== "" && root.shortcutSelection().length > 0
        onActivated: Workspace.createShortcuts(root.shortcutSelection(),
                                                root.shortcutDirectory())
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.moveTo")
        enabled: !root.modalOpen && sequence !== "" && root.shortcutSelection().length > 0
        onActivated: moveToDialog.open(root.shortcutDirectory(), root.shortcutSelection())
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.bulkRename")
        enabled: !root.modalOpen && sequence !== "" && root.shortcutSelection().length > 0
        onActivated: bulkRenameDialog.open(root.shortcutSelection())
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.cycleView")
        enabled: !root.modalOpen && sequence !== ""
        onActivated: root.cycleViewMode()
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.toggleSizeUnits")
        enabled: !root.modalOpen && sequence !== ""
        onActivated: root.toggleSizeUnits()
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.toggleFlatten")
        enabled: !root.modalOpen && sequence !== "" && root.folderActive && !root.remoteLocation
        onActivated: root.toggleFlatten()
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.toggleShelf")
        enabled: !root.modalOpen && sequence !== ""
        onActivated: root.toggleShelf()
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.findDuplicates")
        enabled: !root.modalOpen && sequence !== "" && root.folderActive && !root.remoteLocation
        onActivated: root.openFindDuplicates("")
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.analyzeSpace")
        enabled: !root.modalOpen && sequence !== "" && root.folderActive && !root.remoteLocation
        onActivated: root.openSpaceAnalyzer("")
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.compareDirectories")
        enabled: !root.modalOpen && sequence !== "" && root.splitActive
        onActivated: root.toggleCompareDirectories()
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.toggleSyncBrowsing")
        enabled: !root.modalOpen && sequence !== ""
        onActivated: ExplorerPrefs.setBool("syncBrowsing", !ExplorerPrefs.syncBrowsing)
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.toggleTreeInList")
        enabled: !root.modalOpen && sequence !== "" && root.folderActive
            && ExplorerPrefs.viewMode === "list" && !root.searchActive
        onActivated: ExplorerPrefs.setBool("treeInList", !ExplorerPrefs.treeInList)
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.toggleTabLock")
        enabled: !root.modalOpen && sequence !== "" && root.folderActive
        onActivated: root.toggleTabLock(root.activeIndex)
    }

    Shortcut {
        sequence: root.shortcutSequence("explorer.manageWorkspaces")
        enabled: !root.modalOpen && sequence !== ""
        onActivated: root.openWorkspaceManager()
    }

    /// One Escape handler for whichever overlay is on top. Per-overlay
    /// shortcuts would race each other when two are visible.
    Shortcut {
        sequence: "Escape"
        enabled: root.modalOpen && !settingsView.capturing
        onActivated: {
            // Dialogs first: a question that needs an answer owns Escape while
            // it is up. Menus come last, because they are the least modal
            // surface and the one most likely to be open on top of another.
            if (quickPreview.open)
                quickPreview.close()
            else if (commandPalette.shown)
                commandPalette.closePalette()
            else if (updateDialog.shown)
                updateDialog.dismiss()
            else if (propertiesDialog.shown)
                propertiesDialog.close()
            else if (bulkRenameDialog.shown)
                bulkRenameDialog.close()
            else if (moveToDialog.shown)
                moveToDialog.close()
            else if (filePickerLayer.shown)
                filePickerLayer.close()
            else if (locksmithDialog.shown)
                locksmithDialog.close()
            else if (duplicateFinderDialog.shown)
                duplicateFinderDialog.close()
            else if (checksumDialog.shown)
                checksumDialog.close()
            else if (spaceAnalyzerDialog.shown)
                spaceAnalyzerDialog.close()
            else if (workspaceManagerDialog.shown)
                workspaceManagerDialog.close()
            else if (openWithDialog.shown)
                openWithDialog.dismiss()
            else if (namePrompt.shown)
                namePrompt.close()
            else if (passwordDialog.shown) {
                passwordDialog.close()
                root.resetArchiveState()
            } else if (transferConflict.shown)
                Workspace.cancelConflict(Workspace.conflictJobId)
            else if (cloudDialog.shown)
                cloudDialog.dismiss()
            else if (connectDialog.shown)
                connectDialog.dismiss()
            else if (confirmDialog.shown) {
                confirmDialog.close()
                root.confirmMode = ""
                root.confirmTrashIds = []
            } else if (statusCenter.shown)
                statusCenter.close()
            else if (transferQueue.shown)
                transferQueue.close()
            else if (gitPanel.shown)
                gitPanel.close()
            else if (menu.shown)
                menu.close()
            else if (displayMenu.shown)
                displayMenu.close()
            else if (filterMenu.shown)
                filterMenu.close()
            else if (moreMenu.shown)
                moreMenu.close()
            else if (newMenu.shown)
                newMenu.close()
            else if (tagsMenu.shown)
                tagsMenu.close()
            else if (searchHistoryMenu.shown)
                searchHistoryMenu.close()
            else if (searchTypeMenu.shown)
                searchTypeMenu.close()
        }
    }

    Component.onCompleted: {
        // First statement: everything above is instantiation, everything below
        // is the startup work this mark splits from it. See startup.rs.
        Startup.mark("qml-root-completed")
        ShellState.register(root.token, root)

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
            // One process-wide warm-up, so the first right-click already has
            // the installed apps' verbs instead of waiting on a COM surrogate.
            Workspace.warmShellCommands()
            if (root.config !== null)
                root.startupPath = root.config.startupPath
        }
        root.applyBackdrop()

        // The sidebar shows the bin's count, so the scan has to run before the
        // trash surface is ever opened.
        trashModel.refresh()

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
        Workspace.refreshClipboard()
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
        }
        chrome.setTaskbarProgress("none", 0)
        // The record is built while the tabs still exist: `disposeTabs` below
        // kills their models, and a closed tab in the record would restore an
        // empty folder.
        Session.saveWindow(root.token, JSON.stringify(root.sessionRecord()))
        if (ShellState.count() <= 1)
            Session.markClean()
        ShellState.unregister(root.token)
        root.disposeTabs()
        if (!root.firstWindow)
            Qt.callLater(root.destroy)
    }

    Connections {
        target: Activation

        function onActivated() {
            if (!root.activationReady || ShellState.activationTarget() !== root)
                return
            root.consumePendingActivation(true)
        }
    }

    Connections {
        target: FileChooser

        function onRequested() {
            if (!root.activationReady || ShellState.activationTarget() !== root)
                return
            root.servePortalRequest()
        }

        function onDismissRequested(id) {
            if (root.portalPickerId === "" || root.portalPickerId !== String(id))
                return
            root.portalPickerId = ""
            root.portalPickerAccepted = false
            if (filePickerLayer.shown)
                filePickerLayer.close()
        }
    }

    FolderDialog {
        id: templateFolderDialog
        title: qsTr("选择模板文件夹")

        onAccepted: root.applyTemplatesDirectory(root.localPath(selectedFolder))
    }

    Connections {
        target: root

        function onActivePathChanged() {
            // A path that changed under the editor (a tab switch, a navigate
            // from anywhere else) ends the edit: the text in it belongs to the
            // directory the user was on, not to the one now shown.
            root.pathEditing = false
            root.applyRemotePolicy()
        }

        function onSplitActiveIndexChanged() {
            root.splitPathEditing = false
            root.syncCompareToModels()
            Qt.callLater(function () { root.refreshCompareIfActive(false) })
        }

        function onActiveTabChanged() {
            root.syncCompareToModels()
            Qt.callLater(function () { root.refreshCompareIfActive(false) })
        }

        function onSplitActiveChanged() {
            if (!root.splitActive) {
                root.splitPathEditing = false
                if (CompareBridge.active)
                    CompareBridge.clear()
            } else {
                Qt.callLater(function () { root.refreshCompareIfActive(false) })
            }
        }

        function onTrashActiveChanged() {
            root.pathEditing = false
            if (root.trashActive) {
                root.terminalActive = false
                trashView.takeFocus()
            }
        }
    }
}
