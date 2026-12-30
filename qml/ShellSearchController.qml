pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// Search lifecycle, mode/type/history/saved searches, tag search, and content search extracted from `ShellWindow.qml`.
QtObject {
    id: searchController

    property ShellWindow shell: null
    property ShellDialogs dialogs: null
    property ShellInspector inspector: null
    property ShellToolbar pathBar: null
    property SearchFilterBar searchFilterBar: null
    property Timer searchTimer: null
    property Menu tagsMenu: null
    property Toast toast: null

    function resetSearchState(): void {
        searchController.searchTimer.stop()
        for (let index = 0; index < searchController.shell.tabs.length; index += 1) {
            if (searchController.shell.tabs[index])
                searchController.shell.tabs[index].cancelSearch()
        }
        searchController.shell.searchQuery = ""
        searchController.shell.searchRegex = false
        searchController.shell.searchCase = false
        searchController.shell.searchWholeWord = false
        searchController.shell.searchGlobBarOpen = false
        searchController.shell.searchReplaceBarOpen = false
        searchController.shell.searchFilter = ""
        searchController.shell.searchIncludeGlob = ""
        searchController.shell.searchExcludeGlob = ""
        searchController.shell.searchType = "all"
        searchController.shell.setSearchText("")
    }

    function openSearch(): void {
        if (!searchController.shell.folderActive)
            return
        // One frame, one mode: entering search takes the locator out of the
        // path editor.
        searchController.shell.pathEditing = false
        searchController.shell.searchOpen = true
        // The field is only focusable once the mode has been laid out;
        // focusing a hidden item silently does nothing.
        Qt.callLater(searchController.shell.focusSearchField)
    }

    /// Escape, or the icon again: drop the query *and* the field, because
    /// leaving a live query with no field would strand the results on screen.
    function closeSearch(): void {
        if (searchController.shell.searchQuery !== "")
            searchController.shell.acceptSearchText("")
        searchController.shell.searchOpen = false
        searchController.shell.focusActiveSurface()
    }

    /// The search field lives in the locator now, so the shell reaches it
    /// directly instead of through the toolbar model (proposal §7.2).
    function setSearchText(value: string): void {
        searchController.pathBar.locator.setSearchText(value)
    }

    function focusSearchField(): void {
        searchController.pathBar.locator.focusSearch()
    }

    function acceptSearchText(value: string): void {
        searchController.shell.searchQuery = value
        searchController.shell.scheduleSearch()
    }

    function scheduleSearch(): void {
        if (searchController.shell.searchActive)
            searchController.searchTimer.restart()
        else
            searchController.shell.runSearch()
    }

    /// The field's trailing chip is the one entry point now (§A3): the field
    /// types and the filter row narrows, so a mode cannot be switched by two
    /// different controls that disagree about which one is lit.
    function setSearchMode(mode: string): void {
        if (mode === "content" && searchController.shell.remoteLocation) {
            searchController.toast.show(qsTranslate("ShellWindow", "内容搜索只支持本地目录"), false)
            return
        }
        if (searchController.shell.searchMode === mode)
            return
        searchController.shell.searchMode = mode
        if (searchController.shell.searchActive)
            searchController.searchTimer.restart()
    }

    function setSearchType(id: string): void {
        if (searchController.shell.searchType === id && searchController.shell.searchFilter === searchController.searchFilterBar.typeGlob(id))
            return
        searchController.shell.searchType = id
        searchController.shell.searchFilter = searchController.searchFilterBar.typeGlob(id)
        if (searchController.shell.searchActive)
            searchController.searchTimer.restart()
    }

    function searchTypeMenuItems(): var {
        const options = searchController.searchFilterBar.typeOptions
        const items = []
        for (let index = 0; index < options.length; index += 1)
            items.push({ id: options[index].id,
                         glyph: options[index].glyph,
                         label: options[index].label,
                         checked: searchController.shell.searchType === options[index].id })
        return items
    }

    function searchHistoryItems(): var {
        const entries = searchController.shell.searchHistoryEntries
        const items = []
        for (let index = 0; index < entries.length; index += 1)
            items.push({ id: "history:" + index, label: entries[index], glyph: "search" })
        if (items.length === 0)
            items.push({ id: "history:none", label: qsTranslate("ShellWindow", "尚无搜索历史"), enabled: false })
        items.push({ separator: true })
        items.push({ id: "history:clear", label: qsTranslate("ShellWindow", "清除历史"), danger: true })
        return items
    }

    function runHistoryEntry(id: string): void {
        const value = id.substring("history:".length)
        if (value === "clear") {
            ExplorerPrefs.clearSearchHistory()
            return
        }
        if (value === "none")
            return
        const index = parseInt(value, 10)
        const entries = searchController.shell.searchHistoryEntries
        if (isNaN(index) || index < 0 || index >= entries.length)
            return
        searchController.shell.openSearch()
        searchController.shell.searchMode = "name"
        searchController.shell.setSearchText(entries[index])
        searchController.shell.acceptSearchText(entries[index])
    }

    /// A tag is a fact about the disk, not about the open folder, so its
    /// search runs over every local volume with the tag filter already typed.
    function searchTag(name: string): void {
        if (searchController.shell.remoteLocation)
            return
        if (!searchController.shell.folderActive) {
            // The overview has no listing to search in; open the folder the
            // tab came from first, then run the tag search there.
            searchController.shell.navigate(searchController.shell.activePath)
        }
        const query = "tag:" + name
        searchController.shell.openSearch()
        searchController.shell.searchMode = "name"
        searchController.shell.searchScope = "all"
        searchController.shell.setSearchText(query)
        searchController.shell.acceptSearchText(query)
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
            items.push({ id: "tag:none", label: qsTranslate("ShellWindow", "尚无标签"), enabled: false })
        searchController.tagsMenu.actions = items
        const point = anchor.mapToItem(null, 0, 0)
        searchController.tagsMenu.openAbove(point.x, point.y)
    }

    /// The filter row's "保存" chip. The name comes from the shell's one-line
    /// prompt; the query and its settings are read from the live bar, so what
    /// is stored is what produced the results on screen.
    function requestSaveSearch(): void {
        const query = searchController.shell.searchQuery.trim()
        if (query.length === 0 || searchController.shell.modalOpen)
            return
        searchController.shell.promptMode = "saveSearch"
        const suggestion = query.length > 40 ? query.substring(0, 40) : query
        searchController.dialogs.openNamePrompt(qsTranslate("ShellWindow", "保存搜索"), suggestion, qsTranslate("ShellWindow", "名称"))
    }

    /// Re-runs a stored search. The mode, scope, type and the listing's own
    /// kind/date/size buckets are all part of the query, so every one of them
    /// is restored before the text is accepted: the results must not come from
    /// a half-restored bar.
    function applySavedSearch(id: string): void {
        if (searchController.shell.modalOpen)
            return
        if (searchController.shell.remoteLocation) {
            searchController.toast.show(qsTranslate("ShellWindow", "保存的搜索只支持本地目录"), false)
            return
        }
        let entry = null
        for (let index = 0; index < searchController.shell.savedSearches.length; index += 1) {
            if (searchController.shell.savedSearches[index].id === id) {
                entry = searchController.shell.savedSearches[index]
                break
            }
        }
        if (entry === null || !entry.query)
            return
        if (!searchController.shell.folderActive)
            searchController.shell.navigate(searchController.shell.activePath)
        searchController.shell.openSearch()
        searchController.shell.searchMode = entry.mode === "content" ? "content" : "name"
        searchController.shell.searchScope = entry.scope ? entry.scope : "subfolders"
        // A saved search from before the redesign spells the recursive scope
        // `current`; the chip that owns it is 子文件夹 now.
        if (searchController.shell.searchScope === "current")
            searchController.shell.searchScope = "subfolders"
        if (searchController.shell.searchScope === "volumes")
            searchController.shell.searchScope = "all"
        searchController.shell.searchType = entry.typeId ? entry.typeId : "all"
        searchController.shell.searchFilter = entry.filter ? entry.filter : ""
        searchController.shell.searchRegex = entry.regex === true
        searchController.shell.searchCase = entry.caseSensitive === true
        ExplorerPrefs.setString("kindFilter", entry.kind ? entry.kind : "all")
        ExplorerPrefs.setString("modifiedFilter", entry.modified ? entry.modified : "any")
        ExplorerPrefs.setString("sizeFilter", entry.size ? entry.size : "any")
        searchController.shell.setSearchText(entry.query)
        searchController.shell.acceptSearchText(entry.query)
    }

    /// The palette's "search inside files" fallback: the same field and the
    /// same bar, only the mode and the query arrive already filled in, so the
    /// user lands where the query is running instead of in a second search UI.
    function startContentSearch(value: string): void {
        if (!searchController.shell.folderActive || searchController.shell.remoteLocation || value.length === 0)
            return
        searchController.shell.openSearch()
        searchController.shell.searchMode = "content"
        searchController.shell.setSearchText(value)
        searchController.shell.acceptSearchText(value)
    }

    function runSearch(): void {
        const tab = searchController.shell.activeTab
        if (tab === null)
            return
        const query = searchController.shell.searchQuery.trim()
        tab.nameSearch.cancel()
        tab.contentSearch.cancel()
        // Content search walks the local disk; name search supports local,
        // archive, and remote VFS roots.
        if (query === "")
            return
        tab.listing.clearSelection()
        searchController.inspector.showPaths([])
        if (searchController.shell.searchMode === "content") {
            if (searchController.shell.remoteLocation)
                return
            const combinedInclude = [searchController.shell.searchFilter, searchController.shell.searchIncludeGlob]
                .filter(function (part) { return part && part.trim() !== "" })
                .join(", ")
            tab.contentSearch.search(tab.listing.path, query, searchController.shell.searchRegex,
                                    searchController.shell.searchCase, searchController.shell.searchWholeWord,
                                    combinedInclude, searchController.shell.searchExcludeGlob)
        } else {
            const effectiveScope = searchController.shell.remoteLocation
                && (searchController.shell.searchScope === "all" || searchController.shell.searchScope === "volumes")
                ? "subfolders" : searchController.shell.searchScope
            tab.nameSearch.search(tab.listing.path, query, effectiveScope,
                                  searchController.shell.searchKind, searchController.shell.searchModified,
                                  searchController.shell.searchSize)
            if (!searchController.shell.remoteLocation)
                ExplorerPrefs.rememberSearch(query)
        }
    }
}
