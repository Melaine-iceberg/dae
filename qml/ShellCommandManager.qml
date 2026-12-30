pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// Unified command execution hub backed by `CommandRegistry` (Phase 4).
// Shortcuts, CommandPalette, toolbar overflow, and menus delegate here so
// scope guards and action routing live in one place.
QtObject {
    id: manager

    property ShellWindow shell: null
    property ShellActionRouter actionRouter: null
    property ShellDialogs dialogs: null
    property FileList fileList: null
    property Toast toast: null

    function resolveId(id: string): string {
        const canonical = CommandRegistry.resolveId(id)
        return canonical !== "" ? canonical : id
    }

    function activePaneList() {
        if (manager.shell === null)
            return manager.fileList
        return manager.shell.splitActive && manager.shell.splitFocused
            && manager.shell.splitList !== null
            ? manager.shell.splitList
            : manager.fileList
    }

    function canExecute(id: string): bool {
        if (manager.shell === null)
            return false
        const canonical = manager.resolveId(id)
        switch (canonical) {
        case "app.overview":
        case "app.trash":
        case "app.newTab":
        case "app.newWindow":
        case "app.closeTab":
        case "app.reopenTab":
        case "app.nextTab":
        case "app.previousTab":
        case "explorer.manageWorkspaces":
        case "app.openSettings":
        case "app.commandBar":
        case "app.checkUpdates":
        case "explorer.undo":
        case "explorer.redo":
        case "explorer.redoAlt":
        case "explorer.switchPane":
        case "explorer.displayOptions":
        case "explorer.filters":
        case "explorer.cycleView":
        case "explorer.toggleSizeUnits":
            return true
        case "app.toggleTerminal":
        case "explorer.focusSearch":
        case "explorer.trash":
        case "explorer.openSystemTerminal":
        case "explorer.terminalJumpFolder":
        case "explorer.findDuplicates":
        case "explorer.analyzeSpace":
        case "explorer.generateChecksums":
        case "explorer.verifyChecksum":
        case "explorer.touchEntries":
        case "explorer.createLink":
        case "explorer.compressAdvanced":
        case "explorer.imageTools":
        case "explorer.splitFile":
            return manager.shell.folderActive && !manager.shell.remoteLocation
        case "explorer.compareDirectories":
            return manager.shell.splitActive
        case "explorer.preview":
        case "explorer.openWith":
        case "explorer.extractHere":
            return manager.shell.shortcutSelection().length === 1
        case "explorer.compareHashes":
            return manager.shell.shortcutSelection().length === 2
        case "explorer.deletePermanent":
        case "explorer.copyName":
        case "explorer.compressZip":
        case "explorer.measureSize":
        case "explorer.duplicate":
        case "explorer.createShortcut":
        case "explorer.moveTo":
        case "explorer.bulkRename":
            return manager.shell.shortcutSelection().length > 0
        default:
            return manager.shell.folderActive
        }
    }

    function execute(id: string): bool {
        if (manager.shell === null)
            return false
        const canonical = manager.resolveId(id)
        const s = manager.shell
        const ar = manager.actionRouter
        const dlg = manager.dialogs

        switch (canonical) {
        // Global / app / tab commands.
        case "app.overview":
            s.openOverview()
            return true
        case "app.trash":
            s.openTrash()
            return true
        case "app.newTab":
            s.addTabHere()
            return true
        case "app.newWindow":
            s.newWindowAt(s.activePath)
            return true
        case "app.closeTab":
            s.closeTab(s.activeIndex)
            return true
        case "app.reopenTab":
            s.reopenClosedTab()
            return true
        case "app.nextTab":
            s.cycleTab(1)
            return true
        case "app.previousTab":
            s.cycleTab(-1)
            return true
        case "explorer.manageWorkspaces":
            s.openWorkspaceManager()
            return true
        case "app.openSettings":
            s.openSettingsTab()
            return true
        case "app.commandBar":
            if (dlg !== null)
                dlg.openCommandPalette()
            return true
        case "app.checkUpdates":
            if (dlg !== null)
                dlg.openUpdate()
            return true
        case "explorer.displayOptions":
            s.openDisplayMenu()
            return true
        case "explorer.filters":
            s.openFiltersMenu()
            return true
        case "explorer.cycleView":
            s.cycleViewMode()
            return true
        case "explorer.toggleSizeUnits":
            s.toggleSizeUnits()
            return true
        case "explorer.toggleSplit":
            ExplorerPrefs.setBool("splitEnabled", !ExplorerPrefs.splitEnabled)
            return true
        case "explorer.toggleSyncBrowsing":
            ExplorerPrefs.setBool("syncBrowsing", !ExplorerPrefs.syncBrowsing)
            return true
        case "explorer.compareDirectories":
            s.toggleCompareDirectories()
            return true
        case "explorer.toggleShelf":
            s.toggleShelf()
            return true
        case "explorer.toggleSidebar":
        case "app.toggleSidebar":
            s.toggleSidebar()
            return true
        case "app.toggleInspector":
            s.toggleInspector()
            return true
        case "app.toggleTerminal":
            s.toggleTerminal()
            return true
        case "explorer.goBack":
            s.goBack()
            return true
        case "explorer.goForward":
            s.goForward()
            return true
        case "explorer.goUp":
            s.goUp()
            return true
        case "explorer.refresh":
            if (s.activeTab !== null && s.activeTab.listing !== null)
                s.activeTab.listing.reload()
            return true
        case "explorer.viewList":
            ExplorerPrefs.setString("viewMode", "list")
            return true
        case "explorer.viewGrid":
            ExplorerPrefs.setString("viewMode", "grid")
            return true
        case "explorer.viewColumn":
            ExplorerPrefs.setString("viewMode", "column")
            return true
        case "explorer.toggleHidden":
            ExplorerPrefs.setBool("showHiddenFiles", !ExplorerPrefs.showHiddenFiles)
            return true
        case "explorer.toggleTreeInList":
            ExplorerPrefs.setBool("treeInList", !ExplorerPrefs.treeInList)
            return true
        case "explorer.toggleFlatten":
            s.toggleFlatten()
            return true
        case "explorer.findDuplicates":
            s.openFindDuplicates("")
            return true
        case "explorer.analyzeSpace":
            s.openSpaceAnalyzer("")
            return true
        case "explorer.compareFiles":
            s.openCompareFiles(s.shortcutSelection())
            return true
        case "explorer.toggleTabLock":
            if (!s.folderActive)
                return false
            s.toggleTabLock(s.activeIndex)
            return true
        case "app.pathJump":
            if (!s.folderActive)
                return false
            s.beginPathEditing()
            return true
        case "explorer.focusSearch":
            if (!s.folderActive || s.remoteLocation)
                return false
            s.openSearch()
            return true
        case "explorer.properties":
            s.openSelectedProperties()
            return true
        case "explorer.copyPath": {
            const sel = s.currentSelection()
            const path = sel.length > 1 ? sel.join("\n") : s.shortcutPath()
            if (path === "")
                return false
            const ok = Workspace.copyText(path)
            if (manager.toast !== null) {
                manager.toast.show(ok
                    ? qsTranslate("ShellWindow", "已复制路径")
                    : qsTranslate("ShellWindow", "无法写入剪贴板"), !ok)
            }
            return ok
        }
        case "explorer.copyName": {
            const path = s.shortcutPath()
            if (path === "")
                return false
            const name = path.split(/[\\/]/).pop()
            const ok = Workspace.copyText(name)
            if (manager.toast !== null) {
                manager.toast.show(ok
                    ? qsTranslate("ShellWindow", "已复制名称")
                    : qsTranslate("ShellWindow", "无法写入剪贴板"), !ok)
            }
            return ok
        }
        case "explorer.openWith": {
            const sel = s.shortcutSelection()
            if (sel.length !== 1)
                return false
            const path = s.shortcutPath()
            if (Workspace.openWithPickerSupported && dlg !== null)
                dlg.openOpenWith(path)
            else
                Workspace.openWith(path)
            return true
        }
        case "explorer.compressZip":
            if (s.shortcutSelection().length === 0)
                return false
            s.startCompress("zip", false)
            return true
        case "explorer.extractHere":
            if (s.shortcutSelection().length !== 1)
                return false
            s.startExtract(s.shortcutPath())
            return true
        case "explorer.measureSize":
            if (s.shortcutSelection().length === 0)
                return false
            Workspace.measureFolders(s.shortcutSelection())
            return true
        case "explorer.compareHashes":
            if (s.shortcutSelection().length !== 2)
                return false
            Workspace.compareHashes(s.shortcutSelection())
            return true
        case "explorer.duplicate":
            if (s.shortcutSelection().length === 0)
                return false
            Workspace.duplicateEntries(s.shortcutSelection())
            return true
        case "explorer.createShortcut":
            if (s.shortcutSelection().length === 0)
                return false
            Workspace.createShortcuts(s.shortcutSelection(), s.shortcutDirectory())
            return true
        case "explorer.moveTo":
            if (s.shortcutSelection().length === 0 || dlg === null)
                return false
            dlg.openMoveTo(s.shortcutDirectory(), s.shortcutSelection())
            return true
        case "explorer.bulkRename":
            if (s.shortcutSelection().length === 0 || dlg === null)
                return false
            dlg.openBulkRename(s.shortcutSelection())
            return true
        }

        // Folder-scoped commands below.
        if (!s.folderActive)
            return false

        switch (canonical) {
        case "explorer.newFolder":
            s.promptCreateIn(s.activePath, true)
            return true
        case "explorer.newFile":
            s.promptCreateIn(s.activePath, false)
            return true
        case "explorer.rename": {
            const list = manager.activePaneList()
            const path = list !== null ? list.currentPath() : ""
            if (path !== "")
                s.renameInList(list, path)
            return true
        }
        case "explorer.invertSelection":
            if (s.actionList !== null)
                s.actionList.invertSelection()
            return true
        case "explorer.selectByType":
            s.openSelectFamilyMenu()
            return true
        case "explorer.selectPattern":
            s.promptSelectPattern()
            return true
        case "explorer.selectSameExtension":
            if (s.actionList !== null) {
                const count = s.actionList.selectSameExtension(s.actionList.currentPath())
                if (manager.toast !== null)
                    manager.toast.show(count > 0 ? qsTranslate("ShellWindow", "已选中 %n 项", "", count) : qsTranslate("ShellWindow", "没有匹配项"), false)
            }
            return true
        case "explorer.selectFilesOnly":
            if (s.actionList !== null) {
                const count = s.actionList.selectFilesOnly()
                if (manager.toast !== null)
                    manager.toast.show(count > 0 ? qsTranslate("ShellWindow", "已选中 %n 项", "", count) : qsTranslate("ShellWindow", "没有匹配项"), false)
            }
            return true
        case "explorer.selectDirsOnly":
            if (s.actionList !== null) {
                const count = s.actionList.selectDirsOnly()
                if (manager.toast !== null)
                    manager.toast.show(count > 0 ? qsTranslate("ShellWindow", "已选中 %n 项", "", count) : qsTranslate("ShellWindow", "没有匹配项"), false)
            }
            return true
        case "explorer.trash":
            s.requestTrash(s.currentSelection())
            return true
        case "explorer.copy":
            Workspace.setClipboard("copy", s.currentSelection())
            return true
        case "explorer.cut":
            Workspace.setClipboard("cut", s.currentSelection())
            return true
        case "explorer.paste":
            Workspace.pasteInto(s.activePath)
            return true
        case "explorer.selectAll":
            if (manager.fileList !== null)
                manager.fileList.selectAll()
            return true
        case "explorer.openSystemTerminal":
            s.toggleTerminal()
            return true
        case "explorer.toggleFavorite":
            if (s.activePath !== "")
                Workspace.addFavorite(s.activePath)
            return true
        case "explorer.zoomIn":
            s.zoomIconSize(8)
            return true
        case "explorer.zoomOut":
            s.zoomIconSize(-8)
            return true
        case "explorer.sortName":
            ExplorerPrefs.setString("sortKey", "name")
            ExplorerPrefs.setString("sortOrder", "asc")
            return true
        case "explorer.sortModified":
            ExplorerPrefs.setString("sortKey", "modified")
            ExplorerPrefs.setString("sortOrder", "desc")
            return true
        case "explorer.sortType":
            ExplorerPrefs.setString("sortKey", "type")
            ExplorerPrefs.setString("sortOrder", "asc")
            return true
        case "explorer.sortSize":
            ExplorerPrefs.setString("sortKey", "size")
            ExplorerPrefs.setString("sortOrder", "desc")
            return true
        case "explorer.sortCreated":
            ExplorerPrefs.setString("sortKey", "created")
            ExplorerPrefs.setString("sortOrder", "desc")
            return true
        case "explorer.sortPath":
            ExplorerPrefs.setString("sortKey", "path")
            ExplorerPrefs.setString("sortOrder", "asc")
            return true
        case "explorer.sortTag":
            ExplorerPrefs.setString("sortKey", "tag")
            ExplorerPrefs.setString("sortOrder", "asc")
            return true
        case "explorer.sortOrder":
            ExplorerPrefs.setString("sortOrder", ExplorerPrefs.sortOrder === "asc" ? "desc" : "asc")
            return true
        case "explorer.foldersFirst":
            ExplorerPrefs.setString("folderOrder",
                ExplorerPrefs.folderOrder === "foldersFirst" ? "mixed" : "foldersFirst")
            return true
        case "explorer.groupOff":
            ExplorerPrefs.setString("groupKey", "")
            return true
        case "explorer.groupName":
            ExplorerPrefs.setString("groupKey", "name")
            return true
        case "explorer.groupModified":
            ExplorerPrefs.setString("groupKey", "modified")
            return true
        case "explorer.groupCreated":
            ExplorerPrefs.setString("groupKey", "created")
            return true
        case "explorer.groupSize":
            ExplorerPrefs.setString("groupKey", "size")
            return true
        case "explorer.groupType":
            ExplorerPrefs.setString("groupKey", "type")
            return true
        case "explorer.groupTag":
            ExplorerPrefs.setString("groupKey", "tag")
            return true
        case "explorer.groupDateDay":
            ExplorerPrefs.setString("groupDate", "day")
            return true
        case "explorer.columnType":
            s.toggleColumn("type")
            return true
        case "explorer.columnSize":
            s.toggleColumn("size")
            return true
        case "explorer.columnModified":
            s.toggleColumn("modified")
            return true
        case "explorer.columnCreated":
            s.toggleColumn("created")
            return true
        case "explorer.columnTags":
            s.toggleColumn("tags")
            return true
        case "explorer.toggleExtensions":
            ExplorerPrefs.setBool("showExtensions", !ExplorerPrefs.showExtensions)
            return true
        case "explorer.clearTags":
            TagStore.clearTags(s.currentSelection())
            return true
        case "explorer.filtersReset":
            ExplorerPrefs.resetFilters()
            return true
        case "explorer.generateChecksums":
            s.openGenerateChecksums(undefined, "")
            return true
        case "explorer.verifyChecksum":
            s.openVerifyChecksum("")
            return true
        case "explorer.touchEntries": {
            const sel = s.shortcutSelection()
            if (sel.length > 0 && !s.remoteLocation && dlg !== null)
                dlg.openTouch(sel, s.selectionHasDirectory())
            return true
        }
        case "explorer.createLink": {
            const sel = s.shortcutSelection()
            if (dlg !== null)
                dlg.openCreateLink(sel.length === 1 ? sel[0] : "", s.activePath)
            return true
        }
        case "explorer.compressAdvanced": {
            const sel = s.shortcutSelection()
            if (sel.length > 0 && !s.remoteLocation && dlg !== null)
                dlg.openCompress(sel, s.activePath, sel.length === 1 && !s.selectionHasDirectory())
            return true
        }
        case "explorer.imageTools": {
            const sel = s.shortcutSelection()
            if (s.selectionAllImages(sel) && dlg !== null)
                dlg.openImageTools(sel)
            else if (manager.toast !== null)
                manager.toast.show(qsTranslate("ShellWindow", "请先选择本地图片文件"), false)
            return true
        }
        case "explorer.splitFile": {
            const sel = s.shortcutSelection()
            if (sel.length === 1 && !s.remoteLocation && !s.selectionHasDirectory() && dlg !== null)
                dlg.openSplit(sel[0], s.activePath)
            return true
        }
        default:
            void ar
            return false
        }
    }
}
