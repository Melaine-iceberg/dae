pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// One browsing session: a path, the streamed model behind it, and the
// selection that belongs to *this* tab rather than to the window. A tab that
// moves to another window keeps its selection because the object moves with
// it, the same way its rows do.
QtObject {
    id: tab

    /// What this tab is showing. A folder tab owns `listing`; the trash,
    /// overview and settings surfaces reuse the same tab so the tab strip
    /// keeps one stable identity while the body swaps.
    final property string surface: "folder"
    /// Pinned tabs survive "close others" and "close left/right", and the strip
    /// marks them with a signal dot. The flag is part of the session record.
    final property bool pinned: false
    final property string lockedRoot: ""
    final readonly property bool locked: lockedRoot !== ""
    final readonly property bool folder: surface === "folder"
    final readonly property bool trash: surface === "trash"
    final readonly property bool overview: surface === "overview"
    final readonly property bool settings: surface === "settings"
    final property string title: {
        if (surface === "trash")
            return qsTr("回收站")
        if (surface === "overview")
            return qsTr("概览")
        if (surface === "settings")
            return qsTr("设置")
        return listing.path !== "" ? listing.path : qsTr("新标签页")
    }
    final property DirectoryListModel listing: DirectoryListModel {}
    final property SearchModel nameSearch: SearchModel {}
    final property ContentSearchModel contentSearch: ContentSearchModel {}
    /// (The terminal session no longer lives here: the terminal panel owns
    /// its sessions, and a tab only names the folder a new one starts in.
    /// See docs/terminal-redesign.md §3.)


    /// The path the last plain or Ctrl click landed on, so Shift extends from
    /// it. The selection itself lives in the listing model — one role a
    /// delegate reads, instead of a map every visible row has to look up — so
    /// this is the only piece of it the tab still owns.
    final property string selectionAnchor: ""

    /// path -> { y, current } for the listing viewport. Kept on the tab so a
    /// refresh — auto or F5 — and a return to a directory restore the position
    /// the model reset would otherwise drop. Replaced wholesale so the read
    /// sees one consistent map: the view reads it in a function call, not in a
    /// binding.
    final property var scrollState: ({})

    // ── Navigation history ──────────────────────────────────────────────────
    //
    // Two stacks of `{ path, selected, anchor }`, oldest first, the newest move
    // last. On the tab and not on the window, because the tab is the browsing
    // session: tearing one off into its own window has to keep its back button
    // working. The cap is a memory guard, not a feature — a file manager with
    // 64 steps back is already past what anyone walks.
    final property var backStack: []
    final property var forwardStack: []
    final readonly property int historyLimit: 64
    final readonly property bool canGoBack: backStack.length > 0
    final readonly property bool canGoForward: forwardStack.length > 0

    function historyEntry(): var {
        // One compact string of relative row keys, not an array of full paths:
        // a large selection used to keep a JS string object per row in every
        // back/forward stack entry.
        return {
            path: listing.path,
            selection: listing.selectionSnapshot(),
            anchor: selectionAnchor
        }
    }

    function pushHistory(stack: var, entry: var): var {
        const next = stack.slice()
        next.push(entry)
        while (next.length > historyLimit)
            next.shift()
        return next
    }

    /// The one place that puts a folder on screen. `keepSelection` is how a
    /// history move restores what was selected there rather than arriving with
    /// an empty selection the way a fresh navigation does.
    function goLockedRoot(): void {
        if (lockedRoot !== "")
            loadFolder(lockedRoot, false)
    }

    function toggleLock(): void {
        if (locked)
            lockedRoot = ""
        else if (folder && listing.path !== "")
            lockedRoot = listing.path
    }

    function loadFolder(path: string, keepSelection: bool): void {
        surface = "folder"
        cancelSearch()
        listing.load(path)
        if (!keepSelection)
            listing.clearSelection()
    }

    function loadHistoryEntry(entry: var): void {
        loadFolder(entry.path, true)
        selectionAnchor = entry.anchor ? entry.anchor : ""
        // The entry was captured in another visit, so the rows in it may have
        // been renamed or deleted since. The model flags the rows that are
        // still there and holds the rest until they stream in, so restoring a
        // folder larger than one batch keeps its selection too.
        listing.restoreSelectionSnapshot(entry.selection ? entry.selection : "")
    }

    function navigate(path: string): void {
        if (!path || path.length === 0)
            return
        // Only a step away from a folder is worth remembering. Arriving here
        // from the recycle bin or the overview would otherwise push a
        // `listing.path` that no longer describes what the user was looking at.
        if (surface === "folder" && listing.path !== "" && listing.path !== path)
            backStack = pushHistory(backStack, historyEntry())
        // A new branch invalidates the forward one, exactly as in a browser.
        forwardStack = []
        loadFolder(path, false)
    }

    function goBack(): void {
        if (backStack.length === 0)
            return
        const target = backStack[backStack.length - 1]
        backStack = backStack.slice(0, backStack.length - 1)
        forwardStack = pushHistory(forwardStack, historyEntry())
        loadHistoryEntry(target)
    }

    function goForward(): void {
        if (forwardStack.length === 0)
            return
        const target = forwardStack[forwardStack.length - 1]
        forwardStack = forwardStack.slice(0, forwardStack.length - 1)
        backStack = pushHistory(backStack, historyEntry())
        loadHistoryEntry(target)
    }

    /// Shows the system recycle bin in this tab. The window owns the model and
    /// refreshes it when the surface becomes active.
    function openTrash(): void {
        cancelSearch()
        listing.clearSelection()
        surface = "trash"
    }

    /// Shows the landing page. Its data lives in the window's OverviewModel.
    function openOverview(): void {
        cancelSearch()
        listing.clearSelection()
        surface = "overview"
    }

    /// Shows the settings page. Like the overview it owns no listing of its
    /// own; the window hosts one `SettingsPanel` for whichever tab shows it.
    function openSettings(): void {
        cancelSearch()
        listing.clearSelection()
        surface = "settings"
    }

    function cancelSearch(): void {
        nameSearch.cancel()
        contentSearch.cancel()
    }

    function dispose(): void {
        cancelSearch()
        listing.dispose()
        nameSearch.dispose()
        contentSearch.dispose()
    }
}
