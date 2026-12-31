pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import "Localize.js" as Localize

// Lazy dialog, popup surface, and quick-preview host extracted from `ShellWindow.qml`.
Item {
    id: dialogs

    property ShellWindow shell: null
    property bool dark: true
    property color accent: Theme.accent
    property color textColor: Theme.ink
    property color mutedColor: Theme.inkSecondary
    property color hairline: Theme.hairline
    property bool isMac: false
    property bool firstWindow: false
    property bool folderActive: false
    property bool remoteLocation: false
    property string scopePath: ""
    property var shortcutMap: ({})
    property OverviewModel overviewModel: null
    property DirectoryListModel gitListing: null
    property var captureWorkspaceSnapshot: null
    property Toast toast: null

    readonly property bool anyShown: namePrompt.shown
        || commandPalette.shown
        || passwordDialog.shown || confirmDialog.shown
        || connectDialog.shown || cloudDialog.shown || openWithDialog.shown
        || updateDialog.shown || transferConflict.shown || transferQueue.shown
        || statusCenter.shown || gitPanel.shown || quickPreview.open
        || propertiesDialog.shown || bulkRenameDialog.shown || moveToDialog.shown
        || filePickerLayer.shown
        || locksmithDialog.shown || duplicateFinderDialog.shown || checksumDialog.shown
        || spaceAnalyzerDialog.shown || workspaceManagerDialog.shown
        || diffViewerDialog.shown || touchDialog.shown || createLinkDialog.shown
        || imageToolsDialog.shown || splitCombineDialog.shown || compressDialog.shown

    readonly property bool filePickerShown: filePickerLayer.shown
    readonly property bool passwordDialogShown: passwordDialog.shown
    readonly property bool connectDialogShown: connectDialog.shown
    readonly property bool cloudDialogShown: cloudDialog.shown
    readonly property bool openWithDialogShown: openWithDialog.shown
    readonly property bool updateDialogShown: updateDialog.shown
    readonly property bool statusCenterShown: statusCenter.shown
    readonly property bool gitPanelShown: gitPanel.shown
    readonly property bool gitPanelCreating: gitPanel.creating
    readonly property bool quickPreviewOpen: quickPreview.open
    readonly property var quickPreviewPaths: quickPreview.paths

    function openProperties(path: string): void { propertiesDialog.open(path) }
    function openPropertiesOnTab(path: string, initialTab: string): void {
        propertiesDialog.openOnTab(path, initialTab)
    }
    function openBulkRename(paths: list<string>): void { bulkRenameDialog.open(paths) }
    function openMoveTo(destination: string, moving: list<string>): void {
        moveToDialog.open(destination, moving)
    }
    function openMoveToExtract(destination: string, source: string): void {
        moveToDialog.openExtract(destination, source)
    }
    function pick(options: var, onAccepted: var): void {
        filePickerLayer.pick(options, onAccepted)
    }
    function closeFilePicker(): void { filePickerLayer.close() }
    function openLocksmith(paths: list<string>): void { locksmithDialog.open(paths) }
    function openLocksmithInUse(
        recordId: string,
        kind: string,
        targetName: string,
        paths: list<string>,
        detail: string,
        holdersJson: string,
        retryable: bool
    ): void {
        locksmithDialog.openInUse(recordId, kind, targetName, paths, detail, holdersJson, retryable)
    }
    function openDuplicateFinder(path: string): void { duplicateFinderDialog.open(path) }
    function openChecksumVerify(path: string): void { checksumDialog.openVerify(path) }
    function openChecksumGenerate(paths: list<string>, directory: string): void {
        checksumDialog.openGenerate(paths, directory)
    }
    function openSpaceAnalyzer(path: string): void { spaceAnalyzerDialog.open(path) }
    function openWorkspaceManager(): void { workspaceManagerDialog.open() }
    function openDiff(leftPath: string, rightPath: string): void {
        diffViewerDialog.open(leftPath, rightPath)
    }
    function openGitDiff(repoPath: string, relativePath: string, staged: bool): void {
        diffViewerDialog.openGitDiff(repoPath, relativePath, staged)
    }
    function openTouch(paths: list<string>, hasDir: bool): void {
        touchDialog.open(paths, hasDir)
    }
    function openCreateLink(targetPath: string, dir: string): void {
        createLinkDialog.open(targetPath, dir)
    }
    function openImageTools(paths: list<string>): void { imageToolsDialog.open(paths) }
    function openSplit(path: string, dir: string): void { splitCombineDialog.openSplit(path, dir) }
    function openCombine(partPath: string): void { splitCombineDialog.openCombine(partPath) }
    function openCompress(paths: list<string>, destDir: string, singleFile: bool): void {
        compressDialog.open(paths, destDir, singleFile)
    }
    function openNamePrompt(title: string, initial: string, placeholder: string): void {
        namePrompt.open(title, initial, placeholder)
    }
    function openNamePromptWithOptions(title: string, initial: string, placeholder: string,
                                       chips: var, confirmLabel: string): void {
        namePrompt.openWithOptions(title, initial, placeholder, chips, confirmLabel)
    }
    function openConfirm(title: string, text: string, label: string, isDanger: bool): void {
        confirmDialog.open(title, text, label, isDanger)
    }
    function openPassword(mode: string, archiveName: string, error: string): void {
        passwordDialog.open(mode, archiveName, error)
    }
    function showPasswordError(message: string): void { passwordDialog.showError(message) }
    function closePassword(): void { passwordDialog.close() }
    function openCommandPalette(): void { commandPalette.openPalette() }
    function closeCommandPalette(): void { commandPalette.closePalette() }
    function rebuildCommandPalette(): void { commandPalette.rebuild() }
    function openConnect(): void { connectDialog.open() }
    function openConnectWith(protocol: string, host: string, port: var): void {
        connectDialog.openWith(protocol, host, port)
    }
    function openConnectEdit(details: var): void { connectDialog.openEdit(details) }
    function setConnectIdentityFile(path: string): void { connectDialog.setIdentityFile(path) }
    function loadConnectRcloneRemotes(path: string): void { connectDialog.loadRcloneRemotes(path) }
    function setConnectTesting(busy: bool): void { connectDialog.setTesting(busy) }
    function setConnectSaving(busy: bool): void { connectDialog.setSaving(busy) }
    function applyConnectTestResult(ok: bool, message: string): void {
        connectDialog.applyTestResult(ok, message)
    }
    function applyConnectSaveError(message: string): void { connectDialog.applySaveError(message) }
    function closeConnect(): void { connectDialog.close() }
    function openCloud(): void { cloudDialog.open() }
    function setCloudAuthorizing(busy: bool): void { cloudDialog.setAuthorizing(busy) }
    function applyCloudError(message: string): void { cloudDialog.applyError(message) }
    function closeCloud(): void { cloudDialog.close() }
    function openOpenWith(targetPath: string): void { openWithDialog.open(targetPath) }
    function closeOpenWith(): void { openWithDialog.close() }
    function showOpenWithError(message: string): void { openWithDialog.showError(message) }
    function openUpdate(): void { updateDialog.open() }
    function showQuickPreview(paths: var, index: int, count: int, neighbors: var): void {
        quickPreview.show(paths, index, count, neighbors)
    }
    function closeQuickPreview(): void { quickPreview.close() }
    function openStatusCenterAbove(x: real, y: real): void { statusCenter.openAbove(x, y) }
    function openTransferQueueAbove(x: real, y: real): void { transferQueue.openAbove(x, y) }
    function openGitPanelAbove(x: real, y: real): void { gitPanel.openAbove(x, y) }

    /// Dismisses the topmost dialog or overlay surface in Escape priority order.
    function dismissTop(): bool {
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
        else if (diffViewerDialog.shown)
            diffViewerDialog.close()
        else if (touchDialog.shown)
            touchDialog.close()
        else if (createLinkDialog.shown)
            createLinkDialog.close()
        else if (imageToolsDialog.shown)
            imageToolsDialog.close()
        else if (splitCombineDialog.shown)
            splitCombineDialog.close()
        else if (compressDialog.shown)
            compressDialog.close()
        else if (openWithDialog.shown)
            openWithDialog.dismiss()
        else if (namePrompt.shown)
            namePrompt.close()
        else if (passwordDialog.shown) {
            passwordDialog.close()
            if (dialogs.shell !== null)
                dialogs.shell.resetArchiveState()
        } else if (transferConflict.shown)
            Workspace.cancelConflict(Workspace.conflictJobId)
        else if (cloudDialog.shown)
            cloudDialog.dismiss()
        else if (connectDialog.shown)
            connectDialog.dismiss()
        else if (confirmDialog.shown) {
            confirmDialog.close()
            if (dialogs.shell !== null)
                dialogs.shell.clearConfirmState()
        } else if (statusCenter.shown)
            statusCenter.close()
        else if (transferQueue.shown)
            transferQueue.close()
        else if (gitPanel.shown)
            gitPanel.close()
        else
            return false
        return true
    }

    LazySurface {
        id: propertiesDialog
        anchors.fill: parent
        z: 1005
        surface: Component {
            PropertiesDialog {
                anchors.fill: parent
                dark: dialogs.dark
                accent: dialogs.accent

                onChanged: dialogs.shell.reloadAfterOperation("properties", "")
                onClosed: dialogs.shell.modalClosed()
                onBrowseRequested: function (path) {
                    propertiesDialog.close()
                    dialogs.shell.navigate(path)
                }
            }
        }
        function open(path: string): void {
            (instantiate() as PropertiesDialog).open(path)
        }
        function openOnTab(path: string, initialTab: string): void {
            (instantiate() as PropertiesDialog).openOnTab(path, initialTab)
        }
        function close(): void {
            if (content !== null)
                (content as PropertiesDialog).close()
        }
    }

    LazySurface {
        id: bulkRenameDialog
        anchors.fill: parent
        z: 1006
        surface: Component {
            BulkRenameDialog {
                anchors.fill: parent
                dark: dialogs.dark
                accent: dialogs.accent

                onClosed: dialogs.shell.modalClosed()
            }
        }
        function open(paths: list<string>): void {
            (instantiate() as BulkRenameDialog).open(paths)
        }
        function close(): void {
            if (content !== null)
                (content as BulkRenameDialog).close()
        }
    }

    LazySurface {
        id: moveToDialog
        anchors.fill: parent
        z: 1007
        surface: Component {
            MoveToDialog {
                anchors.fill: parent
                dark: dialogs.dark
                accent: dialogs.accent

                onClosed: dialogs.shell.modalClosed()
            }
        }
        function open(destination: string, moving: list<string>): void {
            (instantiate() as MoveToDialog).open(destination, moving)
        }
        function openExtract(destination: string, source: string): void {
            (instantiate() as MoveToDialog).openExtract(destination, source)
        }
        function close(): void {
            if (content !== null)
                (content as MoveToDialog).close()
        }
    }

    LazySurface {
        id: filePickerLayer
        anchors.fill: parent
        z: 1008
        surface: Component {
            FilePicker {
                anchors.fill: parent
                dark: dialogs.dark
                accent: dialogs.accent

                onClosed: dialogs.shell.onFilePickerClosed()
            }
        }
        function pick(options: var, onAccepted: var): void {
            const picker = instantiate() as FilePicker
            if (picker !== null)
                picker.pick(options, onAccepted)
        }
        function close(): void {
            if (content !== null)
                (content as FilePicker).close()
        }
    }

    LazySurface {
        id: locksmithDialog
        anchors.fill: parent
        z: 1008
        surface: Component {
            LocksmithDialog {
                anchors.fill: parent
                dark: dialogs.dark

                onRetried: function (recordId) {
                    Workspace.retryOperation(recordId)
                    dialogs.shell.modalClosed()
                }
                onClosed: dialogs.shell.modalClosed()
            }
        }
        function open(paths: list<string>): void {
            (instantiate() as LocksmithDialog).open(paths)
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
            (instantiate() as LocksmithDialog).openInUse(recordId, kind, targetName, paths, detail, holdersJson, retryable)
        }
        function close(): void {
            if (content !== null)
                (content as LocksmithDialog).close()
        }
    }

    LazySurface {
        id: duplicateFinderDialog
        anchors.fill: parent
        z: 1009
        surface: Component {
            DuplicateFinderDialog {
                anchors.fill: parent
                dark: dialogs.dark
                accent: dialogs.accent

                onClosed: dialogs.shell.modalClosed()
            }
        }
        function open(path: string): void {
            (instantiate() as DuplicateFinderDialog).open(path)
        }
        function close(): void {
            if (content !== null)
                (content as DuplicateFinderDialog).close()
        }
    }

    LazySurface {
        id: checksumDialog
        anchors.fill: parent
        z: 1010
        surface: Component {
            ChecksumDialog {
                anchors.fill: parent
                dark: dialogs.dark
                accent: dialogs.accent

                onClosed: dialogs.shell.modalClosed()
            }
        }
        function openVerify(path: string): void {
            (instantiate() as ChecksumDialog).openVerify(path)
        }
        function openGenerate(paths: list<string>, directory: string): void {
            (instantiate() as ChecksumDialog).openGenerate(paths, directory)
        }
        function close(): void {
            if (content !== null)
                (content as ChecksumDialog).close()
        }
    }

    LazySurface {
        id: spaceAnalyzerDialog
        anchors.fill: parent
        z: 1011
        surface: Component {
            SpaceAnalyzerDialog {
                anchors.fill: parent
                dark: dialogs.dark
                accent: dialogs.accent

                onNavigateExplorerRequested: function (path, isDir) {
                    if (isDir) {
                        dialogs.shell.navigate(path)
                    } else {
                        const parent = dialogs.shell.parentOf(path)
                        if (parent !== "")
                            dialogs.shell.navigate(parent)
                        dialogs.shell.revealSelection(path)
                    }
                    spaceAnalyzerDialog.close()
                }
                onClosed: dialogs.shell.modalClosed()
            }
        }
        function open(path: string): void {
            (instantiate() as SpaceAnalyzerDialog).open(path)
        }
        function close(): void {
            if (content !== null)
                (content as SpaceAnalyzerDialog).close()
        }
    }

    LazySurface {
        id: workspaceManagerDialog
        anchors.fill: parent
        z: 1012
        surface: Component {
            WorkspaceManagerDialog {
                anchors.fill: parent
                dark: dialogs.dark
                accent: dialogs.accent
                captureSnapshot: dialogs.captureWorkspaceSnapshot

                onApplyLayoutRequested: function (id, name, layoutJson) {
                    dialogs.shell.applyWorkspaceLayout(id, name, layoutJson)
                }
                onClosed: dialogs.shell.modalClosed()
            }
        }
        function open(): void {
            (instantiate() as WorkspaceManagerDialog).open()
        }
        function close(): void {
            if (content !== null)
                (content as WorkspaceManagerDialog).close()
        }
    }

    LazySurface {
        id: diffViewerDialog
        anchors.fill: parent
        z: 1013
        surface: Component {
            DiffViewerDialog {
                anchors.fill: parent
                dark: dialogs.dark
                accent: dialogs.accent
                onClosed: dialogs.shell.modalClosed()
            }
        }
        function open(leftPath: string, rightPath: string): void {
            (instantiate() as DiffViewerDialog).open(leftPath, rightPath)
        }
        function openGitDiff(repoPath: string, relativePath: string, staged: bool): void {
            (instantiate() as DiffViewerDialog).openGitDiff(repoPath, relativePath, staged)
        }
        function close(): void {
            if (content !== null)
                (content as DiffViewerDialog).close()
        }
    }

    LazySurface {
        id: touchDialog
        anchors.fill: parent
        z: 1013
        surface: Component {
            TouchDialog {
                anchors.fill: parent
                dark: dialogs.dark
                accent: dialogs.accent
                onClosed: dialogs.shell.modalClosed()
            }
        }
        function open(paths: list<string>, hasDir: bool): void {
            (instantiate() as TouchDialog).open(paths, hasDir)
        }
        function close(): void {
            if (content !== null)
                (content as TouchDialog).close()
        }
    }

    LazySurface {
        id: createLinkDialog
        anchors.fill: parent
        z: 1013
        surface: Component {
            CreateLinkDialog {
                anchors.fill: parent
                dark: dialogs.dark
                accent: dialogs.accent
                onClosed: dialogs.shell.modalClosed()
            }
        }
        function open(targetPath: string, dir: string): void {
            (instantiate() as CreateLinkDialog).open(targetPath, dir)
        }
        function close(): void {
            if (content !== null)
                (content as CreateLinkDialog).close()
        }
    }

    LazySurface {
        id: imageToolsDialog
        anchors.fill: parent
        z: 1013
        surface: Component {
            ImageToolsDialog {
                anchors.fill: parent
                dark: dialogs.dark
                accent: dialogs.accent
                onClosed: dialogs.shell.modalClosed()
            }
        }
        function open(paths: list<string>): void {
            (instantiate() as ImageToolsDialog).open(paths)
        }
        function close(): void {
            if (content !== null)
                (content as ImageToolsDialog).close()
        }
    }

    LazySurface {
        id: splitCombineDialog
        anchors.fill: parent
        z: 1013
        surface: Component {
            SplitCombineDialog {
                anchors.fill: parent
                dark: dialogs.dark
                accent: dialogs.accent
                onClosed: dialogs.shell.modalClosed()
            }
        }
        function openSplit(path: string, dir: string): void {
            (instantiate() as SplitCombineDialog).openSplit(path, dir)
        }
        function openCombine(partPath: string): void {
            (instantiate() as SplitCombineDialog).openCombine(partPath)
        }
        function close(): void {
            if (content !== null)
                (content as SplitCombineDialog).close()
        }
    }

    LazySurface {
        id: compressDialog
        anchors.fill: parent
        z: 1013
        surface: Component {
            CompressDialog {
                anchors.fill: parent
                dark: dialogs.dark
                accent: dialogs.accent
                onClosed: dialogs.shell.modalClosed()
            }
        }
        function open(paths: list<string>, destDir: string, singleFile: bool): void {
            (instantiate() as CompressDialog).open(paths, destDir, singleFile)
        }
        function close(): void {
            if (content !== null)
                (content as CompressDialog).close()
        }
    }

    Connections {
        target: FileToolsBridge

        function onOperationFinished(kind: string, message: string, outputs: list<string>): void {
            if (dialogs.shell !== null)
                dialogs.shell.reloadVisiblePanes()
            if (message !== "" && dialogs.toast !== null)
                dialogs.toast.show(Localize.message(message), false)
        }

        function onOperationFailed(kind: string, message: string): void {
            if (message !== "" && dialogs.toast !== null)
                dialogs.toast.show(Localize.message(message), true)
        }
    }

    Connections {
        target: CompareBridge

        function onActiveChanged(): void {
            if (dialogs.shell !== null)
                dialogs.shell.syncCompareToModels()
        }

        function onDiffOnlyChanged(): void {
            if (dialogs.shell !== null)
                dialogs.shell.syncCompareToModels()
        }

        function onStatusesChanged(): void {
            if (dialogs.shell !== null)
                dialogs.shell.syncCompareToModels()
        }

        function onSyncPlanReady(direction: string, copyToRight: list<string>, copyToLeft: list<string>): void {
            if (copyToRight.length === 0 && copyToLeft.length === 0) {
                if (dialogs.toast !== null)
                    dialogs.toast.show(
                        qsTranslate("ShellWindow", "当前目录在此同步方向上没有需要复制的差异"),
                        false)
                return
            }
            if (copyToRight.length > 0 && CompareBridge.rightRoot !== "")
                Workspace.transferEntries(copyToRight, CompareBridge.rightRoot, false)
            if (copyToLeft.length > 0 && CompareBridge.leftRoot !== "")
                Workspace.transferEntries(copyToLeft, CompareBridge.leftRoot, false)
            if (dialogs.toast !== null)
                dialogs.toast.show(
                    qsTranslate("ShellWindow", "已提交 %n 个同步复制任务", "",
                                copyToRight.length + copyToLeft.length),
                    false)
        }
    }

    Connections {
        target: SpaceAnalyzerBridge

        function onEntryRemoved(path: string): void {
            if (dialogs.shell !== null)
                dialogs.shell.reloadAfterSpaceRemoval()
        }
    }

    LazySurface {
        id: namePrompt
        anchors.fill: parent
        z: 1001
        surface: Component {
            NamePrompt {
                anchors.fill: parent
                dark: dialogs.dark

                onAccepted: function (text) {
                    dialogs.shell.acceptName(text)
                    dialogs.shell.modalClosed()
                }
                onCanceled: dialogs.shell.modalClosed()
            }
        }
        function open(title: string, initial: string, placeholder: string): void {
            (instantiate() as NamePrompt).open(title, initial, placeholder)
        }
        function openWithOptions(title: string, initial: string, placeholder: string,
                                 chips: var, confirmLabel: string): void {
            (instantiate() as NamePrompt).openWithOptions(title, initial, placeholder, chips, confirmLabel)
        }
        function close(): void {
            if (content !== null)
                (content as NamePrompt).close()
        }
    }

    LazySurface {
        id: confirmDialog
        anchors.fill: parent
        z: 1002
        surface: Component {
            ConfirmDialog {
                anchors.fill: parent
                dark: dialogs.dark

                onAccepted: dialogs.shell.acceptConfirm()
                onCanceled: {
                    dialogs.shell.clearConfirmState()
                    dialogs.shell.modalClosed()
                }
            }
        }
        function open(title: string, text: string, label: string, isDanger: bool): void {
            (instantiate() as ConfirmDialog).open(title, text, label, isDanger)
        }
        function close(): void {
            if (content !== null)
                (content as ConfirmDialog).close()
        }
    }

    LazySurface {
        id: passwordDialog
        anchors.fill: parent
        z: 1003
        surface: Component {
            ArchivePasswordDialog {
                anchors.fill: parent
                dark: dialogs.dark

                onAccepted: function (password) {
                    dialogs.shell.acceptArchivePassword(password)
                }
                onCanceled: {
                    dialogs.shell.resetArchiveState()
                    dialogs.shell.modalClosed()
                }
            }
        }
        function open(mode: string, archiveName: string, error: string): void {
            (instantiate() as ArchivePasswordDialog).open(mode, archiveName, error)
        }
        function close(): void {
            if (content !== null)
                (content as ArchivePasswordDialog).close()
        }
        function showError(message: string): void {
            if (content !== null)
                (content as ArchivePasswordDialog).showError(message)
        }
    }

    LazySurface {
        id: commandPalette
        anchors.fill: parent
        z: 1200
        surface: Component {
            CommandPalette {
                anchors.fill: parent
                dark: dialogs.dark
                accent: dialogs.accent
                textColor: dialogs.textColor
                mutedColor: dialogs.mutedColor
                hairline: dialogs.hairline
                overviewModel: dialogs.overviewModel
                folderActive: dialogs.folderActive
                remoteLocation: dialogs.remoteLocation
                scopePath: dialogs.scopePath
                shortcutMap: dialogs.shortcutMap
                isMac: dialogs.isMac

                onActivated: function (kind, value) {
                    commandPalette.closePalette()
                    dialogs.shell.handlePaletteActivation(kind, value)
                }
                onClosed: dialogs.shell.modalClosed()
            }
        }
        function openPalette(): void {
            (instantiate() as CommandPalette).openPalette()
        }
        function closePalette(): void {
            if (content !== null)
                (content as CommandPalette).closePalette()
        }
        function rebuild(): void {
            if (content !== null)
                (content as CommandPalette).rebuild()
        }
    }

    LazySurface {
        id: connectDialog
        anchors.fill: parent
        z: 1001
        surface: Component {
            ConnectDialog {
                anchors.fill: parent
                dark: dialogs.dark
                accent: dialogs.accent

                onTestRequested: function (protocol, host, port, username, password,
                                           identityFile, region, bucket, useTls, pathStyle,
                                           previousId, keepExistingPassword) {
                    dialogs.shell.startConnectionTest(protocol, host, port, username, password,
                                                      identityFile, region, bucket, useTls, pathStyle,
                                                      previousId, keepExistingPassword)
                }
                onSaveRequested: function (protocol, host, port, username, password, remember,
                                           identityFile, region, bucket, useTls, pathStyle,
                                           previousId, keepExistingPassword) {
                    dialogs.shell.startConnectionSave(protocol, host, port, username, password, remember,
                                                      identityFile, region, bucket, useTls, pathStyle,
                                                      previousId, keepExistingPassword)
                }
                onBrowseIdentityFileRequested: function (currentPath) {
                    dialogs.shell.browseSshIdentityFile(currentPath)
                }
                onBrowseRcloneConfigRequested: dialogs.shell.browseRcloneConfig()
                onCanceled: dialogs.shell.modalClosed()
            }
        }
        function open(): void {
            (instantiate() as ConnectDialog).open()
        }
        function openWith(protocol: string, host: string, port: var): void {
            (instantiate() as ConnectDialog).openWith(protocol, host, port)
        }
        function openEdit(details: var): void {
            (instantiate() as ConnectDialog).openEdit(details)
        }
        function setIdentityFile(path: string): void {
            if (content !== null)
                (content as ConnectDialog).setIdentityFile(path)
        }
        function loadRcloneRemotes(path: string): void {
            if (content !== null)
                (content as ConnectDialog).loadRcloneRemotes(path)
        }
        function close(): void {
            if (content !== null)
                (content as ConnectDialog).close()
        }
        function dismiss(): void {
            if (content !== null)
                (content as ConnectDialog).dismiss()
        }
        function setTesting(busy: bool): void {
            if (content !== null)
                (content as ConnectDialog).setTesting(busy)
        }
        function setSaving(busy: bool): void {
            if (content !== null)
                (content as ConnectDialog).setSaving(busy)
        }
        function applyTestResult(ok: bool, message: string): void {
            if (content !== null)
                (content as ConnectDialog).applyTestResult(ok, message)
        }
        function applySaveError(message: string): void {
            if (content !== null)
                (content as ConnectDialog).applySaveError(message)
        }
    }

    LazySurface {
        id: cloudDialog
        anchors.fill: parent
        z: 1005
        surface: Component {
            CloudAccountDialog {
                anchors.fill: parent
                dark: dialogs.dark
                accent: dialogs.accent

                onAuthorizeRequested: function (provider, clientId, clientSecret) {
                    dialogs.shell.startCloudAuthorize(provider, clientId, clientSecret)
                }
                onCanceled: {
                    dialogs.shell.clearCloudPending()
                    dialogs.shell.modalClosed()
                }
            }
        }
        function open(): void {
            (instantiate() as CloudAccountDialog).open()
        }
        function close(): void {
            if (content !== null)
                (content as CloudAccountDialog).close()
        }
        function dismiss(): void {
            if (content !== null)
                (content as CloudAccountDialog).dismiss()
        }
        function setAuthorizing(busy: bool): void {
            if (content !== null)
                (content as CloudAccountDialog).setAuthorizing(busy)
        }
        function applyError(message: string): void {
            if (content !== null)
                (content as CloudAccountDialog).applyError(message)
        }
    }

    LazySurface {
        id: openWithDialog
        anchors.fill: parent
        z: 1004
        surface: Component {
            OpenWithDialog {
                anchors.fill: parent
                dark: dialogs.dark
                accent: dialogs.accent

                onCanceled: dialogs.shell.modalClosed()
            }
        }
        function open(targetPath: string): void {
            (instantiate() as OpenWithDialog).open(targetPath)
        }
        function close(): void {
            if (content !== null)
                (content as OpenWithDialog).close()
        }
        function dismiss(): void {
            if (content !== null)
                (content as OpenWithDialog).dismiss()
        }
        function showError(message: string): void {
            if (content !== null)
                (content as OpenWithDialog).showError(message)
        }
    }

    LazySurface {
        id: updateDialog
        anchors.fill: parent
        z: 1005
        surface: Component {
            UpdateDialog {
                anchors.fill: parent
                dark: dialogs.dark
                accent: dialogs.accent

                onCanceled: dialogs.shell.modalClosed()
            }
        }
        function open(): void {
            (instantiate() as UpdateDialog).open()
        }
        function close(): void {
            if (content !== null)
                (content as UpdateDialog).close()
        }
        function dismiss(): void {
            if (content !== null)
                (content as UpdateDialog).dismiss()
        }
    }

    LazySurface {
        id: transferConflict
        anchors.fill: parent
        z: 1003
        visible: Workspace.conflictIndex > 0
        loadWhenShown: visible
        surface: Component {
            TransferConflictDialog {
                anchors.fill: parent
                dark: dialogs.dark
                accent: dialogs.accent

                onModalClosed: dialogs.shell.modalClosed()
            }
        }
    }

    QuickPreview {
        id: quickPreview
        anchors.fill: parent
        dark: dialogs.dark
        accent: dialogs.accent
        onOpenRequested: function (path, isDir) {
            dialogs.shell.acceptPreview(path, isDir)
        }
        onStepRequested: function (delta) {
            dialogs.shell.stepQuickPreview(delta)
        }
    }

    LazySurface {
        id: statusCenter
        anchors.fill: parent
        z: 1003
        surface: Component {
            StatusCenter {
                anchors.fill: parent
                dark: dialogs.dark
                accent: dialogs.accent

                onVisibleChanged: {
                    if (!visible)
                        dialogs.shell.modalClosed()
                }
            }
        }
        function openAbove(x: real, y: real): void {
            (instantiate() as StatusCenter).openAbove(x, y)
        }
        function close(): void {
            if (content !== null)
                (content as StatusCenter).close()
        }
    }

    LazySurface {
        id: transferQueue
        anchors.fill: parent
        z: 1002
        surface: Component {
            TransferQueue {
                anchors.fill: parent
                dark: dialogs.dark
                accent: dialogs.accent

                onVisibleChanged: {
                    if (!visible)
                        dialogs.shell.modalClosed()
                }
            }
        }
        function openAbove(x: real, y: real): void {
            (instantiate() as TransferQueue).openAbove(x, y)
        }
        function close(): void {
            if (content !== null)
                (content as TransferQueue).close()
        }
    }

    LazySurface {
        id: gitPanel
        anchors.fill: parent
        z: 1002
        surface: Component {
            GitPanel {
                anchors.fill: parent
                repo: dialogs.gitListing
                dark: dialogs.dark
                accent: dialogs.accent

                onVisibleChanged: {
                    if (!visible)
                        dialogs.shell.modalClosed()
                }
                onDiffRequested: function (repoRoot, relPath, staged) {
                    diffViewerDialog.openGitDiff(repoRoot, relPath, staged)
                }
                onToastRequested: function (message, isError) {
                    if (dialogs.toast !== null)
                        dialogs.toast.show(message, isError)
                }
            }
        }
        readonly property bool creating: content !== null && (content as GitPanel).creating
        function openAbove(x: real, y: real): void {
            (instantiate() as GitPanel).openAbove(x, y)
        }
        function close(): void {
            if (content !== null)
                (content as GitPanel).close()
        }
    }

    // The detached installer is already waiting for this process to exit; the
    // quit is what lets it replace the mapped Qt libraries and relaunch.
    Connections {
        target: Updater
        enabled: dialogs.firstWindow

        function onRestartRequested(): void {
            Qt.quit()
        }

        function onAvailableChanged(): void {
            if (Updater.available && !updateDialog.shown && dialogs.toast !== null)
                dialogs.toast.show(qsTranslate("ShellWindow", "发现新版本 v") + Updater.latestVersion, false)
        }
    }
}
