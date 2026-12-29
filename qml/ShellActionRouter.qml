pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import "Localize.js" as Localize

// Command palette, toolbar overflow, action bar, context menu routing, and prompt/operation helpers extracted from `ShellWindow.qml`.
QtObject {
    id: actionRouter

    property var shell: null
    property var dialogs: null
    property var fileList: null
    property var menu: null
    property var menuBuilder: null
    property var newMenu: null
    property var openWithApps: null
    property var overviewView: null
    property var pathBar: null
    property var settingsView: null
    property var shellCommands: null
    property var terminalLoader: null
    property var toast: null
    property var trashModel: null
    property var trashRestoreFolderDialog: null
    property var trashView: null

    function trashTargetIds() {
        const ids = actionRouter.trashView.selectedIdList()
        if (ids.length > 0)
            return ids
        return actionRouter.shell.contextTrashId !== "" ? [actionRouter.shell.contextTrashId] : []
    }

    function restoreTrash(ids: list<string>): void {
        if (ids.length === 0 || Workspace.busy)
            return
        actionRouter.trashView.clearSelection()
        Workspace.restoreTrashEntries(ids)
    }

    function requestTrashPurge(ids: list<string>): void {
        if (ids.length === 0 || Workspace.busy)
            return
        actionRouter.shell.confirmMode = "purge"
        actionRouter.shell.confirmTrashIds = ids.slice(0)
        actionRouter.dialogs.openConfirm(qsTranslate("ShellWindow", "永久删除这些项目？"),
                            ids.length + qsTranslate("ShellWindow", " 个项目将被永久删除，无法恢复。"),
                            qsTranslate("ShellWindow", "永久删除"), true)
    }

    /// A network entry has no path through the local recycle bin, so Delete
    /// asks before permanently deleting it instead of calling the trash.
    function requestRemoteDelete(paths: list<string>): void {
        if (paths.length === 0 || Workspace.busy)
            return
        actionRouter.shell.confirmMode = "remoteDelete"
        actionRouter.shell.confirmTrashIds = paths.slice(0)
        actionRouter.dialogs.openConfirm(qsTranslate("ShellWindow", "永久删除这些项目？"),
                            paths.length + qsTranslate("ShellWindow", " 个远程项目无法移入回收站，将被永久删除。"),
                            qsTranslate("ShellWindow", "永久删除"), true)
    }

    function requestTrash(paths: list<string>): void {
        if (paths.length === 0 || Workspace.busy)
            return
        if (actionRouter.shell.remoteLocation) {
            actionRouter.shell.requestRemoteDelete(paths)
            return
        }
        if (ExplorerPrefs.confirmTrash) {
            actionRouter.shell.confirmMode = "trash"
            actionRouter.shell.confirmTrashIds = paths.slice(0)
            actionRouter.dialogs.openConfirm(qsTranslate("ShellWindow", "移到回收站？"),
                                qsTranslate("ShellWindow", "确定要将选中的 %n 个项目移到回收站吗？", "", paths.length),
                                qsTranslate("ShellWindow", "移到回收站"), false)
            return
        }
        Workspace.trashEntries(paths)
        actionRouter.shell.announceUndoable(paths.length > 1
            ? qsTranslate("ShellWindow", "已将 %n 项移到回收站", "", paths.length)
            : qsTranslate("ShellWindow", "已移到回收站"))
    }

    function requestPermanentDelete(paths: list<string>): void {
        if (paths.length === 0 || Workspace.busy)
            return
        if (ExplorerPrefs.confirmDelete) {
            actionRouter.shell.confirmMode = "permanentDelete"
            actionRouter.shell.confirmTrashIds = paths.slice(0)
            actionRouter.dialogs.openConfirm(qsTranslate("ShellWindow", "永久删除这些项目？"),
                                paths.length + qsTranslate("ShellWindow", " 个项目将被永久删除，无法恢复。"),
                                qsTranslate("ShellWindow", "永久删除"), true)
            return
        }
        Workspace.deleteEntries(paths)
    }

    function requestEmptyTrash(): void {
        if (Workspace.busy)
            return
        actionRouter.shell.confirmMode = "empty"
        actionRouter.shell.confirmTrashIds = []
        actionRouter.dialogs.openConfirm(qsTranslate("ShellWindow", "清空回收站？"),
                            qsTranslate("ShellWindow", "回收站中的 ") + actionRouter.trashModel.count + qsTranslate("ShellWindow", " 个项目将被永久删除，无法恢复。"),
                            qsTranslate("ShellWindow", "清空回收站"), true)
    }

    function acceptConfirm(): void {
        const mode = actionRouter.shell.confirmMode
        // `list<string>` returns a live alias to the property's backing sequence:
        // resetting `confirmTrashIds = []` would empty `ids` too, so snapshot first.
        const ids = actionRouter.shell.confirmTrashIds.slice(0)
        actionRouter.shell.confirmMode = ""
        actionRouter.shell.confirmTrashIds = []
        if (mode === "purge") {
            actionRouter.trashView.clearSelection()
            Workspace.deleteTrashEntries(ids)
        } else if (mode === "empty") {
            actionRouter.trashView.clearSelection()
            Workspace.emptyTrash()
        } else if (mode === "remoteDelete" || mode === "permanentDelete") {
            Workspace.deleteEntries(ids)
        } else if (mode === "trash") {
            Workspace.trashEntries(ids)
            actionRouter.shell.announceUndoable(ids.length > 1
                ? qsTranslate("ShellWindow", "已将 %n 项移到回收站", "", ids.length)
                : qsTranslate("ShellWindow", "已移到回收站"))
        }
        actionRouter.shell.modalClosed()
    }

    function startCompress(format, encrypted) {
        const paths = actionRouter.shell.currentSelection()
        const destination = actionRouter.shell.contextDirectory()
        if (paths.length === 0 || destination === "")
            return
        if (encrypted) {
            actionRouter.shell.archiveMode = "compress"
            actionRouter.shell.archivePaths = paths
            actionRouter.shell.archiveTarget = ""
            actionRouter.shell.archiveDestination = destination
            actionRouter.shell.archiveFormat = format
            actionRouter.dialogs.openPassword("compress", "", "")
            return
        }
        Workspace.compressEntries(paths, destination, format, "")
    }

    function startExtract(path) {
        if (!actionRouter.shell.isArchivePath(path))
            return
        actionRouter.shell.archiveMode = "extract"
        actionRouter.shell.archiveTarget = path
        actionRouter.shell.archiveDestination = ""
        Workspace.extractArchive(path, "", "")
    }

    /// "Extract to…": the same folder picker the move dialog uses, with the
    /// confirm wired to `extractArchive` instead of the transfer queue.
    function startExtractTo(path) {
        if (!actionRouter.shell.isArchivePath(path))
            return
        actionRouter.shell.archiveMode = "extract"
        actionRouter.shell.archiveTarget = path
        actionRouter.shell.archiveDestination = ""
        actionRouter.dialogs.openMoveToExtract(actionRouter.shell.contextDirectory(), path)
    }

    function requestArchivePassword(target, message) {
        actionRouter.shell.archiveMode = "extract"
        actionRouter.shell.archiveTarget = target
        actionRouter.shell.archiveDestination = ""
        actionRouter.shell.archivePendingTab = null
        if (actionRouter.dialogs.passwordDialogShown) {
            actionRouter.dialogs.showPasswordError(message)
            return
        }
        actionRouter.dialogs.openPassword("extract", actionRouter.shell.displayNameOfPath(target), "")
    }

    function requestArchiveBrowsePassword(target, message, tab) {
        actionRouter.shell.archiveMode = "browse"
        actionRouter.shell.archiveTarget = target
        actionRouter.shell.archiveDestination = ""
        actionRouter.shell.archivePendingTab = tab
        if (actionRouter.dialogs.passwordDialogShown) {
            actionRouter.dialogs.showPasswordError(message)
            return
        }
        actionRouter.dialogs.openPassword("browse", actionRouter.shell.displayNameOfPath(target), message)
    }

    function acceptArchivePassword(password) {
        if (actionRouter.shell.archiveMode === "compress")
            Workspace.compressEntries(actionRouter.shell.archivePaths, actionRouter.shell.archiveDestination,
                                      actionRouter.shell.archiveFormat, password)
        else if (actionRouter.shell.archiveMode === "extract")
            Workspace.extractArchive(actionRouter.shell.archiveTarget, actionRouter.shell.archiveDestination, password)
        else if (actionRouter.shell.archiveMode === "browse") {
            const targetTab = actionRouter.shell.archivePendingTab
            Workspace.setArchiveBrowsePassword(actionRouter.shell.archiveTarget, password)
            if (targetTab !== null && targetTab.listing !== null)
                targetTab.listing.reload()
        }
    }

    function resetArchiveState() {
        actionRouter.shell.archiveMode = ""
        actionRouter.shell.archiveTarget = ""
        actionRouter.shell.archiveDestination = ""
        actionRouter.shell.archiveFormat = ""
        actionRouter.shell.archivePaths = []
        actionRouter.shell.archivePendingTab = null
    }

    function recentFileChips(): var {
        const merged = []
        function pushExt(raw) {
            const clean = String(raw || "").trim().replace(/^\.+/, "").toLowerCase()
            if (clean === "")
                return
            const dot = "." + clean
            if (merged.indexOf(dot) < 0 && merged.length < 6)
                merged.push(dot)
        }
        try {
            const saved = JSON.parse(ExplorerPrefs.recentFileExtensions)
            if (Array.isArray(saved)) {
                for (let i = 0; i < saved.length; i += 1)
                    pushExt(saved[i])
            }
        } catch (error) {
        }
        const defaults = ["md", "txt", "json"]
        for (let i = 0; i < defaults.length; i += 1)
            pushExt(defaults[i])
        return merged
    }

    function promptCreate(folder) {
        if (actionRouter.shell.modalOpen)
            return
        actionRouter.shell.promptMode = folder ? "folder" : "file"
        actionRouter.shell.promptPath = actionRouter.shell.contextTab !== null
            ? actionRouter.shell.contextTab.listing.path : actionRouter.shell.activePath
        if (folder) {
            actionRouter.dialogs.openNamePrompt(qsTranslate("ShellWindow", "新建文件夹"), qsTranslate("ShellWindow", "新建文件夹"), "")
            return
        }
        actionRouter.dialogs.openNamePromptWithOptions(
            qsTranslate("ShellWindow", "新建文件"),
            qsTranslate("ShellWindow", "新建文件.txt"),
            "",
            actionRouter.shell.recentFileChips(),
            qsTranslate("ShellWindow", "确定"))
    }

    function promptCreateIn(path, folder) {
        if (actionRouter.shell.modalOpen || path === "")
            return
        actionRouter.shell.promptMode = folder ? "folder" : "file"
        actionRouter.shell.promptPath = path
        if (folder) {
            actionRouter.dialogs.openNamePrompt(qsTranslate("ShellWindow", "新建文件夹"), qsTranslate("ShellWindow", "新建文件夹"), "")
            return
        }
        actionRouter.dialogs.openNamePromptWithOptions(
            qsTranslate("ShellWindow", "新建文件"),
            qsTranslate("ShellWindow", "新建文件.txt"),
            "",
            actionRouter.shell.recentFileChips(),
            qsTranslate("ShellWindow", "确定"))
    }

    function builtinTemplateLabel(item: var): string {
        if (!item)
            return ""
        switch (String(item.id || "")) {
        case "markdown": return qsTranslate("ShellWindow", "Markdown 文档")
        case "text": return qsTranslate("ShellWindow", "纯文本文档")
        case "json": return qsTranslate("ShellWindow", "JSON 配置")
        case "script":
            return Qt.platform.os === "windows" ? qsTranslate("ShellWindow", "PowerShell 脚本") : qsTranslate("ShellWindow", "Shell 脚本")
        default: return String(item.label || item.defaultName || "")
        }
    }

    function promptFromBuiltinTemplate(builtinId: string): void {
        if (actionRouter.shell.modalOpen || builtinId === "")
            return
        if (actionRouter.shell.rowMenuRemote()) {
            actionRouter.toast.show(qsTranslate("ShellWindow", "模板只能用于本地文件夹"), true)
            return
        }
        const directory = actionRouter.shell.contextDirectory()
        if (directory === "")
            return
        let item = null
        try {
            const list = JSON.parse(Workspace.builtinTemplatesJson())
            for (let i = 0; i < list.length; i += 1) {
                if (String(list[i].id) === builtinId) {
                    item = list[i]
                    break
                }
            }
        } catch (error) {
        }
        const suggested = item !== null ? String(item.defaultName) : "untitled.txt"
        const label = item !== null ? actionRouter.shell.builtinTemplateLabel(item) : builtinId
        actionRouter.shell.promptMode = "builtinTemplate"
        actionRouter.shell.promptPath = directory
        actionRouter.shell.promptTemplate = builtinId
        actionRouter.dialogs.openNamePromptWithOptions(
            qsTranslate("ShellWindow", "从模板新建"),
            suggested,
            qsTranslate("ShellWindow", "模板：%1").arg(label),
            item !== null && item.extension ? ["." + String(item.extension)] : [],
            qsTranslate("ShellWindow", "确定"))
    }

    /// "从模板新建": the suggested name is the template's own name, which is
    /// what makes a file called `Meeting notes.txt` a useful template. The
    /// directory is the one the menu was opened in, exactly like "新建文件".
    function promptFromTemplate(templatePath) {
        if (actionRouter.shell.modalOpen || templatePath === "")
            return
        if (actionRouter.shell.rowMenuRemote()) {
            actionRouter.toast.show(qsTranslate("ShellWindow", "模板只能用于本地文件夹"), true)
            return
        }
        const directory = actionRouter.shell.contextDirectory()
        if (directory === "")
            return
        const name = actionRouter.shell.displayNameOfPath(templatePath)
        actionRouter.shell.promptMode = "template"
        actionRouter.shell.promptPath = directory
        actionRouter.shell.promptTemplate = templatePath
        actionRouter.dialogs.openNamePrompt(qsTranslate("ShellWindow", "从模板新建"), name, qsTranslate("ShellWindow", "模板：%1").arg(name))
    }

    function promptRename(path, name) {
        if (actionRouter.shell.modalOpen)
            return
        actionRouter.shell.promptMode = "rename"
        actionRouter.shell.promptPath = path
        actionRouter.dialogs.openNamePrompt(qsTranslate("ShellWindow", "重命名"), name, "")
    }

    /// §10.1's 按类型选择: one menu built from the families the listing
    /// actually contains, so a folder with no images in it does not offer
    /// "图片". A selection of zero is reported rather than silent.
    function promptSelectPattern() {
        if (actionRouter.shell.modalOpen)
            return
        actionRouter.shell.promptMode = "selectPattern"
        actionRouter.shell.promptPath = ""
        actionRouter.dialogs.openNamePromptWithOptions(
            qsTranslate("ShellWindow", "按通配符选中"),
            "",
            qsTranslate("ShellWindow", "例如 *.png; *.jpg 或 report*"),
            [],
            qsTranslate("ShellWindow", "选中"))
    }

    function openSelectFamilyMenu() {
        const list = actionRouter.shell.actionList
        if (list === null)
            return
        const families = list.familyList()
        if (families.length === 0) {
            actionRouter.toast.show(qsTranslate("ShellWindow", "这个文件夹没有可选的文件"), false)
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
        const x = Shell.cursorLogicalX() - actionRouter.shell.x
        const y = Shell.cursorLogicalY() - actionRouter.shell.y
        actionRouter.menu.openAt(x, y, items)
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
                                  actionRouter.shell.dropVerdict(paths[0], destination) === "move")
    }

    /// §10.3: a drop on a tab moves the files into the folder that tab shows.
    /// A surface tab (overview or recycle bin) has no directory to take them,
    /// so it refuses instead of guessing one.
    function dropFilesOnTab(index, paths) {
        if (index < 0 || index >= actionRouter.shell.tabs.length)
            return
        const tab = actionRouter.shell.tabs[index]
        if (tab === null || !tab.folder || tab.listing.path === "")
            return
        actionRouter.shell.dropFilesOnPath(paths, tab.listing.path)
    }

    /// One entry point for the palette. It closes first, then the surface
    /// switch runs against a clean modal state (the palette itself is part of
    /// `modalOpen`).
    function handlePaletteActivation(kind, value) {
        if (kind === "command") {
            actionRouter.shell.runPaletteCommand(value)
            return
        }
        if (kind === "content-search") {
            actionRouter.shell.startContentSearch(value)
            return
        }
        if (kind === "overview") {
            actionRouter.shell.openOverview()
            return
        }
        if (kind === "trash") {
            actionRouter.shell.openTrash()
            return
        }
        if (kind === "navigate") {
            actionRouter.shell.navigate(value)
            return
        }
        if (kind === "file" || kind === "recent-file") {
            Workspace.openPath(value)
            return
        }
        if (kind === "path") {
            actionRouter.shell.navigate(value)
        }
    }

    /// The palette's command ids are deliberately action-shaped, not menu ids:
    /// they describe what the user asked for, so the same id keeps working if
    /// the menu grows another entry or moves a shortcut.
    function runPaletteCommand(id) {
        if (id === "overview")
            actionRouter.shell.openOverview()
        else if (id === "trash")
            actionRouter.shell.openTrash()
        else if (id === "new-tab")
            actionRouter.shell.addTabHere()
        else if (id === "new-window")
            actionRouter.shell.newWindowAt(actionRouter.shell.activePath)
        else if (id === "close-tab")
            actionRouter.shell.closeTab(actionRouter.shell.activeIndex)
        else if (id === "settings")
            actionRouter.shell.openSettingsTab()
        else if (id === "path-jump") {
            if (actionRouter.shell.folderActive)
                actionRouter.shell.beginPathEditing()
        } else if (id === "manage-workspaces") {
            actionRouter.shell.openWorkspaceManager()
        } else if (!actionRouter.shell.folderActive) {
            return
        } else if (id === "new-folder") {
            actionRouter.shell.promptCreateIn(actionRouter.shell.activePath, true)
        } else if (id === "new-file") {
            actionRouter.shell.promptCreateIn(actionRouter.shell.activePath, false)
        } else if (id === "rename") {
            const list = actionRouter.shell.splitActive && actionRouter.shell.splitFocused && actionRouter.shell.splitList !== null
                ? actionRouter.shell.splitList : actionRouter.fileList
            const path = list.currentPath()
            if (path !== "")
                actionRouter.shell.renameInList(list, path)
        } else if (id === "invert-selection") {
            if (actionRouter.shell.actionList !== null)
                actionRouter.shell.actionList.invertSelection()
        } else if (id === "select-by-type") {
            actionRouter.shell.openSelectFamilyMenu()
        } else if (id === "select-pattern") {
            actionRouter.shell.promptSelectPattern()
        } else if (id === "select-same-extension") {
            if (actionRouter.shell.actionList !== null) {
                const count = actionRouter.shell.actionList.selectSameExtension(actionRouter.shell.actionList.currentPath())
                actionRouter.toast.show(count > 0 ? qsTranslate("ShellWindow", "已选中 %n 项", "", count) : qsTranslate("ShellWindow", "没有匹配项"), false)
            }
        } else if (id === "select-files-only") {
            if (actionRouter.shell.actionList !== null) {
                const count = actionRouter.shell.actionList.selectFilesOnly()
                actionRouter.toast.show(count > 0 ? qsTranslate("ShellWindow", "已选中 %n 项", "", count) : qsTranslate("ShellWindow", "没有匹配项"), false)
            }
        } else if (id === "select-dirs-only") {
            if (actionRouter.shell.actionList !== null) {
                const count = actionRouter.shell.actionList.selectDirsOnly()
                actionRouter.toast.show(count > 0 ? qsTranslate("ShellWindow", "已选中 %n 项", "", count) : qsTranslate("ShellWindow", "没有匹配项"), false)
            }
        } else if (id === "trash-selection") {
            actionRouter.shell.requestTrash(actionRouter.shell.currentSelection())
        } else if (id === "copy") {
            Workspace.setClipboard("copy", actionRouter.shell.currentSelection())
        } else if (id === "cut") {
            Workspace.setClipboard("cut", actionRouter.shell.currentSelection())
        } else if (id === "paste") {
            Workspace.pasteInto(actionRouter.shell.activePath)
        } else if (id === "copy-path") {
            if (Workspace.copyText(actionRouter.shell.currentSelection().join("\n"))) {}
        } else if (id === "select-all") {
            actionRouter.fileList.selectAll()
        } else if (id === "refresh") {
            actionRouter.shell.activeTab.listing.reload()
        } else if (id === "go-up") {
            actionRouter.shell.goUp()
        } else if (id === "open-terminal") {
            actionRouter.shell.toggleTerminal()
        } else if (id === "toggle-favorite") {
            if (actionRouter.shell.activePath !== "")
                Workspace.addFavorite(actionRouter.shell.activePath)
        } else if (id === "toggle-split") {
            ExplorerPrefs.setBool("splitEnabled", !ExplorerPrefs.splitEnabled)
        } else if (id === "toggle-inspector") {
            actionRouter.shell.toggleInspector()
        } else if (id === "toggle-sidebar") {
            actionRouter.shell.toggleSidebar()
        } else if (id === "view-list") {
            ExplorerPrefs.setString("viewMode", "list")
        } else if (id === "view-grid") {
            ExplorerPrefs.setString("viewMode", "grid")
        } else if (id === "view-column") {
            ExplorerPrefs.setString("viewMode", "column")
        } else if (id === "zoom-in") {
            actionRouter.shell.zoomIconSize(8)
        } else if (id === "zoom-out") {
            actionRouter.shell.zoomIconSize(-8)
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
            actionRouter.shell.toggleColumn(id.substring(8))
        } else if (id === "extensions-toggle") {
            ExplorerPrefs.setBool("showExtensions", !ExplorerPrefs.showExtensions)
        } else if (id === "clear-tags") {
            TagStore.clearTags(actionRouter.shell.currentSelection())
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
            actionRouter.shell.toggleFlatten()
        } else if (id === "toggle-tree-in-list") {
            ExplorerPrefs.setBool("treeInList", !ExplorerPrefs.treeInList)
        } else if (id === "toggle-sync-browsing") {
            ExplorerPrefs.setBool("syncBrowsing", !ExplorerPrefs.syncBrowsing)
        } else if (id === "compare-directories") {
            actionRouter.shell.toggleCompareDirectories()
        } else if (id === "toggle-tab-lock") {
            actionRouter.shell.toggleTabLock(actionRouter.shell.activeIndex)
        } else if (id === "toggle-shelf") {
            actionRouter.shell.toggleShelf()
        } else if (id === "find-duplicates") {
            actionRouter.shell.openFindDuplicates("")
        } else if (id === "analyze-space") {
            actionRouter.shell.openSpaceAnalyzer("")
        } else if (id === "generate-checksums") {
            actionRouter.shell.openGenerateChecksums(undefined, "")
        } else if (id === "verify-checksum") {
            actionRouter.shell.openVerifyChecksum("")
        } else if (id === "compare-files") {
            actionRouter.shell.openCompareFiles(actionRouter.shell.shortcutSelection())
        } else if (id === "touch-entries") {
            const sel = actionRouter.shell.shortcutSelection()
            if (sel.length > 0 && !actionRouter.shell.remoteLocation)
                actionRouter.dialogs.openTouch(sel, actionRouter.shell.selectionHasDirectory())
        } else if (id === "create-link") {
            const sel = actionRouter.shell.shortcutSelection()
            actionRouter.dialogs.openCreateLink(sel.length === 1 ? sel[0] : "", actionRouter.shell.activePath)
        } else if (id === "compress-advanced") {
            const sel = actionRouter.shell.shortcutSelection()
            if (sel.length > 0 && !actionRouter.shell.remoteLocation)
                actionRouter.dialogs.openCompress(sel, actionRouter.shell.activePath, sel.length === 1 && !actionRouter.shell.selectionHasDirectory())
        } else if (id === "image-tools") {
            const sel = actionRouter.shell.shortcutSelection()
            if (actionRouter.shell.selectionAllImages(sel))
                actionRouter.dialogs.openImageTools(sel)
            else
                actionRouter.toast.show(qsTranslate("ShellWindow", "请先选择本地图片文件"), false)
        } else if (id === "split-file") {
            const sel = actionRouter.shell.shortcutSelection()
            if (sel.length === 1 && !actionRouter.shell.remoteLocation && !actionRouter.shell.selectionHasDirectory())
                actionRouter.dialogs.openSplit(sel[0], actionRouter.shell.activePath)
        }
    }

    /// A folded row runs the live delegate rather than a second copy of the
    /// action, so the bar and the menu cannot drift apart.
    function runToolbarExtra(id) {
        for (let index = 0; index < actionRouter.pathBar.extraToolbarRepeater.count; index += 1) {
            const loader = actionRouter.pathBar.extraToolbarRepeater.itemAt(index)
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
            actionRouter.shell.runToolbarExtra(id.substring(6))
        } else if (id === "refresh") {
            if (actionRouter.shell.activeTab !== null)
                actionRouter.shell.activeTab.listing.reload()
        } else if (id === "toggleHidden") {
            ExplorerPrefs.setBool("showHiddenFiles", !ExplorerPrefs.showHiddenFiles)
        } else if (id === "toggleSidebar") {
            actionRouter.shell.toggleSidebar()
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
            actionRouter.shell.openFiltersMenu()
        } else if (id === "findDuplicates") {
            actionRouter.shell.openFindDuplicates("")
        } else if (id === "analyzeSpace") {
            actionRouter.shell.openSpaceAnalyzer("")
        } else if (id === "toggleTreeInList") {
            ExplorerPrefs.setBool("treeInList", !ExplorerPrefs.treeInList)
        } else if (id === "toggleSyncBrowsing") {
            ExplorerPrefs.setBool("syncBrowsing", !ExplorerPrefs.syncBrowsing)
        } else if (id === "compareDirectories") {
            actionRouter.shell.toggleCompareDirectories()
        } else if (id === "manageWorkspaces") {
            actionRouter.shell.openWorkspaceManager()
        } else if (id === "settings") {
            actionRouter.shell.openSettingsTab()
        } else if (id === "checkUpdates") {
            actionRouter.dialogs.openUpdate()
        }
    }

    function acceptName(text) {
        const mode = actionRouter.shell.promptMode
        const path = actionRouter.shell.promptPath
        const template = actionRouter.shell.promptTemplate
        actionRouter.shell.promptMode = ""
        actionRouter.shell.promptTemplate = ""
        if (mode === "folder")
            Workspace.createFolder(path, text)
        else if (mode === "file") {
            ExplorerPrefs.recordFileExtension(text)
            Workspace.createFile(path, text)
        } else if (mode === "template") {
            ExplorerPrefs.recordFileExtension(text)
            Workspace.createFromTemplate(path, template, text)
        } else if (mode === "builtinTemplate") {
            ExplorerPrefs.recordFileExtension(text)
            Workspace.createFromBuiltinTemplate(path, template, text)
        } else if (mode === "rename")
            Workspace.renameEntry(path, text)
        else if (mode === "selectPattern") {
            const targetList = actionRouter.shell.contextList !== null ? actionRouter.shell.contextList : actionRouter.shell.actionList
            if (targetList !== null) {
                const count = targetList.selectByPattern(text)
                actionRouter.toast.show(count > 0 ? qsTranslate("ShellWindow", "已选中 %n 项", "", count) : qsTranslate("ShellWindow", "没有匹配项"), false)
            }
        }
        else if (mode === "saveSearch") {
            // The spec is one JSON object rather than ten arguments: the
            // preference setter takes a `SavedSearch`, and a spec that grows a
            // field later does not change the call.
            const spec = JSON.stringify({
                query: actionRouter.shell.searchQuery.trim(),
                mode: actionRouter.shell.searchMode,
                scope: actionRouter.shell.searchScope,
                typeId: actionRouter.shell.searchType,
                kind: actionRouter.shell.searchKind,
                modified: actionRouter.shell.searchModified,
                size: actionRouter.shell.searchSize,
                regex: actionRouter.shell.searchRegex,
                caseSensitive: actionRouter.shell.searchCase,
                filter: actionRouter.shell.searchFilter
            })
            if (ExplorerPrefs.saveSearch(text, spec))
                actionRouter.toast.show(qsTranslate("ShellWindow", "已保存搜索“%1”").arg(text), false)
            else
                actionRouter.toast.show(qsTranslate("ShellWindow", "无法保存搜索"), true)
        }
    }

    function showRowMenu(path, isDir, x, y) {
        actionRouter.shell.openRowMenu(null, null, path, isDir, x, y)
    }

    function showSplitRowMenu(path, isDir, x, y) {
        actionRouter.shell.openRowMenu(actionRouter.shell.splitTab, actionRouter.shell.splitList, path, isDir, x, y)
    }

    function openRowMenu(paneTab, paneList, path, isDir, x, y) {
        actionRouter.shell.contextTab = paneTab
        actionRouter.shell.contextList = paneList
        actionRouter.shell.contextPath = path
        actionRouter.shell.contextIsDir = isDir
        actionRouter.shell.contextKind = "row"
        actionRouter.shell.contextBackgroundPath = ""
        actionRouter.shell.rowMenuMore = false
        // Discovery runs off the Qt thread. The rows already in the model are
        // drawn at once, and `onShellCommandRevisionChanged` swaps in the fresh
        // answer without moving the panel.
        actionRouter.shellCommands.load(actionRouter.shell.currentSelection(), path)
        if (Qt.platform.os === "windows" && path !== "" && !isDir
                && !actionRouter.shell.rowMenuRemote())
            actionRouter.openWithApps.load(path)
        actionRouter.menu.openAt(x, y, actionRouter.shell.rowMenuItems(), actionRouter.shell.rowQuickMenuItems())
    }

    function openFindDuplicates(directory) {
        const targetDir = directory !== undefined && directory !== ""
            ? directory : actionRouter.shell.activeDirectory()
        if (targetDir === "" || actionRouter.shell.remoteLocation || actionRouter.shell.isRemotePath(targetDir)) {
            actionRouter.toast.show(qsTranslate("ShellWindow", "查找重复文件仅支持本地目录"), true)
            return
        }
        actionRouter.dialogs.openDuplicateFinder(targetDir)
    }

    function openSpaceAnalyzer(directory) {
        const targetDir = directory !== undefined && directory !== ""
            ? directory : actionRouter.shell.activeDirectory()
        if (targetDir === "" || actionRouter.shell.isRemotePath(targetDir)) {
            actionRouter.toast.show(qsTranslate("ShellWindow", "空间占用分析仅支持本地磁盘或文件夹"), true)
            return
        }
        actionRouter.dialogs.openSpaceAnalyzer(targetDir)
    }

    function openWorkspaceManager() {
        actionRouter.dialogs.openWorkspaceManager()
    }

    /// The one path for the "属性" verb. The built-in sheet is the default;
    /// the native Windows property sheet is opt-in from settings and falls
    /// back to the built-in sheet when the shell has nothing to show.
    function openProperties(path) {
        if (path === undefined || path === null || path === "")
            return
        if (ExplorerPrefs.nativeProperties && Workspace.showNativeProperties(path))
            return
        actionRouter.dialogs.openProperties(path)
    }

    function openGenerateChecksums(paths, directory) {
        const list = paths !== undefined ? paths : actionRouter.shell.shortcutSelection()
        if (list.length === 0) {
            actionRouter.toast.show(qsTranslate("ShellWindow", "请先选择要计算校验和的文件或文件夹"), true)
            return
        }
        const dir = directory !== undefined && directory !== ""
            ? directory : actionRouter.shell.activeDirectory()
        if (dir === "" || actionRouter.shell.remoteLocation || actionRouter.shell.isRemotePath(dir)) {
            actionRouter.toast.show(qsTranslate("ShellWindow", "校验清单仅支持本地文件"), true)
            return
        }
        actionRouter.dialogs.openChecksumGenerate(list, dir)
    }

    function openVerifyChecksum(path) {
        const sel = path !== undefined && path !== ""
            ? path : (actionRouter.shell.shortcutSelection().length === 1 ? actionRouter.shell.shortcutSelection()[0] : "")
        if (sel === "" || actionRouter.shell.remoteLocation || actionRouter.shell.isRemotePath(sel)
                || !Workspace.isChecksumManifest(sel)) {
            actionRouter.toast.show(qsTranslate("ShellWindow", "请选择一个本地 .sha256 / .md5 / .sha1 清单文件"), true)
            return
        }
        actionRouter.dialogs.openChecksumVerify(sel)
    }

    /// The ancestors the breadcrumb bar folded into its `…`. The bar draws the
    /// button; the menu is the window's, the way every other menu here is.
    /// `split` says which pane the chosen ancestor belongs to, because the two
    /// panes keep separate trails.
    function openBreadcrumbMenu(x, y, names, paths, split) {
        actionRouter.shell.expandedCrumbPath = ""
        actionRouter.shell.contextKind = "breadcrumb"
        const items = []
        for (let index = 0; index < paths.length; index += 1)
            items.push({ id: "crumb:" + paths[index], label: names[index] })
        if (items.length === 0)
            return
        actionRouter.shell.contextTab = split ? actionRouter.shell.splitTab : null
        actionRouter.menu.openAt(x, y, items)
    }

    /// A segment's `>` lists the subdirectories inside it and flips to `⌄`
    /// while open.
    function openCrumbChildrenMenu(x, y, path, split) {
        actionRouter.shell.expandedCrumbPath = ""
        if (!path || path === "")
            return
        const names = Workspace.subdirectories(path)
        if (names.length === 0) {
            actionRouter.toast.show(qsTranslate("ShellWindow", "这个位置没有子目录"), false)
            return
        }
        actionRouter.shell.contextKind = "breadcrumb"
        actionRouter.shell.contextTab = split ? actionRouter.shell.splitTab : null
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
        actionRouter.shell.expandedCrumbSplit = split
        actionRouter.shell.expandedCrumbPath = path
        actionRouter.menu.openAt(x, y, items)
    }

    /// A right-click anywhere on the breadcrumb bar. The trail is the folder
    /// itself, so the menu acts on that path rather than on an entry inside it:
    /// copy its path or name, open a terminal there, or turn the bar into the
    /// path editor. `split` says which pane's trail was clicked; only the
    /// primary bar has an editor to open.
    function openBreadcrumbBarMenu(x, y, split) {
        const tab = split ? actionRouter.shell.splitTab : actionRouter.shell.activeTab
        if (tab === null)
            return
        const path = tab.listing.path
        if (path === "")
            return
        const names = tab.listing.breadcrumbNames
        actionRouter.shell.contextKind = "breadcrumbBar"
        actionRouter.shell.contextTab = split ? tab : null
        actionRouter.shell.contextList = null
        actionRouter.shell.contextPath = path
        actionRouter.shell.contextName = names.length > 0 ? names[names.length - 1] : path
        actionRouter.shell.contextIsDir = true
        const remote = tab.listing.remote || actionRouter.shell.isRemotePath(path)
        actionRouter.menu.openAt(x, y, actionRouter.menuBuilder.breadcrumbBarMenuItems(remote, split), [], true)
    }

    function requestTrashRestoreTo(ids) {
        if (!ids || ids.length === 0)
            return
        actionRouter.shell.pendingTrashRestoreIds = ids.slice(0)
        if (Qt.platform.os === "linux") {
            actionRouter.dialogs.pick({
                mode: "folder",
                title: qsTranslate("ShellWindow", "选择还原目标文件夹"),
                startFolder: Workspace.homeDirectory
            }, function (path) {
                const chosen = actionRouter.shell.pendingTrashRestoreIds
                actionRouter.shell.pendingTrashRestoreIds = []
                if (path !== "" && chosen.length > 0)
                    Workspace.restoreTrashEntriesTo(chosen, path)
            })
            return
        }
        actionRouter.trashRestoreFolderDialog.open()
    }

    function showTrashRowMenu(id, originalParent, x, y) {
        actionRouter.shell.contextKind = "trash"
        actionRouter.shell.contextTrashId = id
        actionRouter.shell.contextTrashParent = originalParent
        actionRouter.menu.openAt(x, y, actionRouter.menuBuilder.trashRowMenuItems(originalParent), [], true)
    }

    function showEmptyMenu(x, y) {
        actionRouter.shell.openEmptyMenu(null, null, x, y)
    }

    function showSplitEmptyMenu(x, y) {
        actionRouter.shell.openEmptyMenu(actionRouter.shell.splitTab, actionRouter.shell.splitList, x, y)
    }

    function openEmptyMenu(paneTab, paneList, x, y) {
        actionRouter.shell.contextKind = "empty"
        actionRouter.shell.contextTab = paneTab
        actionRouter.shell.contextList = paneList
        actionRouter.shell.contextPath = ""
        actionRouter.shell.contextIsDir = true
        const panePath = paneTab !== null ? paneTab.listing.path : actionRouter.shell.activePath
        const remote = paneTab !== null
            ? (paneTab.listing.remote || actionRouter.shell.isRemotePath(panePath))
            : actionRouter.shell.remoteLocation
        const isArchive = /^archive:/i.test(panePath)
        const writableArchive = isArchive && Workspace.isWritableArchive(panePath)
        actionRouter.shell.contextBackgroundPath = panePath
        actionRouter.shell.contextBackgroundReadOnly = (remote && !isArchive)
            || (isArchive && !writableArchive)
            || (!remote && !isArchive && Workspace.isReadOnlyPath(panePath))
        // The installed apps' `Directory\Background` commands belong to this
        // surface, not to the last row that was right-clicked. They arrive
        // asynchronously; the revision hook rebuilds this menu in place.
        if (!actionRouter.shell.isRemotePath(panePath) && !isArchive)
            actionRouter.shellCommands.loadBackground(panePath)
        else
            actionRouter.shellCommands.clear()
        actionRouter.menu.openAt(x, y, actionRouter.shell.emptyMenuItems(actionRouter.shell.contextBackgroundReadOnly))
    }

    function emptyMenuItems(readOnlyPane) {
        return actionRouter.menuBuilder.emptyMenuItems(readOnlyPane)
    }

    function showSidebarMenu(kind, path, device, mounted, removable, x, y) {
        actionRouter.shell.contextBackgroundPath = ""
        if (kind === "volume") {
            actionRouter.menu.openAt(x, y, actionRouter.menuBuilder.sidebarVolumeMenuItems(path, mounted, removable))
            actionRouter.shell.contextPath = path
            actionRouter.shell.contextDevice = device !== undefined ? device : ""
            actionRouter.shell.contextIsDir = true
            actionRouter.shell.contextKind = "sidebar"
            actionRouter.shell.contextTab = null
            actionRouter.shell.contextList = null
            return
        }
        actionRouter.shell.contextKind = "sidebar"
        actionRouter.shell.contextTab = null
        actionRouter.shell.contextList = null
        actionRouter.shell.contextPath = path
        actionRouter.shell.contextDevice = ""
        actionRouter.shell.contextIsDir = true
        if (kind === "connection" || kind === "cloud") {
            actionRouter.menu.openAt(x, y, actionRouter.menuBuilder.sidebarConnectionMenuItems(kind))
            return
        }
        // Place rows carry their icon name after `place:`; the menu needs the
        // kind itself so it can offer "hide" and the model can resolve it back.
        const placeKind = kind.indexOf("place:") === 0
            ? kind.substring("place:".length) : ""
        const rowKind = placeKind !== "" ? "place" : kind
        actionRouter.menu.openAt(x, y, actionRouter.menuBuilder.sidebarPlaceMenuItems(rowKind, placeKind, path))
    }

    /// Forgets which entry the menu was opened on. Every action that reaches
    /// the window through the menu ends here, including the ones that only
    /// needed the path for a moment.
    function clearContext() {
        actionRouter.shell.contextTab = null
        actionRouter.shell.contextList = null
        actionRouter.shell.contextKind = ""
        actionRouter.shell.contextName = ""
        actionRouter.shell.contextDevice = ""
        actionRouter.shell.expandedCrumbPath = ""
    }

    /// The action bar's verbs, on the live selection rather than on a menu's
    /// captured target: the bar describes what is selected right now, and a
    /// click that opened a menu a moment ago must not redirect it. The long
    /// tail stays in the context menu; this runs only what the footer shows.
    function runActionBarAction(id) {
        const list = actionRouter.shell.actionList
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
                actionRouter.dialogs.openBulkRename(paths)
            else
                actionRouter.shell.renameInList(list, first)
            break
        case "trash":
            actionRouter.shell.requestTrash(paths)
            break
        case "moveTo":
            actionRouter.dialogs.openMoveTo(!many && firstIsDir ? first : directory, paths)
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
                if (!actionRouter.shell.sidebarShown)
                    actionRouter.shell.setSidebarVisible(true)
                actionRouter.toast.show(qsTranslate("ShellWindow", "已加入暂存篮（%1 项）").arg(paths.length), false)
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
        const list = actionRouter.shell.actionList
        if (list === null)
            return
        const paths = list.selectedPathList()
        if (paths.length === 0)
            return
        const model = list.selectionModel(paths)
        const index = list.selectionIndex(model, paths[0])
        actionRouter.shell.contextTab = actionRouter.shell.splitList !== null && list === actionRouter.shell.splitList
            ? actionRouter.shell.splitTab : actionRouter.shell.activeTab
        actionRouter.shell.contextList = list
        actionRouter.shell.contextPath = paths[0]
        actionRouter.shell.contextIsDir = model !== null && model !== undefined
            && index >= 0 && model.isDirectoryAt(index)
        actionRouter.shell.contextKind = "row"
        actionRouter.shell.contextBackgroundPath = ""
        actionRouter.shell.rowMenuMore = false
        if (kind === "tags") {
            actionRouter.menu.openAt(x, y, actionRouter.menuBuilder.tagSubmenu())
            return
        }
        actionRouter.shellCommands.load(actionRouter.shell.currentSelection(), paths[0])
        actionRouter.menu.openAt(x, y, actionRouter.shell.rowMenuItems(), actionRouter.shell.rowQuickMenuItems())
    }

    function openNewMenu(x: real, y: real): void {
        actionRouter.shell.contextTab = actionRouter.shell.activeTab
        actionRouter.shell.contextList = actionRouter.shell.actionList
        actionRouter.shell.contextKind = "empty"
        actionRouter.shell.contextBackgroundPath = actionRouter.shell.activePath
        actionRouter.shell.contextBackgroundReadOnly = actionRouter.shell.remoteLocation
        const items = [
            { id: "newFolder", glyph: "folder", label: qsTranslate("ShellWindow", "新建文件夹"),
              enabled: actionRouter.shell.folderActive && !actionRouter.shell.remoteLocation,
              shortcut: actionRouter.shell.chord("Mod+Shift+N") },
            { id: "newFile", glyph: "file", label: qsTranslate("ShellWindow", "新建文件"),
              enabled: actionRouter.shell.folderActive && !actionRouter.shell.remoteLocation },
            { id: "newFromTemplate", glyph: "file", label: qsTranslate("ShellWindow", "从模板新建"),
              enabled: actionRouter.shell.folderActive && !actionRouter.shell.remoteLocation,
              submenu: actionRouter.shell.templateSubmenu() },
            { id: "createLink", glyph: "link", label: qsTranslate("ShellWindow", "创建链接…"),
              enabled: actionRouter.shell.folderActive && !actionRouter.shell.remoteLocation },
            { separator: true },
            { id: "newTab", glyph: "plus", label: qsTranslate("ShellWindow", "新建标签页"),
              shortcut: actionRouter.shell.shortcutDisplay("app.newTab") },
            { id: "connectNetwork", glyph: "network", label: qsTranslate("ShellWindow", "连接网络存储…") }
        ]
        actionRouter.newMenu.openAt(x, y, items)
    }

    function runMenuAction(id) {
        if (id.indexOf("context:") === 0) {
            Workspace.invokeContextAction(id.substring("context:".length),
                                          actionRouter.shell.currentSelection())
            actionRouter.shell.clearContext()
            return
        }
        if (id.indexOf("customAction:") === 0) {
            Workspace.runCustomAction(id.substring("customAction:".length),
                                      actionRouter.shell.currentSelection(), actionRouter.shell.contextDirectory())
            actionRouter.shell.clearContext()
            return
        }
        const path = actionRouter.shell.contextPath
        const isDir = actionRouter.shell.contextIsDir
        // A folded ancestor carries its destination in the id: the menu is
        // rebuilt from whatever the bar hid, so there is no state to look up.
        if (id.indexOf("crumb:") === 0) {
            actionRouter.shell.navigatePane(actionRouter.shell.contextTab, id.substring("crumb:".length))
            actionRouter.shell.clearContext()
            return
        }
        // The installed apps' commands carry their own id after the prefix;
        // the selection captured by the menu is what they run on.
        if (id.indexOf("shell:") === 0) {
            // A background command's item is the folder itself: the menu's
            // target row does not exist there.
            const selection = actionRouter.shell.contextKind === "empty"
                ? [actionRouter.shell.contextBackgroundPath] : actionRouter.shell.currentSelection()
            Workspace.invokeShellCommand(id.substring("shell:".length), selection)
            actionRouter.shell.clearContext()
            return
        }
        if (id.indexOf("hidePlace:") === 0) {
            Workspace.hidePlace(id.substring("hidePlace:".length))
            actionRouter.shell.clearContext()
            return
        }
        // The templates submenu carries the template path in the id; the menu
        // has no per-row state once it is open.
        if (id.indexOf("template:") === 0) {
            actionRouter.shell.promptFromTemplate(id.substring("template:".length))
            actionRouter.shell.clearContext()
            return
        }
        if (id.indexOf("builtinTemplate:") === 0) {
            actionRouter.shell.promptFromBuiltinTemplate(id.substring("builtinTemplate:".length))
            actionRouter.shell.clearContext()
            return
        }
        if (id === "openTemplates") {
            Workspace.openTemplatesDirectory()
            actionRouter.shell.clearContext()
            return
        }
        if (id === "chooseTemplates") {
            actionRouter.shell.clearContext()
            actionRouter.shell.chooseTemplatesFolder()
            return
        }
        if (id === "templateNone") {
            actionRouter.shell.clearContext()
            return
        }
        // The palette's type menu: the id says which family, because the menu
        // itself carries no state once it is open.
        if (id.indexOf("family:") === 0) {
            const list = actionRouter.shell.actionList
            if (list !== null) {
                const count = list.selectFamily(id.substring("family:".length))
                if (count === 0)
                    actionRouter.toast.show(qsTranslate("ShellWindow", "没有这类文件"), false)
            }
            actionRouter.shell.clearContext()
            return
        }
        // The tag submenu toggles one tag over the captured selection.
        if (id.indexOf("tag:") === 0) {
            const tag = id.substring("tag:".length)
            const paths = actionRouter.shell.currentSelection()
            if (tag === "__clear")
                TagStore.clearTags(paths)
            else if (tag !== "none")
                TagStore.toggleTag(paths, tag)
            actionRouter.shell.clearContext()
            return
        }
        // The open-with submenu carries the handler's executable path in the
        // id; the menu has no per-row state once it is open.
        if (id.indexOf("openWithApp:") === 0) {
            Workspace.openWithApp(path, id.substring("openWithApp:".length), false)
            actionRouter.shell.clearContext()
            return
        }
        // The row menu's second page: the same panel, different rows, at the
        // coordinates it already occupies.
        if (id === "moreMenu") {
            actionRouter.shell.rowMenuMore = true
            actionRouter.menu.openAt(actionRouter.menu.openX, actionRouter.menu.openY, actionRouter.shell.rowMoreMenuItems(), [])
            return
        }
        if (id === "menuBack") {
            actionRouter.shell.rowMenuMore = false
            actionRouter.menu.openAt(actionRouter.menu.openX, actionRouter.menu.openY, actionRouter.shell.rowMenuItems(), actionRouter.shell.rowQuickMenuItems())
            return
        }
        if (id.indexOf("tabSwitch:") === 0) {
            const targetIndex = parseInt(id.substring("tabSwitch:".length), 10)
            if (!isNaN(targetIndex) && targetIndex >= 0 && targetIndex < actionRouter.shell.tabs.length)
                actionRouter.shell.activeIndex = targetIndex
            actionRouter.shell.clearContext()
            return
        }
        if (id === "tabNew") {
            actionRouter.shell.addTabHere()
            actionRouter.shell.clearContext()
            return
        }
        switch (id) {
        case "open":
            if (isDir)
                actionRouter.shell.navigatePane(actionRouter.shell.contextTab, path)
            else if (!actionRouter.shell.rowMenuRemote() && Workspace.isBrowsableArchive(path))
                actionRouter.shell.navigatePane(actionRouter.shell.contextTab, "archive:" + path + "!")
            else
                Workspace.openPath(path)
            break
        case "openTab":
            actionRouter.shell.addTab(!isDir && !actionRouter.shell.rowMenuRemote() && Workspace.isBrowsableArchive(path)
                ? "archive:" + path + "!" : path)
            break
        case "openWindow":
            actionRouter.shell.newWindowAt(!isDir && !actionRouter.shell.rowMenuRemote() && Workspace.isBrowsableArchive(path)
                ? "archive:" + path + "!" : path)
            break
        case "reveal":
            // A row menu reveals the whole selection; other menus address the
            // one row they name.
            Workspace.revealPaths(actionRouter.shell.contextKind === "row" ? actionRouter.shell.currentSelection() : [path])
            break
        case "openWith":
            if (Workspace.openWithPickerSupported) {
                actionRouter.dialogs.openOpenWith(path)
            } else {
                // Windows: the native dialog also owns the association UI.
                Workspace.openWith(path)
            }
            break
        case "openWithMore":
            Workspace.openWith(path)
            break
        case "terminal":
            Workspace.openTerminal(path !== "" ? path : actionRouter.shell.contextDirectory())
            break
        case "preview":
            actionRouter.shell.togglePreview(path)
            break
        case "copyPath":
            if (Workspace.copyText(path))
                actionRouter.toast.show(qsTranslate("ShellWindow", "已复制路径"), false)
            else
                actionRouter.toast.show(qsTranslate("ShellWindow", "无法写入剪贴板"), true)
            break
        case "share":
            actionRouter.shell.shareSelection()
            break
        case "copyName":
            if (Workspace.copyText(actionRouter.shell.contextName))
                actionRouter.toast.show(qsTranslate("ShellWindow", "已复制名称"), false)
            else
                actionRouter.toast.show(qsTranslate("ShellWindow", "无法写入剪贴板"), true)
            break
        case "editPath":
            actionRouter.shell.beginPathEditing()
            break
        case "moveTo":
            actionRouter.dialogs.openMoveTo(actionRouter.shell.contextDirectory(), actionRouter.shell.currentSelection())
            break
        case "addToShelf":
            if (!actionRouter.shell.rowMenuRemote()) {
                const chosen = actionRouter.shell.currentSelection()
                if (chosen.length > 0) {
                    ShelfStore.addPaths(chosen)
                    if (!actionRouter.shell.sidebarShown)
                        actionRouter.shell.setSidebarVisible(true)
                    actionRouter.toast.show(qsTranslate("ShellWindow", "已加入暂存篮（%1 项）").arg(chosen.length), false)
                }
            }
            break
        case "toggleFlatten":
            actionRouter.shell.toggleFlatten()
            break
        case "bulkRename":
            actionRouter.dialogs.openBulkRename(actionRouter.shell.currentSelection())
            break
        case "fileLocksmith":
            actionRouter.dialogs.openLocksmith(actionRouter.shell.currentSelection())
            break
        case "properties":
            actionRouter.shell.openProperties(path)
            break
        case "copy":
            Workspace.setClipboard("copy", actionRouter.shell.currentSelection())
            break
        case "cut":
            Workspace.setClipboard("cut", actionRouter.shell.currentSelection())
            break
        case "paste":
            Workspace.pasteInto(isDir && path !== "" ? path : actionRouter.shell.contextDirectory())
            break
        case "pasteShortcut":
            Workspace.pasteShortcutInto(isDir && path !== "" ? path : actionRouter.shell.contextDirectory())
            break
        case "createShortcut":
            Workspace.createShortcuts(actionRouter.shell.currentSelection(), actionRouter.shell.contextDirectory())
            break
        case "duplicate":
            Workspace.duplicateEntries(actionRouter.shell.currentSelection())
            break
        case "compressZip":
            actionRouter.shell.startCompress("zip", false)
            break
        case "compressZipEncrypted":
            actionRouter.shell.startCompress("zip", true)
            break
        case "compressTar":
            actionRouter.shell.startCompress("tar", false)
            break
        case "compressTarGz":
            actionRouter.shell.startCompress("tar.gz", false)
            break
        case "compressTarZst":
            actionRouter.shell.startCompress("tar.zst", false)
            break
        case "compressTarXz":
            actionRouter.shell.startCompress("tar.xz", false)
            break
        case "compressTarBz2":
            actionRouter.shell.startCompress("tar.bz2", false)
            break
        case "compressAdvanced":
            actionRouter.dialogs.openCompress(actionRouter.shell.currentSelection(), actionRouter.shell.contextDirectory(),
                                 actionRouter.shell.currentSelection().length === 1 && !actionRouter.shell.selectionHasDirectory())
            break
        case "compareFiles":
            actionRouter.shell.openCompareFiles(actionRouter.shell.currentSelection())
            break
        case "touchEntries":
            actionRouter.dialogs.openTouch(actionRouter.shell.currentSelection(), actionRouter.shell.selectionHasDirectory())
            break
        case "createLink":
            actionRouter.dialogs.openCreateLink(actionRouter.shell.contextPath !== "" ? actionRouter.shell.contextPath : "",
                                   actionRouter.shell.contextDirectory())
            break
        case "imgRotateCw":
            FileToolsBridge.rotateImages(actionRouter.shell.currentSelection(), 90)
            break
        case "imgRotateCcw":
            FileToolsBridge.rotateImages(actionRouter.shell.currentSelection(), -90)
            break
        case "imgRotate180":
            FileToolsBridge.rotateImages(actionRouter.shell.currentSelection(), 180)
            break
        case "imgBatchConvert":
            actionRouter.dialogs.openImageTools(actionRouter.shell.currentSelection())
            break
        case "imgStripExif":
            FileToolsBridge.stripExif(actionRouter.shell.currentSelection())
            break
        case "splitFile":
            actionRouter.dialogs.openSplit(path, actionRouter.shell.contextDirectory())
            break
        case "combineFile":
            actionRouter.dialogs.openCombine(path)
            break
        case "compress7z":
            actionRouter.shell.startCompress("7z", false)
            break
        case "compress7zEncrypted":
            actionRouter.shell.startCompress("7z", true)
            break
        case "extractHere":
            actionRouter.shell.startExtract(path)
            break
        case "extractTo":
            actionRouter.shell.startExtractTo(path)
            break
        case "rename":
            actionRouter.shell.renameInList(actionRouter.shell.contextList, path)
            break
        case "ejectDrive":
            Workspace.ejectDrive(path)
            break
        case "unmountDrive":
            Workspace.unmountDrive(path)
            break
        case "mountDrive":
            Workspace.mountDrive(actionRouter.shell.contextDevice !== "" ? actionRouter.shell.contextDevice : path)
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
            Workspace.measureFolders(actionRouter.shell.currentSelection())
            break
        case "compareHashes":
            Workspace.compareHashes(actionRouter.shell.currentSelection())
            break
        case "findDuplicates":
            actionRouter.shell.openFindDuplicates(actionRouter.shell.contextDirectory())
            break
        case "analyzeSpace":
            actionRouter.shell.openSpaceAnalyzer(actionRouter.shell.contextIsDir && path !== "" ? path : actionRouter.shell.contextDirectory())
            break
        case "generateChecksums":
            actionRouter.shell.openGenerateChecksums(actionRouter.shell.currentSelection(), actionRouter.shell.contextDirectory())
            break
        case "verifyChecksum":
            actionRouter.shell.openVerifyChecksum(path)
            break
        case "tabDuplicate":
            actionRouter.shell.duplicateTab(actionRouter.shell.tabMenuIndex)
            break
        case "tabPin":
            actionRouter.shell.toggleTabPin(actionRouter.shell.tabMenuIndex)
            break
        case "tabLockRoot":
            actionRouter.shell.toggleTabLock(actionRouter.shell.tabMenuIndex)
            break
        case "tabGoLockedRoot":
            if (actionRouter.shell.tabMenuIndex >= 0 && actionRouter.shell.tabMenuIndex < actionRouter.shell.tabs.length
                    && actionRouter.shell.tabs[actionRouter.shell.tabMenuIndex] !== null)
                actionRouter.shell.tabs[actionRouter.shell.tabMenuIndex].goLockedRoot()
            break
        case "tabClose":
            actionRouter.shell.closeTab(actionRouter.shell.tabMenuIndex)
            break
        case "tabCloseOthers":
            actionRouter.shell.closeOtherTabs(actionRouter.shell.tabMenuIndex)
            break
        case "tabCloseLeft":
            actionRouter.shell.closeTabsBeside(actionRouter.shell.tabMenuIndex, -1)
            break
        case "tabCloseRight":
            actionRouter.shell.closeTabsBeside(actionRouter.shell.tabMenuIndex, 1)
            break
        case "tabReopen":
            actionRouter.shell.reopenClosedTab()
            break
        case "toggleSystemTitlebar":
            Appearance.chooseSystemTitlebar(!Appearance.systemTitlebar)
            break
        case "favorite":
            Workspace.addFavorite(path)
            break
        case "removeFavorite":
            Workspace.removeFavorite(path)
            break
        case "editConnection":
            actionRouter.shell.openEditConnectionDialog(path)
            break
        case "removeConnection":
            Workspace.deleteConnection(path)
            break
        case "removeCloud":
            Workspace.deleteCloudAccount(path)
            break
        case "trash":
            actionRouter.shell.requestTrash(actionRouter.shell.currentSelection())
            break
        case "remoteDelete":
            actionRouter.shell.requestRemoteDelete(actionRouter.shell.currentSelection())
            break
        case "delete":
            actionRouter.shell.requestPermanentDelete(actionRouter.shell.currentSelection())
            break
        case "newFolder":
            actionRouter.shell.promptCreate(true)
            break
        case "newFile":
            actionRouter.shell.promptCreate(false)
            break
        case "selectAll":
            if (actionRouter.shell.contextList !== null)
                actionRouter.shell.contextList.selectAll()
            else if (actionRouter.shell.actionList !== null)
                actionRouter.shell.actionList.selectAll()
            break
        case "invertSelection":
            if (actionRouter.shell.contextList !== null)
                actionRouter.shell.contextList.invertSelection()
            else if (actionRouter.shell.actionList !== null)
                actionRouter.shell.actionList.invertSelection()
            break
        case "selectPattern":
            actionRouter.shell.promptSelectPattern()
            break
        case "selectSameExtension": {
            const targetList = actionRouter.shell.contextList !== null ? actionRouter.shell.contextList : actionRouter.shell.actionList
            if (targetList !== null) {
                const count = targetList.selectSameExtension(path !== "" ? path : targetList.currentPath())
                actionRouter.toast.show(count > 0 ? qsTranslate("ShellWindow", "已选中 %n 项", "", count) : qsTranslate("ShellWindow", "没有匹配项"), false)
            }
            break
        }
        case "selectFilesOnly": {
            const targetList = actionRouter.shell.contextList !== null ? actionRouter.shell.contextList : actionRouter.shell.actionList
            if (targetList !== null) {
                const count = targetList.selectFilesOnly()
                actionRouter.toast.show(count > 0 ? qsTranslate("ShellWindow", "已选中 %n 项", "", count) : qsTranslate("ShellWindow", "没有匹配项"), false)
            }
            break
        }
        case "selectDirsOnly": {
            const targetList = actionRouter.shell.contextList !== null ? actionRouter.shell.contextList : actionRouter.shell.actionList
            if (targetList !== null) {
                const count = targetList.selectDirsOnly()
                actionRouter.toast.show(count > 0 ? qsTranslate("ShellWindow", "已选中 %n 项", "", count) : qsTranslate("ShellWindow", "没有匹配项"), false)
            }
            break
        }
        case "refresh":
            if (actionRouter.shell.contextTab !== null)
                actionRouter.shell.contextTab.listing.reload()
            else if (actionRouter.shell.activeTab !== null)
                actionRouter.shell.activeTab.listing.reload()
            break
        case "trashRestore":
            actionRouter.shell.restoreTrash(actionRouter.shell.trashTargetIds())
            break
        case "trashRestoreTo":
            actionRouter.shell.requestTrashRestoreTo(actionRouter.shell.trashTargetIds())
            break
        case "trashOpenOriginal":
            if (actionRouter.shell.contextTrashParent !== "")
                actionRouter.shell.navigate(actionRouter.shell.contextTrashParent)
            break
        case "trashPurge":
            actionRouter.shell.requestTrashPurge(actionRouter.shell.trashTargetIds())
            break
        }
        actionRouter.shell.clearContext()
    }

    function reloadAfterOperation(kind, focus) {
        if (actionRouter.shell.activeTab === null)
            return
        const trashKinds = ["trash", "restore_trash", "purge_trash", "empty_trash"]
        // The sidebar shows the bin's item count too, so the model has to be
        // re-read after a trash operation even while another folder is on
        // screen.
        if (trashKinds.indexOf(kind) >= 0)
            actionRouter.trashModel.refresh()
        const reloadKinds = ["create", "rename", "trash", "delete", "copy", "move",
                             "duplicate", "shortcut", "compress", "extract", "undo", "redo",
                             "properties", "contextReload"]
        if (reloadKinds.indexOf(kind) < 0)
            return
        actionRouter.shell.activeTab.listing.reload()
        if (actionRouter.shell.splitTab !== null)
            actionRouter.shell.splitTab.listing.reload()
        if (focus !== "") {
            actionRouter.fileList.focusPath(focus)
            // §7.1.7: the row a creation just landed on keeps one beat of
            // highlight. A rename is not a new row, so it only takes focus.
            if (kind === "create")
                actionRouter.fileList.flashRow(focus)
        }
    }

    function modalClosed() {
        Qt.callLater(function () {
            if (actionRouter.shell.modalOpen)
                return
            // "Edit path" opened the editor from the bar's menu. The menu is
            // gone by now, so the field can take the caret that would otherwise
            // fall through to the listing below.
            if (actionRouter.shell.pathEditing) {
                actionRouter.pathBar.locator.focusAddress()
                return
            }
            if (actionRouter.shell.overviewActive)
                actionRouter.overviewView.takeFocus()
            else if (actionRouter.shell.trashActive)
                actionRouter.trashView.takeFocus()
            else if (actionRouter.shell.settingsActive)
                actionRouter.settingsView.takeFocus()
            else if (actionRouter.shell.splitActive && actionRouter.shell.splitFocused && actionRouter.shell.splitList !== null)
                actionRouter.shell.splitList.takeFocus()
            else
                actionRouter.fileList.takeFocus()
        })
    }

    function openSystemTerminal(path) {
        if (actionRouter.shell.remoteLocation) {
            actionRouter.toast.show(qsTranslate("ShellWindow", "终端只能打开本地目录"), false)
            return
        }
        const target = path !== "" ? path : actionRouter.shell.activePath
        if (target !== "")
            Workspace.openTerminal(target)
    }

    function toggleTerminal() {
        if (!actionRouter.shell.folderActive)
            return
        if (actionRouter.shell.remoteLocation) {
            actionRouter.toast.show(qsTranslate("ShellWindow", "终端只能打开本地目录"), false)
            return
        }
        actionRouter.shell.terminalActive = !actionRouter.shell.terminalActive
        if (actionRouter.shell.terminalActive) {
            actionRouter.shell.terminalLoaded = true
            Qt.callLater(actionRouter.shell.focusTerminalPanel)
        } else if (actionRouter.shell.trashActive) {
            actionRouter.trashView.takeFocus()
        } else {
            actionRouter.fileList.takeFocus()
        }
    }

    function focusTerminalPanel() {
        const panel = actionRouter.terminalLoader.item as TerminalPanel
        if (panel !== null)
            panel.focusTerminal()
    }

    function jumpTerminalToFolder() {
        const panel = actionRouter.terminalLoader.item as TerminalPanel
        if (panel !== null)
            panel.jumpToFolder()
    }
}
