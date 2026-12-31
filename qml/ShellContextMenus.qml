pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import "Localize.js" as Localize

// Context, toolbar overflow, sort/group, breadcrumb, and sidebar menu item
// builders extracted from `ShellWindow.qml`.
QtObject {
    id: builder

    property ShellWindow shell: null
    property ShellCommandModel shellCommands: null
    property OpenWithModel openWithApps: null
    property FileList fileList: null

    /// Toolbar extras folded into the overflow menu when search is open or the
    /// window is narrow.
    function foldedExtraItems(): var {
        if (!builder.shell.searchOpen && !builder.shell.narrowWindow)
            return []
        const items = []
        const repeater = builder.shell.extraToolbarRepeater()
        if (repeater === null)
            return []
        for (let index = 0; index < repeater.count; index += 1) {
            const loader = repeater.itemAt(index)
            // qmllint disable missing-property
            if (loader === null || loader.modelData === "hidden")
                continue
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

    /// The nav bar's overflow menu.
    function moreMenuItems(): var {
        const items = [
            { id: "toggleHidden",
              glyph: "eye",
              label: qsTranslate("ShellWindow", "显示隐藏文件"),
              checked: ExplorerPrefs.showHiddenFiles,
              shortcut: builder.shell.shortcutDisplay("explorer.toggleHidden") },
            { id: "filters", glyph: "filter", label: qsTranslate("ShellWindow", "筛选…") },
            { id: "findDuplicates", glyph: "copy", label: qsTranslate("ShellWindow", "查找重复文件…"),
              enabled: builder.shell.folderActive && !builder.shell.remoteLocation,
              shortcut: builder.shell.shortcutDisplay("explorer.findDuplicates") },
            { id: "analyzeSpace", glyph: "drive", label: qsTranslate("ShellWindow", "空间占用分析…"),
              enabled: builder.shell.folderActive && !builder.shell.remoteLocation,
              shortcut: builder.shell.shortcutDisplay("explorer.analyzeSpace") },
            { separator: true },
            { id: "toggleTreeInList", glyph: "branch", label: qsTranslate("ShellWindow", "列表树形折叠展开"),
              checked: ExplorerPrefs.treeInList,
              enabled: builder.shell.folderActive && ExplorerPrefs.viewMode === "list" && !builder.shell.searchActive,
              shortcut: builder.shell.shortcutDisplay("explorer.toggleTreeInList") },
            { id: "toggleSyncBrowsing", glyph: "link", label: qsTranslate("ShellWindow", "双栏同步浏览"),
              checked: ExplorerPrefs.syncBrowsing,
              enabled: builder.shell.splitActive,
              shortcut: builder.shell.shortcutDisplay("explorer.toggleSyncBrowsing") },
            { id: "compareDirectories", glyph: "split", label: qsTranslate("ShellWindow", "对比左右目录"),
              checked: CompareBridge.active,
              enabled: builder.shell.splitActive,
              shortcut: builder.shell.shortcutDisplay("explorer.compareDirectories") },
            { id: "manageWorkspaces", glyph: "window", label: qsTranslate("ShellWindow", "命名工作区…"),
              shortcut: builder.shell.shortcutDisplay("explorer.manageWorkspaces") },
            { separator: true },
            { id: "settings", glyph: "gear", label: qsTranslate("ShellWindow", "设置"),
              shortcut: builder.shell.shortcutDisplay("app.openSettings") }
        ]
        if (Updater.supported)
            items.push({ id: "checkUpdates", glyph: "downloads",
                         label: Updater.available
                             ? qsTranslate("ShellWindow", "更新可用")
                             : qsTranslate("ShellWindow", "检查更新") })
        else if (Updater.packaged)
            items.push({ id: "checkUpdates", glyph: "downloads",
                         label: qsTranslate("ShellWindow", "由安装包更新") })
        const folded = builder.foldedExtraItems()
        if (folded.length > 0) {
            items.unshift({ separator: true })
            for (let index = folded.length - 1; index >= 0; index -= 1)
                items.unshift(folded[index])
        }
        return items
    }

    function sortMenuItems(): var {
        function key(id: string, label: string): var {
            return { id: "sort:" + id, label: label,
                     checked: ExplorerPrefs.sortKey === id }
        }
        function order(id: string, label: string): var {
            return { id: "order:" + id, label: label,
                     checked: ExplorerPrefs.sortOrder === id }
        }
        return [
            key("name", qsTranslate("ShellWindow", "名称")),
            key("size", qsTranslate("ShellWindow", "大小")),
            key("modified", qsTranslate("ShellWindow", "修改时间")),
            key("created", qsTranslate("ShellWindow", "创建时间")),
            key("type", qsTranslate("ShellWindow", "类型")),
            key("path", qsTranslate("ShellWindow", "路径")),
            key("tag", qsTranslate("ShellWindow", "标签")),
            { separator: true },
            order("asc", qsTranslate("ShellWindow", "升序")),
            order("desc", qsTranslate("ShellWindow", "降序")),
            { separator: true },
            { id: "folderOrder:foldersFirst", label: qsTranslate("ShellWindow", "文件夹优先"),
              checked: ExplorerPrefs.folderOrder === "foldersFirst" },
            { id: "folderOrder:filesFirst", label: qsTranslate("ShellWindow", "文件优先"),
              checked: ExplorerPrefs.folderOrder === "filesFirst" },
            { id: "folderOrder:mixed", label: qsTranslate("ShellWindow", "混合排列"),
              checked: ExplorerPrefs.folderOrder === "mixed" }
        ]
    }

    /// The grouping submenu: one key at a time, and the two date keys carry a
    /// precision. `group:` with nothing after it turns grouping off.
    function groupMenuItems(): var {
        function key(id: string, label: string): var {
            return { id: "group:" + id, label: label,
                     checked: ExplorerPrefs.groupKey === id }
        }
        function date(id: string, label: string): var {
            return { id: "groupDate:" + id, label: label,
                     checked: ExplorerPrefs.groupDate === id }
        }
        const items = [
            key("", qsTranslate("ShellWindow", "不分组")),
            key("name", qsTranslate("ShellWindow", "按名称")),
            key("modified", qsTranslate("ShellWindow", "按修改时间")),
            key("created", qsTranslate("ShellWindow", "按创建时间")),
            key("size", qsTranslate("ShellWindow", "按大小")),
            key("type", qsTranslate("ShellWindow", "按类型")),
            key("tag", qsTranslate("ShellWindow", "按标签"))
        ]
        if (ExplorerPrefs.groupKey === "modified" || ExplorerPrefs.groupKey === "created") {
            items.push({ separator: true })
            items.push(date("year", qsTranslate("ShellWindow", "按年")))
            items.push(date("month", qsTranslate("ShellWindow", "按月")))
            items.push(date("day", qsTranslate("ShellWindow", "按日")))
        }
        return items
    }

    /// Whether the right-clicked row lives on a remote listing.
    function rowMenuRemote(): bool {
        return builder.shell.contextTab !== null
            ? (builder.shell.contextTab.listing.remote
               || builder.shell.isRemotePath(builder.shell.contextTab.listing.path))
            : builder.shell.remoteLocation
    }

    function compressSubmenu(): var {
        return [
            { id: "compressZip", label: qsTranslate("ShellWindow", "ZIP 压缩包") },
            { id: "compressZipEncrypted", label: qsTranslate("ShellWindow", "ZIP 压缩包（加密）") },
            { id: "compressTarZst", label: qsTranslate("ShellWindow", "TAR.ZST 压缩包") },
            { id: "compressTarXz", label: qsTranslate("ShellWindow", "TAR.XZ 压缩包") },
            { id: "compressTarGz", label: qsTranslate("ShellWindow", "TAR.GZ 压缩包") },
            { id: "compressTarBz2", label: qsTranslate("ShellWindow", "TAR.BZ2 压缩包") },
            { id: "compress7z", label: qsTranslate("ShellWindow", "7Z 压缩包") },
            { id: "compress7zEncrypted", label: qsTranslate("ShellWindow", "7Z 压缩包（加密）") },
            { id: "compressTar", label: qsTranslate("ShellWindow", "TAR 归档") },
            { separator: true },
            { id: "compressAdvanced", glyph: "gear", label: qsTranslate("ShellWindow", "高级压缩选项…") }
        ]
    }

    function imageToolsSubmenu(): var {
        return [
            { id: "imgRotateCw", label: qsTranslate("ShellWindow", "顺时针旋转 90°") },
            { id: "imgRotateCcw", label: qsTranslate("ShellWindow", "逆时针旋转 90°") },
            { id: "imgRotate180", label: qsTranslate("ShellWindow", "旋转 180°") },
            { separator: true },
            { id: "imgBatchConvert", label: qsTranslate("ShellWindow", "批量缩图与格式转换…") },
            { id: "imgStripExif", label: qsTranslate("ShellWindow", "清除 EXIF 隐私信息") }
        ]
    }

    function contextActionLabel(id: string, count: int): string {
        switch (id) {
        case "installFontUser":
            return count > 1
                ? qsTranslate("ShellWindow", "安装字体（当前用户，%1 个）").arg(count)
                : qsTranslate("ShellWindow", "安装字体（当前用户）")
        case "installFontSystem":
            return count > 1
                ? qsTranslate("ShellWindow", "为所有用户安装字体（%1 个）").arg(count)
                : qsTranslate("ShellWindow", "为所有用户安装字体")
        case "mountImage":
            return qsTranslate("ShellWindow", "挂载")
        case "setWallpaper":
            return qsTranslate("ShellWindow", "设为桌面背景")
        case "installPackage":
        case "installInf":
            return qsTranslate("ShellWindow", "安装")
        case "uninstallMsi":
            return qsTranslate("ShellWindow", "卸载程序")
        case "runAsAdmin":
            return qsTranslate("ShellWindow", "以管理员身份运行")
        case "runScript":
            return qsTranslate("ShellWindow", "使用 PowerShell 运行")
        case "mergeRegistry":
            return qsTranslate("ShellWindow", "合并到注册表")
        case "runApp":
            return qsTranslate("ShellWindow", "运行")
        case "makeExecutableAndRun":
            return qsTranslate("ShellWindow", "允许作为程序运行")
        case "runInTerminal":
            return qsTranslate("ShellWindow", "在终端中运行")
        case "openTargetLocation":
            return qsTranslate("ShellWindow", "打开目标所在位置")
        default:
            return ""
        }
    }

    function contextActionsForSelection(path: string, isDir: bool): var {
        if (path === "" || builder.rowMenuRemote())
            return { primary: [], secondary: [] }
        let entries = []
        try {
            entries = JSON.parse(Workspace.contextActionsFor(
                builder.shell.currentSelection(), path, isDir))
        } catch (error) {
            entries = []
        }
        const primary = []
        const secondary = []
        for (let index = 0; index < entries.length; index += 1) {
            const entry = entries[index]
            const label = builder.contextActionLabel(entry.id, entry.count || 1)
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

    function selectionHasDirectory(): bool {
        if (builder.shell.contextIsDir)
            return true
        const list = builder.shell.contextList !== null
            ? builder.shell.contextList : builder.fileList
        const paths = builder.shell.currentSelection()
        for (let index = 0; index < paths.length; index += 1) {
            if (list !== null && typeof list.selectionIsDirectory === "function"
                    && list.selectionIsDirectory(paths[index]))
                return true
        }
        return false
    }

    /// Removes unavailable entries (`enabled === false`) and collapses leading,
    /// trailing, or duplicate separators so the context menu stays compact.
    function compactMenuItems(items: var): var {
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

    /// The horizontal quick-action strip at the top of the row context menu.
    function rowQuickMenuItems(): var {
        const path = builder.shell.contextPath
        if (path === "")
            return []
        const isDir = builder.shell.contextIsDir
        const many = builder.manySelection()
        const remote = builder.rowMenuRemote()
        const ctxPath = builder.shell.contextTab !== null
            ? builder.shell.contextTab.listing.path : builder.shell.activePath
        const isArchiveCtx = /^archive:/i.test(ctxPath)
        const readOnlyCtx = (remote && !isArchiveCtx)
            || (isArchiveCtx && !Workspace.isWritableArchive(ctxPath))
            || (!remote && !isArchiveCtx && Workspace.isReadOnlyPath(path))
        const hasClipboard = Workspace.clipboardMode !== ""
            || (!remote && Workspace.clipboardPastable)
        const canShare = !isDir && !remote && Workspace.shareSupported
            && !builder.selectionHasDirectory()
        const items = []
        if (!readOnlyCtx) {
            items.push({ id: "cut", glyph: "cut", label: qsTranslate("ShellWindow", "剪切"),
                         shortcut: builder.shell.shortcutDisplay("explorer.cut") })
        }
        items.push({ id: "copy", glyph: "copy", label: qsTranslate("ShellWindow", "复制"),
                     shortcut: builder.shell.shortcutDisplay("explorer.copy") })
        if (hasClipboard && isDir && !readOnlyCtx) {
            items.push({
                id: "paste",
                glyph: "paste",
                label: qsTranslate("ShellWindow", "粘贴"),
                tooltip: qsTranslate("ShellWindow", "粘贴到此处"),
                shortcut: builder.shell.shortcutDisplay("explorer.paste")
            })
        }
        if (!readOnlyCtx) {
            items.push({
                id: many ? "bulkRename" : "rename",
                glyph: "pencil",
                label: many ? qsTranslate("ShellWindow", "批量重命名") : qsTranslate("ShellWindow", "重命名"),
                shortcut: many ? "" : builder.shell.shortcutDisplay("explorer.rename")
            })
        }
        if (canShare) {
            items.push({
                id: "share",
                glyph: "external",
                label: qsTranslate("ShellWindow", "共享")
            })
        }
        if (!remote && !readOnlyCtx) {
            items.push({
                id: "trash",
                glyph: "trash",
                label: qsTranslate("ShellWindow", "删除"),
                tooltip: qsTranslate("ShellWindow", "移到回收站"),
                shortcut: builder.shell.shortcutDisplay("explorer.trash"),
                danger: true
            })
        } else if (!readOnlyCtx || !isArchiveCtx) {
            items.push({
                id: "remoteDelete",
                glyph: "trash",
                label: qsTranslate("ShellWindow", "删除"),
                tooltip: qsTranslate("ShellWindow", "永久删除"),
                shortcut: builder.shell.shortcutDisplay("explorer.deletePermanent"),
                danger: true
            })
        }
        return items
    }

    /// The row menu's first page.
    function rowMenuItems(): var {
        const path = builder.shell.contextPath
        const isDir = builder.shell.contextIsDir
        const many = builder.manySelection()
        const hasPath = path !== ""
        const remote = builder.rowMenuRemote()
        const browsableArchive = hasPath && !isDir && !remote && Workspace.isBrowsableArchive(path)
        const canExtract = hasPath && !isDir && !remote && !many && builder.shell.isArchivePath(path)
        const contextActions = builder.contextActionsForSelection(path, isDir)
        const customActions = builder.partitionedCustomActions()
        const shellGroups = builder.partitionedShellCommands()
        const topItems = contextActions.primary.concat(customActions.top)
        const inlineItems = contextActions.secondary.concat(customActions.inline)
        const items = []
        for (let index = 0; index < topItems.length; index += 1)
            items.push(topItems[index])
        if (topItems.length > 0)
            items.push({ separator: true })
        items.push(
            { id: "open", glyph: isDir ? "folder" : (browsableArchive ? "archive" : "external"),
              label: isDir ? qsTranslate("ShellWindow", "打开")
                  : (browsableArchive
                     ? qsTranslate("ShellWindow", "打开压缩包")
                     : qsTranslate("ShellWindow", "用默认应用打开")),
              icon: isDir || browsableArchive || !hasPath || remote
                  ? "" : Workspace.defaultOpenIcon(path),
              enabled: hasPath && (!remote || isDir), shortcut: builder.shell.chord("Enter") },
            { id: "openTab", glyph: "plus", label: qsTranslate("ShellWindow", "在新标签页打开"),
              enabled: hasPath && (isDir || browsableArchive) },
            { id: "openWindow", glyph: "window", label: qsTranslate("ShellWindow", "在新窗口打开"),
              enabled: hasPath && (isDir || browsableArchive) }
        )
        if (canExtract) {
            items.push(
                { id: "extractHere", glyph: "extract", label: qsTranslate("ShellWindow", "解压到此处") },
                { id: "extractTo", glyph: "folder", label: qsTranslate("ShellWindow", "解压到新文件夹…") }
            )
        }
        if (!isDir)
            items.push(Qt.platform.os === "windows"
                ? { id: "openWith", glyph: "exe", label: qsTranslate("ShellWindow", "打开方式"),
                    enabled: hasPath && !remote, submenu: builder.openWithSubmenu() }
                : { id: "openWith", glyph: "exe", label: qsTranslate("ShellWindow", "选择打开方式…"),
                    enabled: hasPath && !remote })
        if (inlineItems.length > 0) {
            items.push({ separator: true })
            for (let index = 0; index < inlineItems.length; index += 1)
                items.push(inlineItems[index])
        }
        items.push(
            { separator: true },
            { id: "addToShelf", glyph: "plus", label: qsTranslate("ShellWindow", "加入暂存篮"),
              enabled: hasPath && !remote },
            { id: "moveTo", glyph: "arrowRight", label: qsTranslate("ShellWindow", "移动到…"),
              enabled: hasPath },
            { separator: true },
            { id: "tags", glyph: "star", label: qsTranslate("ShellWindow", "标签"),
              enabled: hasPath, submenu: builder.tagSubmenu() }
        )
        if (!canExtract) {
            items.push({ id: "compress", glyph: "archive", label: qsTranslate("ShellWindow", "压缩为…"),
                         enabled: hasPath && !remote, submenu: builder.compressSubmenu() })
        }
        items.push(
            { separator: true },
            { id: "fileLocksmith", glyph: "exe", label: qsTranslate("ShellWindow", "查看占用进程"),
              enabled: hasPath && !remote },
            { id: "properties", glyph: "info", label: qsTranslate("ShellWindow", "属性"),
              shortcut: builder.shell.shortcutDisplay("explorer.properties"),
              enabled: hasPath && !many }
        )
        if (shellGroups.promoted.length > 0) {
            items.push({ separator: true })
            for (let index = 0; index < shellGroups.promoted.length; index += 1)
                items.push(shellGroups.promoted[index])
        }
        if (shellGroups.submenu.length > 0)
            items.push({ id: "shellCommands", glyph: "external",
                         label: qsTranslate("ShellWindow", "应用扩展"), submenu: shellGroups.submenu })
        items.push({ id: "moreMenu", glyph: "more", label: qsTranslate("ShellWindow", "更多…") })
        return builder.compactMenuItems(items)
    }

    /// The templates submenu, rebuilt every time the menu opens.
    function templateSubmenu(): var {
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
        let builtins = []
        try {
            builtins = JSON.parse(Workspace.builtinTemplatesJson())
        } catch (error) {
            builtins = []
        }
        const builtinEntries = []
        for (let index = 0; index < builtins.length; index += 1) {
            const item = builtins[index]
            builtinEntries.push({
                id: "builtinTemplate:" + item.id,
                glyph: "file",
                label: builder.shell.builtinTemplateLabel(item)
            })
        }
        if (entries.length === 0) {
            for (let index = 0; index < builtinEntries.length; index += 1)
                entries.push(builtinEntries[index])
        } else if (builtinEntries.length > 0) {
            entries.push({ separator: true })
            entries.push({
                id: "builtinTemplatesMenu",
                glyph: "file",
                label: qsTranslate("ShellWindow", "内置起步模板"),
                submenu: builtinEntries
            })
        }
        entries.push({ separator: true })
        entries.push({ id: "openTemplates", glyph: "folder", label: qsTranslate("ShellWindow", "打开模板文件夹") })
        entries.push({ id: "chooseTemplates", glyph: "gear",
                       label: qsTranslate("ShellWindow", "选择模板文件夹…") })
        return entries
    }

    /// The tag rows, rebuilt from the singleton every time the menu opens.
    function tagSubmenu(): var {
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
            entries.push({ id: "tag:none", label: qsTranslate("ShellWindow", "尚无标签"), enabled: false })
        entries.push({ separator: true })
        entries.push({ id: "tag:__clear", label: qsTranslate("ShellWindow", "清除标签") })
        return entries
    }

    /// Partitions matching `[[actions]]` entries by `placement`.
    function partitionedCustomActions(): var {
        let entries = []
        try {
            entries = JSON.parse(Workspace.customActionsFor(
                builder.shell.currentSelection(),
                builder.shell.contextDirectory()))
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

    function customActionSubmenu(): var {
        return builder.partitionedCustomActions().submenu
    }

    /// The row menu's second page.
    function rowMoreMenuItems(): var {
        const path = builder.shell.contextPath
        const isDir = builder.shell.contextIsDir
        const hasPath = path !== ""
        const remote = builder.rowMenuRemote()
        const hasClipboard = Workspace.clipboardMode !== ""
            || (!remote && Workspace.clipboardPastable)
        const many = builder.manySelection()
        const canExtract = hasPath && !isDir && !remote && !many && builder.shell.isArchivePath(path)
        const items = [
            { id: "menuBack", glyph: "chevronLeft", label: qsTranslate("ShellWindow", "返回") },
            { separator: true },
            { id: "reveal", glyph: "folder", label: qsTranslate("ShellWindow", "在资源管理器中显示"),
              enabled: hasPath && !remote },
            { id: "terminal", glyph: "terminal", label: qsTranslate("ShellWindow", "在终端中打开"),
              enabled: hasPath && isDir && !remote },
            { id: "preview", glyph: "eye",
              label: builder.shell.inspectorShows(path)
                  ? qsTranslate("ShellWindow", "隐藏预览")
                  : qsTranslate("ShellWindow", "预览"),
              enabled: hasPath && !many, shortcut: builder.shell.shortcutDisplay("explorer.preview") },
            { id: "copyPath", glyph: "copy", label: qsTranslate("ShellWindow", "复制路径"), enabled: hasPath },
            { id: "selectSameExtension", glyph: "file", label: qsTranslate("ShellWindow", "选中同扩展名"),
              shortcut: builder.shell.shortcutDisplay("explorer.selectSameExtension"),
              enabled: hasPath },
            { id: "measureSize", glyph: "info", label: qsTranslate("ShellWindow", "计算大小"),
              enabled: hasPath && !remote && builder.selectionHasDirectory() },
            { id: "compareHashes", glyph: "check", label: qsTranslate("ShellWindow", "比较 SHA-256"),
              enabled: builder.shell.currentSelection().length === 2 && !remote
                  && !builder.selectionHasDirectory() },
            { id: "compareFiles", glyph: "split", label: qsTranslate("ShellWindow", "对比文件 (Diff)"),
              shortcut: builder.shell.shortcutDisplay("explorer.compareFiles"),
              enabled: (builder.shell.currentSelection().length === 2 && !builder.selectionHasDirectory())
                  || (hasPath && !isDir && !many && CompareBridge.active
                      && CompareBridge.counterpartPairJson(path) !== "") },
            { id: "touchEntries", glyph: "clock", label: qsTranslate("ShellWindow", "修改时间戳 (Touch)…"),
              enabled: hasPath && !remote },
            { id: "createLink", glyph: "link", label: qsTranslate("ShellWindow", "创建链接…"),
              enabled: hasPath && !isDir && !many ? !remote : (hasPath && !remote) },
            { id: "generateChecksums", glyph: "check",
              label: qsTranslate("ShellWindow", "生成校验清单 (.sha256 / .md5)…"),
              enabled: hasPath && !remote },
            { id: "verifyChecksum", glyph: "check",
              label: qsTranslate("ShellWindow", "校验当前清单"),
              enabled: hasPath && !isDir && !many && !remote
                  && Workspace.isChecksumManifest(path) },
            { id: "splitFile", glyph: "split", label: qsTranslate("ShellWindow", "分割大文件…"),
              enabled: hasPath && !isDir && !many && !remote },
            { id: "combineFile", glyph: "archive", label: qsTranslate("ShellWindow", "合并分卷文件…"),
              enabled: hasPath && !isDir && !many && !remote
                  && FileToolsBridge.isSplitPart(path) }
        ]

        if (!remote && builder.shell.selectionAllImages(builder.shell.currentSelection())) {
            items.push({ id: "imageTools", glyph: "image", label: qsTranslate("ShellWindow", "图片工具"),
                         submenu: builder.imageToolsSubmenu() })
        }

        const custom = builder.customActionSubmenu()
        if (custom.length > 0) {
            items.push({ id: "customActions", glyph: "exe",
                         label: qsTranslate("ShellWindow", "自定义动作"), submenu: custom })
        }

        items.push({ separator: true })
        items.push({ id: "pasteShortcut", glyph: "paste", label: qsTranslate("ShellWindow", "粘贴快捷方式"),
                     enabled: hasClipboard && isDir && !remote })
        items.push({ id: "duplicate", glyph: "copy", label: qsTranslate("ShellWindow", "创建副本"), enabled: hasPath })
        items.push({ id: "createShortcut", glyph: "link", label: qsTranslate("ShellWindow", "创建快捷方式"),
                     enabled: hasPath && !remote })
        if (canExtract) {
            items.push({ id: "compress", glyph: "archive", label: qsTranslate("ShellWindow", "压缩为…"),
                         submenu: builder.compressSubmenu() })
        }
        items.push({ separator: true })
        items.push({ id: "favorite", glyph: "star", label: qsTranslate("ShellWindow", "固定到侧栏"),
                     enabled: hasPath && isDir })
        items.push({ separator: true })
        items.push({ id: "delete", glyph: "trash", label: qsTranslate("ShellWindow", "永久删除"),
                     shortcut: builder.shell.shortcutDisplay("explorer.deletePermanent"),
                     enabled: hasPath, danger: true })
        return builder.compactMenuItems(items)
    }

    function manySelection(): bool {
        const list = builder.shell.contextList !== null
            ? builder.shell.contextList : builder.fileList
        return list !== null && list.selectionCount > 1
    }

    /// Splits `shellCommands` into up to three type-specific commands promoted to
    /// page 1 and the remaining commands kept under `应用扩展`.
    function partitionedShellCommands(): var {
        const promoted = []
        const promotedIndices = ({})
        const groupIcons = ({})
        if (builder.shellCommands === null)
            return { promoted: promoted, submenu: [] }
        for (let index = 0; index < builder.shellCommands.count; index += 1) {
            const name = builder.shellCommands.groupAt(index)
            if (name !== "" && groupIcons[name] === undefined) {
                const groupIcon = builder.shellCommands.iconAt(index)
                if (groupIcon !== "")
                    groupIcons[name] = groupIcon
            }
            if (promoted.length < 3
                    && builder.shellCommands.specificAt(index)
                    && !builder.shellCommands.disabledAt(index)) {
                promotedIndices[index] = true
                promoted.push(builder.shellCommandEntry(index))
            }
        }
        const submenu = []
        let group = ""
        for (let index = 0; index < builder.shellCommands.count; index += 1) {
            if (promotedIndices[index] || builder.shellCommands.disabledAt(index))
                continue
            const next = builder.shellCommands.groupAt(index)
            if (next !== group) {
                group = next
                if (group !== "")
                    submenu.push({ header: true, label: group, icon: groupIcons[group] || "" })
            }
            builder.appendShellCommand(submenu, index)
        }
        return { promoted: promoted, submenu: submenu }
    }

    function shellCommandEntry(index: int): var {
        const icon = builder.shellCommands.iconAt(index)
        const entry = {
            id: "shell:" + builder.shellCommands.idAt(index),
            label: builder.shellCommands.labelAt(index),
            enabled: !builder.shellCommands.disabledAt(index)
        }
        if (icon !== "")
            entry.icon = icon
        else
            entry.glyph = "external"
        const children = builder.shellFlyout(index)
        if (children.length > 0)
            entry.submenu = children
        return entry
    }

    function appendShellCommand(items: var, index: int): void {
        if (builder.shellCommands.separatorBeforeAt(index) && items.length > 0
                && items[items.length - 1].separator !== true)
            items.push({ separator: true })
        items.push(builder.shellCommandEntry(index))
    }

    function shellFlyout(index: int): var {
        const encoded = builder.shellCommands.submenuAt(index)
        if (encoded === "")
            return []
        let children = []
        try {
            children = JSON.parse(encoded)
        } catch (error) {
            return []
        }
        return builder.flattenShellFlyout(children)
    }

    function flattenShellFlyout(entries: var): var {
        const items = []
        for (let index = 0; index < entries.length; index += 1) {
            const entry = entries[index]
            if (entry.submenu !== undefined && Array.isArray(entry.submenu)
                    && entry.submenu.length > 0) {
                items.push({ header: true, label: entry.label })
                const nested = builder.flattenShellFlyout(entry.submenu)
                for (let child = 0; child < nested.length; child += 1)
                    items.push(nested[child])
            } else {
                items.push(entry)
            }
        }
        return items
    }

    function shellCommandSubmenu(): var {
        return builder.partitionedShellCommands().submenu
    }

    function openWithSubmenu(): var {
        const items = []
        if (builder.openWithApps !== null) {
            for (let index = 0; index < builder.openWithApps.count; index += 1) {
                const appId = builder.openWithApps.appIdAt(index)
                if (appId === "")
                    continue
                items.push({
                    id: "openWithApp:" + appId,
                    label: builder.openWithApps.labelAt(index),
                    icon: builder.openWithApps.iconAt(index)
                })
            }
            if (items.length === 0 && builder.openWithApps.loading)
                items.push({ id: "openWithLoading",
                             label: qsTranslate("ShellWindow", "正在查找应用…"),
                             enabled: false })
        }
        if (items.length > 0)
            items.push({ separator: true })
        items.push({ id: "openWithMore", label: qsTranslate("ShellWindow", "选择其他应用") })
        return items
    }

    function emptyMenuItems(readOnlyPane: bool): var {
        const panePath = builder.shell.contextBackgroundPath
        const remote = builder.shell.contextBackgroundReadOnly
            || builder.shell.isRemotePath(panePath)
        const items = [
            { id: "newFolder", glyph: "folder", label: qsTranslate("ShellWindow", "新建文件夹"),
              enabled: !readOnlyPane, shortcut: builder.shell.chord("Mod+Shift+N") },
            { id: "newFile", glyph: "file", label: qsTranslate("ShellWindow", "新建文件"),
              enabled: !readOnlyPane },
            { id: "newFromTemplate", glyph: "file", label: qsTranslate("ShellWindow", "从模板新建"),
              enabled: !remote, submenu: builder.templateSubmenu() },
            { id: "createLink", glyph: "link", label: qsTranslate("ShellWindow", "创建链接…"),
              enabled: !remote },
            { separator: true },
            { id: "paste", glyph: "paste", label: qsTranslate("ShellWindow", "粘贴"),
              shortcut: builder.shell.shortcutDisplay("explorer.paste"),
              enabled: (!readOnlyPane && Workspace.clipboardMode !== "")
                  || (!remote && Workspace.clipboardPastable) },
            { id: "pasteShortcut", glyph: "link", label: qsTranslate("ShellWindow", "粘贴快捷方式"),
              enabled: Workspace.clipboardMode !== "" && !remote && !readOnlyPane },
            { id: "selectAll", glyph: "check", label: qsTranslate("ShellWindow", "全选"),
              shortcut: builder.shell.shortcutDisplay("explorer.selectAll") },
            { id: "selectMenu", glyph: "check", label: qsTranslate("ShellWindow", "选择"),
              submenu: [
                  { id: "invertSelection", glyph: "check", label: qsTranslate("ShellWindow", "反选") },
                  { id: "selectPattern", glyph: "search", label: qsTranslate("ShellWindow", "按通配符选中…"),
                    shortcut: builder.shell.shortcutDisplay("explorer.selectPattern") },
                  { separator: true },
                  { id: "selectFilesOnly", glyph: "file", label: qsTranslate("ShellWindow", "仅选中文件"),
                    shortcut: builder.shell.shortcutDisplay("explorer.selectFilesOnly") },
                  { id: "selectDirsOnly", glyph: "folder", label: qsTranslate("ShellWindow", "仅选中文件夹"),
                    shortcut: builder.shell.shortcutDisplay("explorer.selectDirsOnly") }
              ] },
            { id: "refresh", glyph: "refresh", label: qsTranslate("ShellWindow", "刷新"),
              shortcut: builder.shell.shortcutDisplay("explorer.refresh") },
            { id: "toggleFlatten", glyph: "branch", label: qsTranslate("ShellWindow", "压平视图（展开子目录）"),
              checked: builder.shell.flattenActive,
              enabled: !remote,
              shortcut: builder.shell.shortcutDisplay("explorer.toggleFlatten") },
            { id: "findDuplicates", glyph: "copy", label: qsTranslate("ShellWindow", "查找重复文件…"),
              enabled: !remote,
              shortcut: builder.shell.shortcutDisplay("explorer.findDuplicates") },
            { id: "analyzeSpace", glyph: "drive", label: qsTranslate("ShellWindow", "空间占用分析…"),
              enabled: !remote,
              shortcut: builder.shell.shortcutDisplay("explorer.analyzeSpace") },
            { separator: true },
            { id: "terminal", glyph: "terminal", label: qsTranslate("ShellWindow", "在终端中打开"),
              enabled: !remote }
        ]
        const extensions = builder.shellCommandSubmenu()
        if (extensions.length > 0) {
            items.push({ separator: true })
            items.push({ id: "shellExtensions", label: qsTranslate("ShellWindow", "应用扩展"),
                         submenu: extensions })
        }
        return builder.compactMenuItems(items)
    }

    function trashRowMenuItems(originalParent: string): var {
        return builder.compactMenuItems([
            { id: "trashRestore", glyph: "undo", label: qsTranslate("ShellWindow", "恢复"),
              shortcut: builder.shell.chord("Enter") },
            { id: "trashRestoreTo", glyph: "folder", label: qsTranslate("ShellWindow", "还原到…") },
            { id: "trashOpenOriginal", glyph: "external", label: qsTranslate("ShellWindow", "打开原位置"),
              enabled: originalParent !== "" },
            { separator: true },
            { id: "trashPurge", glyph: "trash", label: qsTranslate("ShellWindow", "永久删除"),
              shortcut: builder.shell.chord("Delete"), danger: true }
        ])
    }

    function breadcrumbBarMenuItems(remote: bool, split: bool): var {
        const items = [
            { id: "copyPath", glyph: "copy", label: qsTranslate("ShellWindow", "复制路径") },
            { id: "copyName", glyph: "text", label: qsTranslate("ShellWindow", "复制名称") },
            { id: "terminal", glyph: "terminal", label: qsTranslate("ShellWindow", "在终端中打开"), enabled: !remote }
        ]
        if (!split) {
            items.push({ separator: true })
            items.push({ id: "editPath", glyph: "pencil", label: qsTranslate("ShellWindow", "编辑路径") })
        }
        return builder.compactMenuItems(items)
    }

    function sidebarVolumeMenuItems(path: string, mounted: bool, removable: bool,
                                    volumeState: string, canLock: bool): var {
        const caps = builder.shell.driveCapabilities
        const items = []
        if (mounted) {
            items.push({ id: "open", glyph: "drive", label: qsTranslate("ShellWindow", "打开") })
            items.push({ id: "openTab", glyph: "plus", label: qsTranslate("ShellWindow", "在新标签页打开") })
            items.push({ id: "openWindow", glyph: "window", label: qsTranslate("ShellWindow", "在新窗口打开") })
        } else if (volumeState === "locked") {
            items.push({ id: "unlockDrive", glyph: "drive",
                         label: qsTranslate("ShellWindow", "解锁并挂载…") })
        } else {
            items.push({ id: "mountDrive", glyph: "drive",
                         label: qsTranslate("ShellWindow", "挂载并打开") })
        }
        if (mounted)
            items.push({ separator: true })
        if (mounted && caps.eject && removable === true)
            items.push({ id: "ejectDrive", glyph: "drive", label: qsTranslate("ShellWindow", "弹出") })
        if (mounted && caps.unmount && path !== "/")
            items.push({ id: "unmountDrive", glyph: "drive", label: qsTranslate("ShellWindow", "卸载") })
        if (mounted && caps.unmount && path !== "/" && canLock === true)
            items.push({ id: "lockDrive", glyph: "drive", label: qsTranslate("ShellWindow", "卸载并锁定") })
        if (mounted && caps.format && removable === true)
            items.push({ id: "formatDrive", glyph: "archive", label: qsTranslate("ShellWindow", "格式化…"),
                         danger: true })
        if (caps.cleanup)
            items.push({ id: "cleanupDrive", glyph: "refresh", label: qsTranslate("ShellWindow", "存储清理…") })
        if (mounted && caps.encryption)
            items.push({ id: "encryptionDrive", glyph: "info", label: qsTranslate("ShellWindow", "磁盘加密状态") })
        if (mounted && caps.previousVersions && Workspace.volumeHasPreviousVersions(path))
            items.push({ id: "previousVersionsDrive", glyph: "clock",
                         label: qsTranslate("ShellWindow", "以前的版本…") })
        if (mounted && path !== "" && !builder.shell.isRemotePath(path))
            items.push({ id: "analyzeSpace", glyph: "drive", label: qsTranslate("ShellWindow", "空间占用分析…") })
        if (path !== "") {
            items.push({ separator: true })
            items.push({ id: "copyPath", glyph: "copy", label: qsTranslate("ShellWindow", "复制路径") })
        }
        return items
    }

    function sidebarConnectionMenuItems(kind: string): var {
        const items = [
            { id: "open", glyph: kind === "connection" ? "network" : "cloud",
              label: qsTranslate("ShellWindow", "打开") },
            { id: "openTab", glyph: "plus", label: qsTranslate("ShellWindow", "在新标签页打开") },
            { id: "openWindow", glyph: "window", label: qsTranslate("ShellWindow", "在新窗口打开") },
            { id: "copyPath", glyph: "copy", label: qsTranslate("ShellWindow", "复制路径") },
            { separator: true }
        ]
        if (kind === "connection")
            items.push({ id: "editConnection", glyph: "edit", label: qsTranslate("ShellWindow", "编辑连接…") })
        items.push({ id: kind === "connection" ? "removeConnection" : "removeCloud",
                     glyph: "trash",
                     label: kind === "connection"
                         ? qsTranslate("ShellWindow", "移除连接")
                         : qsTranslate("ShellWindow", "移除云盘账户"),
                     danger: true })
        return items
    }

    function sidebarPlaceMenuItems(rowKind: string, placeKind: string, path: string): var {
        const items = []
        if (rowKind === "favorite")
            items.push({ id: "removeFavorite", glyph: "star", label: qsTranslate("ShellWindow", "取消固定"),
                         danger: true })
        if (rowKind === "recent" && !builder.shell.isRemotePath(path))
            items.push({ id: "reveal", glyph: "folder", label: qsTranslate("ShellWindow", "在资源管理器中显示") })
        items.push({ id: "openTab", glyph: "plus", label: qsTranslate("ShellWindow", "在新标签页打开") })
        items.push({ id: "openWindow", glyph: "window", label: qsTranslate("ShellWindow", "在新窗口打开") })
        if (rowKind !== "favorite")
            items.push({ id: "favorite", glyph: "star", label: qsTranslate("ShellWindow", "固定到侧栏") })
        if (!builder.shell.isRemotePath(path))
            items.push({ id: "analyzeSpace", glyph: "drive", label: qsTranslate("ShellWindow", "空间占用分析…") })
        items.push({ separator: true })
        items.push({ id: "copyPath", glyph: "copy", label: qsTranslate("ShellWindow", "复制路径") })
        if (placeKind !== "") {
            items.push({ separator: true })
            items.push({ id: "hidePlace:" + placeKind, glyph: "eye",
                         label: qsTranslate("ShellWindow", "从侧栏隐藏"), danger: true })
        }
        return items
    }
}
