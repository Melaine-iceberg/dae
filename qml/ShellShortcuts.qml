pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// Window-level keyboard shortcuts and Escape routing extracted from `ShellWindow.qml`.
Item {
    id: shortcuts

    width: 0
    height: 0

    property var shell: null
    property var dialogs: null
    property var toast: null
    property bool settingsCapturing: false

    function seq(id: string): string {
        return shortcuts.shell !== null ? shortcuts.shell.shortcutSequence(id) : ""
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.viewList")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: ExplorerPrefs.setString("viewMode", "list")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.viewGrid")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: ExplorerPrefs.setString("viewMode", "grid")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.viewColumn")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: ExplorerPrefs.setString("viewMode", "column")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.goBack")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.canGoBack && !shortcuts.shell.headerResizeFocused
        onActivated: shortcuts.shell.goBack()
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.goForward")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.canGoForward && !shortcuts.shell.headerResizeFocused
        onActivated: shortcuts.shell.goForward()
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.switchPane")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen
            && !shortcuts.shell.pathEditing && !shortcuts.shell.splitPathEditing
            && sequence !== ""
        onActivated: shortcuts.shell.cycleFocus(false)
    }

    Shortcut {
        sequence: "Shift+F6"
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen
            && !shortcuts.shell.pathEditing && !shortcuts.shell.splitPathEditing
        onActivated: shortcuts.shell.cycleFocus(true)
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.displayOptions")
        enabled: sequence !== ""
        onActivated: shortcuts.shell.openDisplayMenu()
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.filters")
        enabled: sequence !== ""
        onActivated: shortcuts.shell.openFiltersMenu()
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.toggleSplit")
        enabled: sequence !== ""
        onActivated: ExplorerPrefs.setBool("splitEnabled", !ExplorerPrefs.splitEnabled)
    }

    Shortcut {
        sequence: "F5"
        enabled: shortcuts.shell !== null && shortcuts.shell.splitTransferActive
        onActivated: shortcuts.shell.transferToOtherPane("copy")
    }

    Shortcut {
        sequence: "Ctrl+F5"
        enabled: shortcuts.shell !== null && shortcuts.shell.splitTransferActive
        onActivated: shortcuts.shell.transferToOtherPane("cut")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.properties")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen
            && !shortcuts.shell.pathEditing && !shortcuts.shell.trashActive
            && sequence !== ""
        onActivated: shortcuts.shell.openSelectedProperties()
    }

    Shortcut {
        sequence: shortcuts.seq("app.newTab")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.shell.addTabHere()
    }

    Shortcut {
        sequence: shortcuts.seq("app.newWindow")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.shell.newWindowAt(shortcuts.shell.activePath)
    }

    Shortcut {
        sequence: shortcuts.seq("app.commandBar")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.dialogs.openCommandPalette()
    }

    Shortcut {
        sequence: shortcuts.seq("app.closeTab")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.shell.closeTab(shortcuts.shell.activeIndex)
    }

    Shortcut {
        sequence: shortcuts.seq("app.reopenTab")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.shell.reopenClosedTab()
    }

    Shortcut {
        sequence: shortcuts.seq("app.nextTab")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.shell.cycleTab(1)
    }

    Shortcut {
        sequence: shortcuts.seq("app.previousTab")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.shell.cycleTab(-1)
    }

    Shortcut {
        sequence: shortcuts.seq("app.pathJump")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen
            && shortcuts.shell.folderActive && sequence !== ""
        onActivated: shortcuts.shell.beginPathEditing()
    }

    Shortcut {
        sequence: shortcuts.seq("app.toggleTerminal")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen
            && shortcuts.shell.folderActive && !shortcuts.shell.remoteLocation
            && sequence !== ""
        onActivated: shortcuts.shell.toggleTerminal()
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.focusSearch")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen
            && shortcuts.shell.folderActive && !shortcuts.shell.remoteLocation
            && sequence !== ""
        onActivated: shortcuts.shell.openSearch()
    }

    Shortcut {
        sequence: shortcuts.seq("app.toggleSidebar")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.shell.toggleSidebar()
    }

    Shortcut {
        sequence: shortcuts.seq("app.toggleInspector")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen
            && (shortcuts.shell.folderActive || shortcuts.shell.trashActive)
            && sequence !== ""
        onActivated: shortcuts.shell.toggleInspector()
    }

    Shortcut {
        sequence: shortcuts.seq("app.openSettings")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen
            && !shortcuts.settingsCapturing && sequence !== ""
        onActivated: shortcuts.shell.openSettingsTab()
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.newFolder")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen
            && shortcuts.shell.folderActive && sequence !== ""
        onActivated: shortcuts.shell.promptCreate(true)
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.refresh")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && !(shortcuts.shell.splitTransferActive
                 && (sequence === "F5" || sequence === "F6"))
        onActivated: shortcuts.shell.reloadActiveTab()
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.copyPath")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: {
            const path = shortcuts.shell.shortcutPath()
            if (path === "")
                return
            if (Workspace.copyText(path))
                shortcuts.toast.show(qsTranslate("ShellWindow", "已复制路径"), false)
            else
                shortcuts.toast.show(qsTranslate("ShellWindow", "无法写入剪贴板"), true)
        }
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.copyName")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: {
            const path = shortcuts.shell.shortcutPath()
            if (path === "")
                return
            const name = path.split(/[\\/]/).pop()
            if (Workspace.copyText(name))
                shortcuts.toast.show(qsTranslate("ShellWindow", "已复制名称"), false)
            else
                shortcuts.toast.show(qsTranslate("ShellWindow", "无法写入剪贴板"), true)
        }
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.openWith")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.shortcutSelection().length === 1
        onActivated: {
            const path = shortcuts.shell.shortcutPath()
            if (Workspace.openWithPickerSupported)
                shortcuts.dialogs.openOpenWith(path)
            else
                Workspace.openWith(path)
        }
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.compressZip")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.shortcutSelection().length > 0
        onActivated: shortcuts.shell.startCompress("zip", false)
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.extractHere")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.shortcutSelection().length === 1
        onActivated: shortcuts.shell.startExtract(shortcuts.shell.shortcutPath())
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.measureSize")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.shortcutSelection().length > 0
        onActivated: Workspace.measureFolders(shortcuts.shell.shortcutSelection())
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.compareHashes")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.shortcutSelection().length === 2
        onActivated: Workspace.compareHashes(shortcuts.shell.shortcutSelection())
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.duplicate")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.shortcutSelection().length > 0
        onActivated: Workspace.duplicateEntries(shortcuts.shell.shortcutSelection())
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.createShortcut")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.shortcutSelection().length > 0
        onActivated: Workspace.createShortcuts(shortcuts.shell.shortcutSelection(),
                                               shortcuts.shell.shortcutDirectory())
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.moveTo")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.shortcutSelection().length > 0
        onActivated: shortcuts.dialogs.openMoveTo(shortcuts.shell.shortcutDirectory(),
                                                  shortcuts.shell.shortcutSelection())
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.bulkRename")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.shortcutSelection().length > 0
        onActivated: shortcuts.dialogs.openBulkRename(shortcuts.shell.shortcutSelection())
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.cycleView")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.shell.cycleViewMode()
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.toggleSizeUnits")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.shell.toggleSizeUnits()
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.toggleFlatten")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.folderActive && !shortcuts.shell.remoteLocation
        onActivated: shortcuts.shell.toggleFlatten()
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.toggleShelf")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.shell.toggleShelf()
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.findDuplicates")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.folderActive && !shortcuts.shell.remoteLocation
        onActivated: shortcuts.shell.openFindDuplicates("")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.analyzeSpace")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.folderActive && !shortcuts.shell.remoteLocation
        onActivated: shortcuts.shell.openSpaceAnalyzer("")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.compareDirectories")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.splitActive
        onActivated: shortcuts.shell.toggleCompareDirectories()
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.compareFiles")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.folderActive
        onActivated: shortcuts.shell.openCompareFiles(shortcuts.shell.shortcutSelection())
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.toggleSyncBrowsing")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: ExplorerPrefs.setBool("syncBrowsing", !ExplorerPrefs.syncBrowsing)
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.toggleTreeInList")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.folderActive && ExplorerPrefs.viewMode === "list"
            && !shortcuts.shell.searchActive
        onActivated: ExplorerPrefs.setBool("treeInList", !ExplorerPrefs.treeInList)
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.toggleTabLock")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.folderActive
        onActivated: shortcuts.shell.toggleTabLock(shortcuts.shell.activeIndex)
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.manageWorkspaces")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.shell.openWorkspaceManager()
    }

    /// One Escape handler for whichever overlay is on top.
    Shortcut {
        sequence: "Escape"
        enabled: shortcuts.shell !== null && shortcuts.shell.modalOpen
            && !shortcuts.settingsCapturing
        onActivated: {
            if (shortcuts.dialogs !== null && shortcuts.dialogs.dismissTop())
                return
            if (shortcuts.shell !== null)
                shortcuts.shell.dismissTopMenu()
        }
    }
}
