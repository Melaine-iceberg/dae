pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// Window-level keyboard shortcuts and Escape routing extracted from `ShellWindow.qml`.
Item {
    id: shortcuts

    width: 0
    height: 0

    property ShellWindow shell: null
    property ShellCommandManager commandManager: null
    property ShellDialogs dialogs: null
    property Toast toast: null
    property bool settingsCapturing: false

    function seq(id: string): string {
        return shortcuts.shell !== null ? shortcuts.shell.shortcutSequence(id) : ""
    }

    function run(id: string): void {
        if (shortcuts.commandManager !== null)
            shortcuts.commandManager.execute(id)
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.viewList")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.run("explorer.viewList")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.viewGrid")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.run("explorer.viewGrid")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.viewColumn")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.run("explorer.viewColumn")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.goBack")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.canGoBack && !shortcuts.shell.headerResizeFocused
        onActivated: shortcuts.run("explorer.goBack")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.goForward")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.canGoForward && !shortcuts.shell.headerResizeFocused
        onActivated: shortcuts.run("explorer.goForward")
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
        onActivated: shortcuts.run("explorer.displayOptions")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.filters")
        enabled: sequence !== ""
        onActivated: shortcuts.run("explorer.filters")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.toggleSplit")
        enabled: sequence !== ""
        onActivated: shortcuts.run("explorer.toggleSplit")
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
        onActivated: shortcuts.run("explorer.properties")
    }

    Shortcut {
        sequence: shortcuts.seq("app.newTab")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.run("app.newTab")
    }

    Shortcut {
        sequence: shortcuts.seq("app.newWindow")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.run("app.newWindow")
    }

    Shortcut {
        sequence: shortcuts.seq("app.commandBar")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.run("app.commandBar")
    }

    Shortcut {
        sequence: shortcuts.seq("app.closeTab")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.run("app.closeTab")
    }

    Shortcut {
        sequence: shortcuts.seq("app.reopenTab")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.run("app.reopenTab")
    }

    Shortcut {
        sequence: shortcuts.seq("app.nextTab")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.run("app.nextTab")
    }

    Shortcut {
        sequence: shortcuts.seq("app.previousTab")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.run("app.previousTab")
    }

    Shortcut {
        sequence: shortcuts.seq("app.pathJump")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen
            && shortcuts.shell.folderActive && sequence !== ""
        onActivated: shortcuts.run("app.pathJump")
    }

    Shortcut {
        sequence: shortcuts.seq("app.toggleTerminal")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen
            && shortcuts.shell.folderActive && !shortcuts.shell.remoteLocation
            && sequence !== ""
        onActivated: shortcuts.run("app.toggleTerminal")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.focusSearch")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen
            && shortcuts.shell.folderActive && !shortcuts.shell.remoteLocation
            && sequence !== ""
        onActivated: shortcuts.run("explorer.focusSearch")
    }

    Shortcut {
        sequence: shortcuts.seq("app.toggleSidebar")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.run("app.toggleSidebar")
    }

    Shortcut {
        sequence: shortcuts.seq("app.toggleInspector")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen
            && (shortcuts.shell.folderActive || shortcuts.shell.trashActive)
            && sequence !== ""
        onActivated: shortcuts.run("app.toggleInspector")
    }

    Shortcut {
        sequence: shortcuts.seq("app.openSettings")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen
            && !shortcuts.settingsCapturing && sequence !== ""
        onActivated: shortcuts.run("app.openSettings")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.newFolder")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen
            && shortcuts.shell.folderActive && sequence !== ""
        onActivated: shortcuts.run("explorer.newFolder")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.refresh")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && !(shortcuts.shell.splitTransferActive
                 && (sequence === "F5" || sequence === "F6"))
        onActivated: shortcuts.run("explorer.refresh")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.copyPath")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.run("explorer.copyPath")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.copyName")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.run("explorer.copyName")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.openWith")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.shortcutSelection().length === 1
        onActivated: shortcuts.run("explorer.openWith")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.compressZip")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.shortcutSelection().length > 0
        onActivated: shortcuts.run("explorer.compressZip")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.extractHere")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.shortcutSelection().length === 1
        onActivated: shortcuts.run("explorer.extractHere")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.measureSize")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.shortcutSelection().length > 0
        onActivated: shortcuts.run("explorer.measureSize")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.compareHashes")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.shortcutSelection().length === 2
        onActivated: shortcuts.run("explorer.compareHashes")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.duplicate")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.shortcutSelection().length > 0
        onActivated: shortcuts.run("explorer.duplicate")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.createShortcut")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.shortcutSelection().length > 0
        onActivated: shortcuts.run("explorer.createShortcut")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.moveTo")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.shortcutSelection().length > 0
        onActivated: shortcuts.run("explorer.moveTo")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.bulkRename")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.shortcutSelection().length > 0
        onActivated: shortcuts.run("explorer.bulkRename")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.cycleView")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.run("explorer.cycleView")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.toggleSizeUnits")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.run("explorer.toggleSizeUnits")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.toggleFlatten")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.folderActive && !shortcuts.shell.remoteLocation
        onActivated: shortcuts.run("explorer.toggleFlatten")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.toggleShelf")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.run("explorer.toggleShelf")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.findDuplicates")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.folderActive && !shortcuts.shell.remoteLocation
        onActivated: shortcuts.run("explorer.findDuplicates")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.analyzeSpace")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.folderActive && !shortcuts.shell.remoteLocation
        onActivated: shortcuts.run("explorer.analyzeSpace")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.compareDirectories")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.splitActive
        onActivated: shortcuts.run("explorer.compareDirectories")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.compareFiles")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.folderActive
        onActivated: shortcuts.run("explorer.compareFiles")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.toggleSyncBrowsing")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.run("explorer.toggleSyncBrowsing")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.toggleTreeInList")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.folderActive && ExplorerPrefs.viewMode === "list"
            && !shortcuts.shell.searchActive
        onActivated: shortcuts.run("explorer.toggleTreeInList")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.toggleTabLock")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
            && shortcuts.shell.folderActive
        onActivated: shortcuts.run("explorer.toggleTabLock")
    }

    Shortcut {
        sequence: shortcuts.seq("explorer.manageWorkspaces")
        enabled: shortcuts.shell !== null && !shortcuts.shell.modalOpen && sequence !== ""
        onActivated: shortcuts.run("explorer.manageWorkspaces")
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
