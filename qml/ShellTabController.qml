pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import "Shell.js" as ShellState

// Tab lifecycle, tear-off/drag-drop, session/workspace persistence, and split/compare orchestration extracted from `ShellWindow.qml`.
QtObject {
    id: tabController

    property ShellWindow shell: null
    property FileList fileList: null
    property ShellInspector inspector: null
    property OverviewModel overviewModelInstance: null
    property var overviewView: null
    property var settingsView: null
    property Component tabComponent: null
    property Toast toast: null
    property TopBar topBar: null
    property TrashModel trashModel: null
    property var trashView: null

    // Loaded by URL rather than declared as a `TearOffWindow {}` component:
    // that type wraps this file, and a static reference both ways is a cycle
    // the QML engine refuses at load time. PreferSynchronous keeps the
    // `createObject` below returning a live window, which is what makes the
    // "close the source only after the new window exists" ordering work.
    function createWindow(properties: var): var {
        const created = ShellState.createWindowObject(properties)
        if (created !== null)
            return created
        const component = Qt.createComponent("qrc:/qt/qml/dae/qml/TearOffWindow.qml",
                                             Component.PreferSynchronous)
        if (component === null || component.status !== Component.Ready) {
            console.warn("dae: could not create a tab window: "
                         + (component ? component.errorString() : "no component"))
            return null
        }
        return component.createObject(null, properties)
    }

    function createTab(path: string): Tab {
        const raw = ShellState.createTabObject()
        const tab = (raw !== null ? raw : tabController.tabComponent.createObject(null)) as Tab
        if (tab === null)
            return null
        if (path && path.length > 0)
            tab.navigate(path)
        return tab
    }

    function insertTab(tab: Tab): void {
        const next = tabController.shell.tabs.slice()
        const at = Math.max(0, Math.min(tabController.shell.activeIndex + 1, next.length))
        next.splice(at, 0, tab)
        tabController.shell.tabs = next
        tabController.shell.activeIndex = at
        tabController.shell.applyRemotePolicy()
        tabController.shell.focusActiveSurface()
    }

    function addTab(path: var): void {
        const tab = createTab(path !== undefined ? path : tabController.shell.activePath)
        if (tab !== null)
            tabController.shell.insertTab(tab)
    }

    /// §10.2's new tab: it lands on the folder the window is showing, not on
    /// the start page. A surface tab (overview or recycle bin) still knows its
    /// directory, so the new tab is a folder tab there too; only a window that
    /// has never shown a folder falls back to the home directory.
    function addTabHere(): void {
        const target = ExplorerPrefs.newTabTarget
        if (target === "overview") {
            const tab = createTab("")
            if (tab !== null) {
                tab.openOverview()
                tabController.overviewModelInstance.refresh()
                tabController.shell.insertTab(tab)
                Qt.callLater(tabController.overviewView.takeFocus)
            }
            return
        }
        if (target === "home") {
            tabController.shell.addTab(Workspace.homeDirectory)
            return
        }
        let path = tabController.shell.activeTab !== null ? tabController.shell.activeTab.listing.path : ""
        if (path === "")
            path = Workspace.homeDirectory
        tabController.shell.addTab(path)
    }

    function addSurfaceTab(kind: string): void {
        const tab = createTab("")
        if (tab === null)
            return
        if (kind === "overview")
            tab.openOverview()
        else if (kind === "trash")
            tab.openTrash()
        tabController.shell.insertTab(tab)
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
            back.push(tabController.shell.historyEntryFor(storedBack[index]))
        tab.backStack = back
        const forward = []
        const storedForward = state.forward ? state.forward : []
        for (let index = 0; index < storedForward.length; index += 1)
            forward.push(tabController.shell.historyEntryFor(storedForward[index]))
        tab.forwardStack = forward
    }

    function rememberClosed(tab: var): void {
        if (tab === null)
            return
        const entry = tabController.shell.tabState(tab)
        if (entry === null)
            return
        const next = tabController.shell.closedTabs.slice()
        next.push(entry)
        while (next.length > tabController.shell.closedTabLimit)
            next.shift()
        tabController.shell.closedTabs = next
    }

    function reopenClosedTab(): void {
        if (tabController.shell.closedTabs.length === 0)
            return
        const entry = tabController.shell.closedTabs[tabController.shell.closedTabs.length - 1]
        tabController.shell.closedTabs = tabController.shell.closedTabs.slice(0, tabController.shell.closedTabs.length - 1)
        const tab = tabController.shell.createTab("")
        if (tab === null)
            return
        tabController.shell.restoreTabState(tab, entry)
        tabController.shell.insertTab(tab)
    }

    function duplicateTab(index: int): void {
        if (index < 0 || index >= tabController.shell.tabs.length)
            return
        const tab = tabController.shell.createTab("")
        if (tab === null)
            return
        tabController.shell.restoreTabState(tab, tabController.shell.tabState(tabController.shell.tabs[index]))
        const next = tabController.shell.tabs.slice()
        next.splice(index + 1, 0, tab)
        tabController.shell.tabs = next
        tabController.shell.activeIndex = index + 1
    }

    function toggleTabPin(index: int): void {
        if (index < 0 || index >= tabController.shell.tabs.length)
            return
        tabController.shell.tabs[index].pinned = !tabController.shell.tabs[index].pinned
    }

    function toggleTabLock(index: int): void {
        if (index < 0 || index >= tabController.shell.tabs.length)
            return
        const tab = tabController.shell.tabs[index]
        if (tab === null || (!tab.locked && !tab.folder))
            return
        tab.toggleLock()
        tabController.toast.show(tab.locked
            ? qsTranslate("ShellWindow", "已锁定标签页根目录：%1").arg(tabController.shell.displayNameOfPath(tab.lockedRoot))
            : qsTranslate("ShellWindow", "已解除标签页根目录锁定"), false)
    }

    /// Closes every tab except `index` and the pinned ones.
    function closeOtherTabs(index: int): void {
        if (index < 0 || index >= tabController.shell.tabs.length)
            return
        const target = tabController.shell.tabs[index]
        const kept = []
        for (let cursor = 0; cursor < tabController.shell.tabs.length; cursor += 1) {
            const tab = tabController.shell.tabs[cursor]
            if (cursor === index || tab.pinned) {
                kept.push(tab)
                continue
            }
            tabController.shell.rememberClosed(tab)
            tab.dispose()
        }
        tabController.shell.tabs = kept
        tabController.shell.activeIndex = Math.max(0, kept.indexOf(target))
    }

    /// `direction` is -1 for the tabs to the left of `index`, +1 for the right.
    function closeTabsBeside(index: int, direction: int): void {
        if (index < 0 || index >= tabController.shell.tabs.length)
            return
        const target = tabController.shell.tabs[index]
        const kept = []
        for (let cursor = 0; cursor < tabController.shell.tabs.length; cursor += 1) {
            const tab = tabController.shell.tabs[cursor]
            const beyond = direction < 0 ? cursor < index : cursor > index
            if (!beyond || tab.pinned) {
                kept.push(tab)
                continue
            }
            tabController.shell.rememberClosed(tab)
            tab.dispose()
        }
        tabController.shell.tabs = kept
        tabController.shell.activeIndex = Math.max(0, kept.indexOf(target))
    }

    function showTabSwitcherMenu(x: real, y: real): void {
        const entries = []
        for (let i = 0; i < tabController.shell.tabs.length; i += 1) {
            const tab = tabController.shell.tabs[i]
            if (!tab)
                continue
            entries.push({
                id: "tabSwitch:" + i,
                glyph: i === tabController.shell.activeIndex ? "check" : "folder",
                label: tab.title,
                checked: i === tabController.shell.activeIndex
            })
        }
        if (entries.length > 0)
            entries.push({ separator: true })
        entries.push({
            id: "tabNew",
            glyph: "plus",
            label: qsTranslate("ShellWindow", "新建标签页"),
            shortcut: tabController.shell.chord("Mod+T")
        })
        if (tabController.shell.closedTabs.length > 0) {
            entries.push({
                id: "tabReopen",
                glyph: "undo",
                label: qsTranslate("ShellWindow", "重新打开关闭的标签页"),
                shortcut: tabController.shell.chord("Mod+Shift+T")
            })
        }
        const point = tabController.topBar.mapToItem(null, x, y)
        tabController.shell.openSharedMenuAt("context", point.x, point.y, entries, [], false)
    }

    function showTabMenu(index: int, x: real, y: real): void {
        if (index < 0 || index >= tabController.shell.tabs.length)
            return
        tabController.shell.tabMenuIndex = index
        const tab = tabController.shell.tabs[index]
        const point = tabController.topBar.mapToItem(null, x, y)
        const items = [
            { id: "tabDuplicate", glyph: "copy", label: qsTranslate("ShellWindow", "复制标签页") },
            { id: "tabPin", glyph: "star",
              label: tab.pinned ? qsTranslate("ShellWindow", "取消固定") : qsTranslate("ShellWindow", "固定标签页") },
            { id: "tabLockRoot", glyph: tab.locked ? "check" : "branch",
              label: tab.locked ? qsTranslate("ShellWindow", "解除根目录锁定") : qsTranslate("ShellWindow", "锁定根目录"),
              enabled: tab.locked || tab.folder }
        ]
        if (tab.locked && tab.listing.path !== tab.lockedRoot)
            items.push({ id: "tabGoLockedRoot", glyph: "arrowUp", label: qsTranslate("ShellWindow", "回到锁定根目录") })
        items.push(
            { separator: true },
            { id: "tabClose", glyph: "close", label: qsTranslate("ShellWindow", "关闭标签页") },
            { id: "tabCloseOthers", glyph: "close", label: qsTranslate("ShellWindow", "关闭其他标签页"),
              enabled: tabController.shell.tabs.length > 1 },
            { id: "tabCloseLeft", glyph: "chevronLeft", label: qsTranslate("ShellWindow", "关闭左侧标签页"),
              enabled: index > 0 },
            { id: "tabCloseRight", glyph: "chevronRight", label: qsTranslate("ShellWindow", "关闭右侧标签页"),
              enabled: index < tabController.shell.tabs.length - 1 },
            { separator: true },
            { id: "tabReopen", glyph: "undo", label: qsTranslate("ShellWindow", "重新打开关闭的标签页"),
              shortcut: tabController.shell.chord("Mod+Shift+T"),
              enabled: tabController.shell.closedTabs.length > 0 }
        )
        tabController.shell.openSharedMenuAt("context", point.x, point.y, items, [], false)
    }

    function showTabStripMenu(x: real, y: real): void {
        const point = tabController.topBar.mapToItem(null, x, y)
        const items = [
            { id: "tabNew", glyph: "plus", label: qsTranslate("ShellWindow", "新建标签页"),
              shortcut: tabController.shell.chord("Mod+T") },
            { id: "tabReopen", glyph: "undo", label: qsTranslate("ShellWindow", "重新打开关闭的标签页"),
              shortcut: tabController.shell.chord("Mod+Shift+T"),
              enabled: tabController.shell.closedTabs.length > 0 }
        ]
        if (tabController.shell.isLinux) {
            items.push(
                { separator: true },
                { id: "toggleSystemTitlebar",
                  label: qsTranslate("ShellWindow", "使用系统标题栏和边框"),
                  checked: Appearance.systemTitlebar }
            )
        }
        tabController.shell.openSharedMenuAt("context", point.x, point.y, items, [], false)
    }

    /// The window's session record, written when it closes.
    function sessionRecord(): var {
        const tabs = []
        for (let index = 0; index < tabController.shell.tabs.length; index += 1)
            tabs.push(tabController.shell.tabState(tabController.shell.tabs[index]))
        return {
            "token": tabController.shell.token,
            "x": tabController.shell.x,
            "y": tabController.shell.y,
            "width": tabController.shell.width,
            "height": tabController.shell.height,
            "activeIndex": tabController.shell.activeIndex,
            "splitEnabled": ExplorerPrefs.splitEnabled,
            "tabs": tabs
        }
    }

    /// Rebuilds the previous run's windows. Runs in the first window only, and
    /// consumes the document so a second window cannot restore it again.
    function restoreSessionWindows(): bool {
        if (!ExplorerPrefs.restoreSession) {
            Session.clear()
            return false
        }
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
                const tab = tabController.shell.createTab("")
                if (tab === null)
                    continue
                tabController.shell.restoreTabState(tab, record.tabs[cursor])
                tabs.push(tab)
            }
            if (tabs.length === 0)
                continue

            const active = Math.max(0, Math.min(record.activeIndex, tabs.length - 1))
            if (!restoredMain) {
                // The record's token belonged to the previous run; this
                // window (or the one `createWindow` mints below) saves under a
                // fresh one, so the old record would linger as a duplicate.
                if (record.token && record.token !== tabController.shell.token)
                    Session.removeWindow(record.token)
                tabController.shell.tabs = tabs
                tabController.shell.activeIndex = active
                ExplorerPrefs.setBool("splitEnabled", record.splitEnabled === true)
                if (record.width >= 480) {
                    tabController.shell.width = record.width
                    tabController.shell.height = record.height
                    // Wayland may ignore the position; the size still applies.
                    tabController.shell.x = record.x
                    tabController.shell.y = record.y
                }
                restoredMain = true
                continue
            }

            if (record.token)
                Session.removeWindow(record.token)
            const sibling = tabController.shell.createWindow({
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
                    tabController.toast.show(qsTranslate("ShellWindow", "上次会话未正常退出，已恢复窗口与标签页"), false)
                })
        }
        return restoredMain
    }

    function closeTab(index: int): void {
        if (index < 0 || index >= tabController.shell.tabs.length)
            return
        const closing = tabController.shell.tabs[index]
        tabController.shell.rememberClosed(closing)
        const next = tabController.shell.tabs.slice()
        next.splice(index, 1)
        if (next.length === 0) {
            if (closing)
                closing.dispose()
            tabController.shell.tabs = next
            tabController.shell.close()
            return
        }
        tabController.shell.tabs = next
        if (tabController.shell.activeIndex > index)
            tabController.shell.activeIndex -= 1
        else if (tabController.shell.activeIndex === index)
            tabController.shell.activeIndex = Math.min(index, next.length - 1)
        if (closing)
            closing.dispose()
    }

    function moveTab(from: int, to: int): void {
        if (from === to || from < 0 || from >= tabController.shell.tabs.length || to < 0 || to >= tabController.shell.tabs.length)
            return
        const next = tabController.shell.tabs.slice()
        const tab = next.splice(from, 1)[0]
        next.splice(to, 0, tab)
        tabController.shell.tabs = next
        if (tabController.shell.activeIndex === from)
            tabController.shell.activeIndex = to
        else if (from < tabController.shell.activeIndex && to >= tabController.shell.activeIndex)
            tabController.shell.activeIndex -= 1
        else if (from > tabController.shell.activeIndex && to <= tabController.shell.activeIndex)
            tabController.shell.activeIndex += 1
    }

    /// A tab's chip label: the directory name, with its parent in front when
    /// the pane shows the same name twice (§7.3.1). The second pane's strip
    /// uses it, because it cannot reach the primary strip's helper.
    function tabLabelOf(tab: Tab): string {
        if (tab === null || tab === undefined)
            return ""
        const text = String(tab.title || "")
        const trimmed = text.replace(/[\\/]+$/, "")
        const cut = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf("\\"))
        const name = cut < 0 ? trimmed : trimmed.substring(cut + 1)
        if (name === "")
            return text
        for (let index = 0; index < tabController.shell.splitTabs.length; index += 1) {
            const other = tabController.shell.splitTabs[index]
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
        if (tabController.shell.tabs.length < 2)
            return
        tabController.shell.activeIndex = (tabController.shell.activeIndex + delta + tabController.shell.tabs.length) % tabController.shell.tabs.length
    }

    /// Receives a tab from another window's drag. `localX` is in this window's
    /// logical coordinates; `slot` is the insertion point the strip previewed,
    /// or -1 when the drop landed off the strip.
    function adoptTab(tab: Tab, localX: real, slot: var): void {
        if (!tab)
            return
        tabController.topBar.clearDrop()
        const next = tabController.shell.tabs.slice()
        let at = (typeof slot === "number" && slot >= 0)
            ? slot : tabController.topBar.indexAt(localX)
        if (at < 0 || at > next.length)
            at = next.length
        next.splice(at, 0, tab)
        tabController.shell.tabs = next
        tabController.shell.activeIndex = at
        tabController.shell.requestActivate()
        if (Shell.focusWindow(tabController.shell.token)) {}
    }

    /// Creates the gate-4 window and moves this tab into it. The source window
    /// closes only after the new one exists, so quitting on the last window
    /// closed cannot race the tear-off.
    function detachTab(index: int, globalX: real, globalY: real): void {
        if (tabController.shell.tabs.length <= 1 || index < 0 || index >= tabController.shell.tabs.length)
            return
        const tab = tabController.shell.tabs[index]
        const next = tabController.shell.tabs.slice()
        next.splice(index, 1)
        const sourceEmpty = next.length === 0
        tabController.shell.tabs = next
        if (!sourceEmpty)
            tabController.shell.activeIndex = Math.min(index, next.length - 1)

        const props = {
            "token": Shell.newToken(),
            "firstWindow": false,
            "initialTabs": [tab],
            "initialActive": 0,
            "width": tabController.shell.width,
            "height": tabController.shell.height
        }
        if (!Shell.isWayland()) {
            props["x"] = Math.round(globalX - 90)
            props["y"] = Math.round(globalY - 18)
        }
        const window = tabController.shell.createWindow(props)
        if (window === null) {
            const restored = tabController.shell.tabs.slice()
            restored.splice(index, 0, tab)
            tabController.shell.tabs = restored
            tabController.shell.activeIndex = index
            return
        }
        if (sourceEmpty)
            tabController.shell.close()
    }

    function dropTabOnWindow(index: int, token: string, targetLocalX: real, slot: var): void {
        if (index < 0 || index >= tabController.shell.tabs.length)
            return
        const target = ShellState.windowFor(token)
        if (target === null || target === tabController.shell || target.closingDisposed !== false) {
            if (tabController.shell.tabs.length > 1)
                tabController.shell.detachTab(index, Shell.cursorLogicalX(), Shell.cursorLogicalY())
            return
        }
        const tab = tabController.shell.tabs[index]
        const next = tabController.shell.tabs.slice()
        next.splice(index, 1)
        const sourceEmpty = next.length === 0
        if (sourceEmpty) {
            tabController.shell.tabs = []
            try {
                target.adoptTab(tab, targetLocalX,
                                typeof slot === "number" ? slot : -1)
            } finally {
                tabController.shell.hide()
                tabController.shell.close()
            }
            return
        }
        tabController.shell.tabs = next
        tabController.shell.activeIndex = Math.min(index, next.length - 1)
        target.adoptTab(tab, targetLocalX,
                        typeof slot === "number" ? slot : -1)
    }

    function newWindowAt(path: string): var {
        return tabController.shell.createWindow({
            "token": Shell.newToken(),
            "firstWindow": false,
            "startupPath": path || tabController.shell.activePath,
            "x": Math.round(tabController.shell.x + 32),
            "y": Math.round(tabController.shell.y + 32),
            "width": tabController.shell.width,
            "height": tabController.shell.height
        })
    }

    function syncOppositePane(prevPath: string, nextPath: string, targetTab: var): void {
        if (!ExplorerPrefs.syncBrowsing || tabController.shell.syncNavigating
                || !tabController.shell.splitActive || targetTab === null
                || prevPath === "" || nextPath === "" || prevPath === nextPath)
            return
        const targetPath = targetTab.listing.path
        if (targetPath === "")
            return
        let synced = ""
        if (nextPath === tabController.shell.parentOf(prevPath))
            synced = Workspace.resolveSyncPath(targetPath, "", true)
        else if (tabController.shell.parentOf(nextPath) === prevPath)
            synced = Workspace.resolveSyncPath(targetPath, tabController.shell.displayNameOfPath(nextPath), false)
        if (synced === "" || synced === targetPath)
            return
        tabController.shell.syncNavigating = true
        try {
            if (targetTab === tabController.shell.splitTab)
                tabController.shell.navigateSplit(synced)
            else if (targetTab === tabController.shell.activeTab)
                tabController.shell.navigate(synced)
        } finally {
            tabController.shell.syncNavigating = false
        }
    }

    function syncCompareToModels(): void {
        if (tabController.shell.activeTab !== null && tabController.shell.activeTab.listing !== null) {
            tabController.shell.activeTab.listing.setCompareState(
                CompareBridge.active,
                CompareBridge.diffOnly,
                CompareBridge.leftStatusesJson
            )
        }
        if (tabController.shell.splitTab !== null && tabController.shell.splitTab.listing !== null) {
            tabController.shell.splitTab.listing.setCompareState(
                CompareBridge.active,
                CompareBridge.diffOnly,
                CompareBridge.rightStatusesJson
            )
        }
    }

    function refreshCompareIfActive(force: bool): void {
        if (!CompareBridge.active)
            return
        if (!tabController.shell.splitActive || tabController.shell.activeTab === null || tabController.shell.splitTab === null) {
            CompareBridge.clear()
            return
        }
        const leftPath = tabController.shell.activePath
        const rightPath = tabController.shell.splitTab.listing.path
        if (leftPath === "" || rightPath === "") {
            CompareBridge.clear()
            return
        }
        if (force || leftPath !== CompareBridge.leftRoot || rightPath !== CompareBridge.rightRoot)
            CompareBridge.compare(leftPath, rightPath, CompareBridge.checkHashes)
        else
            tabController.shell.syncCompareToModels()
    }

    function toggleCompareDirectories(): void {
        if (!tabController.shell.splitActive || tabController.shell.activeTab === null || tabController.shell.splitTab === null) {
            tabController.toast.show(qsTranslate("ShellWindow", "请先开启分屏以对比左右目录"), false)
            return
        }
        if (CompareBridge.active) {
            CompareBridge.clear()
            return
        }
        if (tabController.shell.activePath === "" || tabController.shell.splitTab.listing.path === "")
            return
        CompareBridge.compare(tabController.shell.activePath, tabController.shell.splitTab.listing.path, CompareBridge.checkHashes)
    }

    function swapSplitPanes(): void {
        if (!tabController.shell.splitActive || tabController.shell.activeTab === null || tabController.shell.splitTab === null)
            return
        const leftPath = tabController.shell.activePath
        const rightPath = tabController.shell.splitTab.listing.path
        if (leftPath === "" || rightPath === "" || leftPath === rightPath)
            return
        const prevSync = tabController.shell.syncNavigating
        tabController.shell.syncNavigating = true
        try {
            tabController.shell.activeTab.navigate(rightPath)
            tabController.shell.splitTab.navigate(leftPath)
        } finally {
            tabController.shell.syncNavigating = prevSync
        }
        tabController.shell.applyRemotePolicy()
        tabController.shell.refreshCompareIfActive(false)
    }

    /// The split pane keeps its own trail: navigating it never moves the
    /// primary tab, unless synchronized browsing is toggled on.
    function navigateSplit(path: string): void {
        if (tabController.shell.splitTab === null || !path || path.length === 0)
            return
        const prevPath = tabController.shell.splitTab.listing.path
        tabController.shell.splitTab.navigate(path)
        Workspace.recordRecent(path, true, false)
        tabController.shell.syncOppositePane(prevPath, path, tabController.shell.activeTab)
        tabController.shell.refreshCompareIfActive(false)
        Qt.callLater(function () {
            if (tabController.shell.splitList !== null)
                tabController.shell.splitList.takeFocus()
        })
    }

    function goUpSplit(): void {
        if (tabController.shell.splitTab === null)
            return
        const parent = tabController.shell.parentOf(tabController.shell.splitTab.listing.path)
        if (parent !== "")
            tabController.shell.navigateSplit(parent)
    }

    function ensureSplitTab(): void {
        tabController.shell.splitLoaded = true
        if (tabController.shell.splitTabs.length === 0) {
            const tab = tabController.shell.createTab(tabController.shell.activePath)
            if (tab === null)
                return
            tabController.shell.splitTabs = [tab]
            tabController.shell.splitActiveIndex = 0
        } else if (tabController.shell.splitTab !== null && tabController.shell.splitTab.listing.path === ""
                && tabController.shell.activePath !== "") {
            tabController.shell.splitTab.navigate(tabController.shell.activePath)
        }
    }

    /// The second pane's `+`: a new tab at the same directory, like the
    /// primary strip's plus.
    function splitAddTab(): void {
        if (!tabController.shell.splitActive)
            return
        const tab = tabController.shell.createTab(tabController.shell.splitTab !== null
            ? tabController.shell.splitTab.listing.path : tabController.shell.activePath)
        if (tab === null)
            return
        const next = tabController.shell.splitTabs.slice()
        next.push(tab)
        tabController.shell.splitTabs = next
        tabController.shell.splitActiveIndex = next.length - 1
        tabController.shell.splitFocused = true
        Qt.callLater(function () {
            if (tabController.shell.splitList !== null)
                tabController.shell.splitList.takeFocus()
        })
    }

    function splitSelectTab(index: int): void {
        if (index < 0 || index >= tabController.shell.splitTabs.length)
            return
        tabController.shell.splitActiveIndex = index
        tabController.shell.splitPathEditing = false
        tabController.shell.splitFocused = true
        Qt.callLater(function () {
            if (tabController.shell.splitList !== null)
                tabController.shell.splitList.takeFocus()
        })
    }

    function splitCloseTab(index: int): void {
        if (index < 0 || index >= tabController.shell.splitTabs.length)
            return
        const closing = tabController.shell.splitTabs[index]
        const next = tabController.shell.splitTabs.slice()
        next.splice(index, 1)
        // A pane with no tabs is a pane with nothing to show: split view ends
        // with its last tab, exactly like a window.
        if (next.length === 0) {
            if (closing)
                closing.dispose()
            tabController.shell.splitTabs = []
            tabController.shell.splitActiveIndex = 0
            tabController.shell.splitFocused = false
            ExplorerPrefs.setBool("splitEnabled", false)
            return
        }
        tabController.shell.splitTabs = next
        if (tabController.shell.splitActiveIndex >= next.length)
            tabController.shell.splitActiveIndex = next.length - 1
        else if (tabController.shell.splitActiveIndex > index)
            tabController.shell.splitActiveIndex -= 1
        if (closing)
            closing.dispose()
    }

    /// One way out of split view for the header, the menu and the keyboard.
    /// It leaves focus on the primary listing instead of a disposed pane.
    function closeSplitView(): void {
        if (!tabController.shell.splitActive)
            return
        tabController.shell.splitFocused = false
        ExplorerPrefs.setBool("splitEnabled", false)
        Qt.callLater(tabController.fileList.takeFocus)
    }

    function applySplitPreference(): void {
        if (ExplorerPrefs.splitEnabled) {
            tabController.shell.ensureSplitTab()
            return
        }
        for (let index = 0; index < tabController.shell.splitTabs.length; index += 1) {
            if (tabController.shell.splitTabs[index])
                tabController.shell.splitTabs[index].dispose()
        }
        tabController.shell.splitTabs = []
        tabController.shell.splitActiveIndex = 0
        tabController.shell.splitPathEditing = false
        tabController.shell.splitFocused = false
    }

    function navigatePane(tab: Tab, path: string): void {
        if (tab === null)
            tabController.shell.navigate(path)
        else
            tabController.shell.navigateSplit(path)
    }

    /// §11.4: F5 copies the active pane's selection to the other pane's
    /// directory and F6 moves it. The in-app clipboard is the transfer
    /// mechanism the rest of the shell already uses, so a remote destination
    /// behaves exactly like Paste.
    function transferToOtherPane(mode: string): void {
        if (!tabController.shell.splitActive || tabController.shell.splitTab === null)
            return
        const source = tabController.shell.splitFocused && tabController.shell.splitList !== null ? tabController.shell.splitList : tabController.fileList
        const destinationTab = tabController.shell.splitFocused ? tabController.shell.activeTab : tabController.shell.splitTab
        const destination = destinationTab !== null ? destinationTab.listing.path : ""
        const paths = source.selectedPathList()
        if (destination === "" || paths.length === 0)
            return
        if (source.tab !== null && source.tab.listing.path === destination)
            return
        Workspace.setClipboard(mode, paths)
        Workspace.pasteInto(destination)
        tabController.toast.show(mode === "cut"
            ? qsTranslate("ShellWindow", "正在移动到 %1").arg(destination)
            : qsTranslate("ShellWindow", "正在复制到 %1").arg(destination))
    }

    function openTrash(): void {
        if (tabController.shell.activeTab === null || tabController.shell.modalOpen)
            return
        tabController.shell.pathEditing = false
        tabController.shell.resetSearchState()
        tabController.inspector.showPaths([])
        tabController.shell.activeTab.openTrash()
        tabController.trashModel.refresh()
        Qt.callLater(tabController.trashView.takeFocus)
    }

    /// Opens the landing page. The model's cheap sections rebuild synchronously
    /// so the page is usable in the same event; the project scan fills in later.
    function openOverview(): void {
        if (tabController.shell.activeTab === null || tabController.shell.modalOpen)
            return
        tabController.shell.pathEditing = false
        tabController.shell.resetSearchState()
        tabController.inspector.showPaths([])
        tabController.shell.activeTab.openOverview()
        tabController.overviewModelInstance.refresh()
        Qt.callLater(tabController.overviewView.takeFocus)
    }

    /// Settings is a tab of its own, the way Chrome's `chrome://settings` is:
    /// one per window, and re-opening it activates the tab that is already
    /// there instead of stacking copies. `page` names the sub-page to land
    /// on; without one it is the main page, and merely re-pressing the
    /// shortcut while already on it leaves the sub-page (and any field being
    /// edited there) alone.
    function openSettingsTab(page) {
        const targetPage = page ? String(page) : "general"
        for (let index = 0; index < tabController.shell.tabs.length; index += 1) {
            const tab = tabController.shell.tabs[index]
            if (tab !== null && tab.settings) {
                if (tabController.shell.activeIndex === index && !page) {
                    tabController.settingsView.takeFocus()
                    return
                }
                tabController.shell.activeIndex = index
                tabController.settingsView.activate(targetPage)
                return
            }
        }
        const tab = tabController.shell.createTab("")
        if (tab === null)
            return
        tab.openSettings()
        tabController.shell.insertTab(tab)
        tabController.settingsView.activate(targetPage)
    }

    function disposeTabs(): void {
        if (tabController.shell.closingDisposed)
            return
        tabController.shell.closingDisposed = true
        for (let index = 0; index < tabController.shell.tabs.length; index += 1) {
            if (tabController.shell.tabs[index])
                tabController.shell.tabs[index].dispose()
        }
        for (let index = 0; index < tabController.shell.splitTabs.length; index += 1) {
            if (tabController.shell.splitTabs[index])
                tabController.shell.splitTabs[index].dispose()
        }
        tabController.shell.splitTabs = []
        tabController.shell.splitActiveIndex = 0
        tabController.shell.tabs = []
    }

    function captureWorkspaceSnapshotJson(): string {
        const mainTabs = []
        for (let i = 0; i < tabController.shell.tabs.length; i += 1)
            mainTabs.push(tabController.shell.tabState(tabController.shell.tabs[i]))
        const splitTabStates = []
        for (let j = 0; j < tabController.shell.splitTabs.length; j += 1)
            splitTabStates.push(tabController.shell.tabState(tabController.shell.splitTabs[j]))
        return JSON.stringify({
            "activeIndex": tabController.shell.activeIndex,
            "tabs": mainTabs,
            "splitEnabled": ExplorerPrefs.splitEnabled,
            "splitRatio": tabController.shell.splitRatio,
            "splitActiveIndex": tabController.shell.splitActiveIndex,
            "splitTabs": splitTabStates
        })
    }

    function applyWorkspaceLayout(id: string, name: string, layoutJson: string): void {
        let layout = null
        try {
            layout = JSON.parse(layoutJson)
        } catch (error) {
            tabController.toast.show(qsTranslate("ShellWindow", "工作区配置解析失败"), true)
            return
        }
        if (!layout || !layout.tabs || layout.tabs.length === 0)
            return
        const nextTabs = []
        for (let i = 0; i < layout.tabs.length; i += 1) {
            const tab = tabController.shell.createTab("")
            if (tab !== null) {
                tabController.shell.restoreTabState(tab, layout.tabs[i])
                nextTabs.push(tab)
            }
        }
        if (nextTabs.length === 0)
            return
        const oldTabs = tabController.shell.tabs
        tabController.shell.tabs = nextTabs
        tabController.shell.activeIndex = Math.max(0, Math.min(layout.activeIndex || 0, nextTabs.length - 1))
        for (let k = 0; k < oldTabs.length; k += 1) {
            if (oldTabs[k])
                oldTabs[k].dispose()
        }

        if (CompareBridge.active)
            CompareBridge.clear()

        if (layout.splitEnabled && layout.splitTabs && layout.splitTabs.length > 0) {
            const nextSplit = []
            for (let s = 0; s < layout.splitTabs.length; s += 1) {
                const st = tabController.shell.createTab("")
                if (st !== null) {
                    tabController.shell.restoreTabState(st, layout.splitTabs[s])
                    nextSplit.push(st)
                }
            }
            const oldSplit = tabController.shell.splitTabs
            tabController.shell.splitLoaded = true
            tabController.shell.splitTabs = nextSplit
            tabController.shell.splitActiveIndex = Math.max(0, Math.min(layout.splitActiveIndex || 0, nextSplit.length - 1))
            if (layout.splitRatio !== undefined && layout.splitRatio >= 0.1 && layout.splitRatio <= 0.9)
                tabController.shell.splitRatio = layout.splitRatio
            for (let m = 0; m < oldSplit.length; m += 1) {
                if (oldSplit[m])
                    oldSplit[m].dispose()
            }
            ExplorerPrefs.setBool("splitEnabled", true)
        } else {
            ExplorerPrefs.setBool("splitEnabled", false)
        }

        tabController.shell.applyRemotePolicy()
        tabController.shell.syncFavorite()
        tabController.shell.syncLayoutForActiveTab()
        tabController.toast.show(qsTranslate("ShellWindow", "已切换到工作区“%1”").arg(name), false)
    }
}
