pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Dialogs
import dae 1.0
import "Localize.js" as Localize
import "Shortcut.js" as ShortcutJS

// The settings document, hosted as a tab page (like `chrome://settings`):
// ShellWindow owns the tab and shows this surface in the content stack, so
// there is no dialog open/close and no "done" button — leaving settings is
// closing its tab. Changes apply immediately, with one exception kept from
// the dialog era: the terminal typography page has its own save button
// because a half-typed font size should not resize the live terminal.
// Appearance, language, terminal typography and shortcuts live in the
// shared `settings.toml`. The default-file-manager page changes an OS
// association, so its buttons call the platform immediately and its state
// is re-read whenever the page opens.
FocusScope {
    id: root

    property bool dark: true
    property color accent: Theme.accent
    property bool isMac: false
    property var shortcutMap: ({})
    /// Whether this session can blur a window behind it (Wayland only). The
    /// Windows materials are resolved per build by the native side.
    property bool blurSupported: true
    /// Linux's in-shell picker, supplied by ShellWindow. The native dialogs at
    /// the bottom of this file remain the Windows implementation; a standalone
    /// host that leaves this null falls back to them.
    property var filePicker: null
    readonly property bool customFilePicker: Qt.platform.os === "linux"
        && root.filePicker !== null

    focus: visible

    Accessible.role: Accessible.Pane
    Accessible.name: qsTr("设置")

    property string page: "general"
    property string captureId: ""
    property string captureLabel: ""
    property string shortcutError: ""
    property string terminalError: ""
    property string terminalStatus: ""
    property string fontError: ""
    property string fontStatus: ""
    property string tagError: ""
    /// Outcome of the last export/import/rebuild. `tagTaskFailed` only picks
    /// the colour; the text says what happened, including the skipped
    /// definitions an import refused.
    property string tagTaskStatus: ""
    property bool tagTaskFailed: false
    property string configBundleStatus: ""
    property bool configBundleFailed: false
    /// Bumped by the tag store; the definitions page reads it so a write made
    /// in another window shows up here too.
    property int tagRevision: 0

    function createTag(name: string, color: string): void {
        root.tagError = ""
        if (TagStore.createTag(name, color) === "") {
            root.tagError = TagStore.note !== "" ? root.backendError(TagStore.note)
                : qsTr("无法创建标签（名称可能重复）")
            return
        }
        tagsPage.clearDraft()
    }

    function updateTag(id: string, name: string, color: string): void {
        root.tagError = ""
        const error = TagStore.updateTag(id, name, color)
        if (error !== "")
            root.tagError = root.backendError(error)
    }

    function removeTag(id: string): void {
        root.tagError = ""
        const error = TagStore.removeTag(id)
        if (error !== "")
            root.tagError = root.backendError(error)
    }

    /// The tag store's one reply shape: JSON, with `ok` deciding whether the
    /// other keys are counters or an `error`.
    function tagReply(raw: string): var {
        try {
            return JSON.parse(String(raw))
        } catch (error) {
            return { ok: false, error: String(raw) }
        }
    }

    function exportTags(path: string): void {
        const reply = root.tagReply(TagStore.exportDefinitions(path))
        root.tagTaskFailed = !reply.ok
        root.tagTaskStatus = reply.ok
            ? qsTr("已导出到 %1").arg(path)
            : root.backendError(String(reply.error))
    }

    function importTags(path: string): void {
        const reply = root.tagReply(TagStore.importDefinitions(path))
        if (!reply.ok) {
            root.tagTaskFailed = true
            root.tagTaskStatus = root.backendError(String(reply.error))
            return
        }
        root.tagTaskFailed = false
        let text = qsTr("新增 %1，更新 %2").arg(reply.added).arg(reply.updated)
        const skipped = reply.skipped || []
        if (skipped.length > 0) {
            text += qsTr("；跳过 %1 条：").arg(skipped.length)
                    + skipped.slice(0, 3).join("；")
                    + (skipped.length > 3 ? "…" : "")
        }
        root.tagTaskStatus = text
    }

    function exportConfigBundle(path: string): void {
        const reply = root.tagReply(Workspace.exportConfigBundle(path))
        root.configBundleFailed = !reply.ok
        if (!reply.ok) {
            root.configBundleStatus = root.backendError(String(reply.error))
            return
        }
        root.configBundleStatus = qsTr("已导出配置包到 %1（快捷键 %2 · 动作 %3 · 标签 %4 · 工作区 %5 · 重命名预设 %6 · 模板 %7）")
            .arg(path)
            .arg(reply.shortcuts)
            .arg(reply.actions)
            .arg(reply.tags)
            .arg(reply.workspaces)
            .arg(reply.presets)
            .arg(reply.templates)
    }

    function importConfigBundle(path: string): void {
        const reply = root.tagReply(Workspace.importConfigBundle(path))
        root.configBundleFailed = !reply.ok
        if (!reply.ok) {
            root.configBundleStatus = root.backendError(String(reply.error))
            return
        }
        TagStore.reload()
        WorkspaceStore.reload()
        BulkRenameBridge.reload()
        root.refreshActions()
        root.configBundleStatus = qsTr("已导入配置包（快捷键 %1 · 动作 %2 · 标签 +%3/更新 %4 · 工作区 %5 · 重命名预设 %6 · 模板 %7）")
            .arg(reply.shortcuts)
            .arg(reply.actions)
            .arg(reply.tagsAdded)
            .arg(reply.tagsUpdated)
            .arg(reply.workspaces)
            .arg(reply.presets)
            .arg(reply.templates)
    }

    function rebuildTagIndex(): void {
        const reply = root.tagReply(TagStore.rebuildIndex())
        if (!reply.ok) {
            root.tagTaskFailed = true
            root.tagTaskStatus = root.backendError(String(reply.error))
            return
        }
        root.tagTaskFailed = false
        let text = qsTr("索引已重建：%1 条记录，移除 %2 条失效、%3 条重复、%4 个损坏分片")
                .arg(reply.entries)
                .arg(reply.droppedMissing)
                .arg(reply.droppedDuplicate)
                .arg(reply.corruptShards)
        if (reply.adoptedFromFile > 0)
            text += qsTr("；%1 条以文件流为准").arg(reply.adoptedFromFile)
        root.tagTaskStatus = text
    }

    readonly property color textColor: Theme.ink
    readonly property color mutedColor: Theme.inkSecondary
    readonly property color faintColor: Theme.inkTertiary
    readonly property color hairline: Theme.hairline
    readonly property color fieldColor: Theme.field
    readonly property color panelColor: Theme.raised
    readonly property color hoverFill: Theme.hover
    readonly property color selectedFill: Theme.selection

    readonly property bool defaultManagerCanSet:
        Workspace.defaultManagerSupported && !Workspace.defaultManagerBusy
        && !Workspace.defaultManagerIsDefault
    readonly property bool defaultManagerCanUnset:
        Workspace.defaultManagerSupported && !Workspace.defaultManagerBusy
        && (Workspace.defaultManagerIsDefault || Workspace.defaultManagerIsRegistered)
    readonly property string defaultManagerState: !Workspace.defaultManagerSupported
        ? qsTr("当前平台不支持默认文件管理器注册")
        : Workspace.defaultManagerBusy && !Workspace.defaultManagerIsDefault
            ? qsTr("正在处理…")
            : Workspace.defaultManagerIsDefault
                ? qsTr("dae 已是默认文件管理器")
                : Workspace.defaultManagerIsRegistered
                    ? qsTr("dae 已注册，尚未设为默认")
                    : qsTr("dae 不是默认文件管理器")
    readonly property color defaultManagerStateColor: Workspace.defaultManagerIsDefault
        ? Theme.success
        : Workspace.defaultManagerIsRegistered
            ? Theme.warning
            : Theme.inkSecondary

    /// What the sidebar search can find: one entry per section, landing on
    /// that section's page. Keywords carry the row labels and the stored
    /// preference names, because those are the words a user remembers.
    readonly property var settingsIndex: [
        { page: "general", title: qsTr("浏览与交互"),
          keywords: "单击打开 双击打开 打开方式 直接键入 跳行定位 即时过滤 时间显示 大小单位 新建标签页 属性对话框 系统原生属性 启动时恢复标签页 会话 browse interaction click open filter date size units tab properties session singleClickOpen typingAction timestampFormat sizeUnits newTabTarget nativeProperties restoreSession" },
        { page: "general", title: qsTr("复制与移动"),
          keywords: "复制 移动 元数据 权限 ACL 保留完整元数据 copy move metadata permissions preserveCopyMetadata" },
        { page: "general", title: qsTr("图形渲染"),
          keywords: "Vulkan 渲染后端 GPU QSG_RHI_BACKEND graphics render gpu vulkanRhi" },
        { page: "general", title: qsTr("文件列表"),
          keywords: "懒加载 元数据 statx 大目录 性能 list performance metadata lazyMetadata" },
        { page: "general", title: qsTr("删除与安全确认"),
          keywords: "删除 移到回收站 永久删除 确认 delete trash confirm safety confirmTrash confirmDelete" },
        { page: "general", title: qsTr("工具栏按钮"),
          keywords: "工具栏按钮 快捷按钮 地址栏右侧 toolbar buttons leading trailing toolbarLeading toolbarTrailing toolbarExtras" },
        { page: "general", title: qsTr("默认文件管理器"),
          keywords: "默认应用 默认文件管理器 注册 系统关联 default file manager association defaultManager" },
        { page: "appearance", title: qsTr("颜色"),
          keywords: "主题 深色 浅色 设备 跟随系统 强调色 遵循设备 自定义色 取色 界面语言 语言 color theme dark light system accent language customAccent" },
        { page: "appearance", title: qsTr("网格与密度"),
          keywords: "界面密度 紧凑 标准 宽松 缩略图形状 grid density compact comfortable spacious thumbnail density gridThumb" },
        { page: "appearance", title: qsTr("界面"),
          keywords: "动效 减少动效 窗口材质 云母 亚克力 背景效果 毛玻璃 启动 主页小部件 窗口标题栏 窗口按钮 系统原生 自绘 标题栏 边框 motion animation reduce material mica acrylic blur frosted glass home motionScheme reduceMotion material blur frostedGlass shellFirst hiddenHomeSections titlebar window buttons native custom systemTitlebar" },
        { page: "appearance", title: qsTr("背景"),
          keywords: "背景图 背景图片 遮罩 壁纸 background wallpaper image dim backgroundImage backgroundDim" },
        { page: "appearance", title: qsTr("字体"),
          keywords: "界面字体 等宽字体 字体族名 font typography ui mono uiFont monoFont" },
        { page: "terminal", title: qsTr("终端"),
          keywords: "终端 字号 行高 字体 Shell 选中即复制 terminal font size line height shell copy terminalFontSize terminalLineHeight terminalShell terminalProfile copyOnSelect" },
        { page: "shortcuts", title: qsTr("快捷键"),
          keywords: "快捷键 绑定 录制 清除绑定 恢复默认 shortcut keybinding hotkey reset" },
        { page: "actions", title: qsTr("外部动作"),
          keywords: "外部动作 程序 参数 预设 自定义动作 actions external command custom preset" },
        { page: "tags", title: qsTr("标签"),
          keywords: "标签 定义 颜色 导入 导出 重建索引 tags label color import export rebuild index" },
        { page: "logs", title: qsTr("日志"),
          keywords: "日志 log logs diagnostics 记录" }
    ]
    function pageTitleOf(pageId: string): string {
        switch (pageId) {
        case "appearance": return qsTr("外观与字体")
        case "terminal": return qsTr("终端")
        case "shortcuts": return qsTr("快捷键")
        case "actions": return qsTr("外部动作")
        case "tags": return qsTr("标签")
        case "logs": return qsTr("日志")
        default: return qsTr("常规与工具栏")
        }
    }

    readonly property var navOrder: [
        "general", "appearance", "terminal", "shortcuts", "actions", "tags", "logs"
    ]
    property int searchCursor: 0

    readonly property var searchResults: {
        const query = settingsSearch.text.trim().toLowerCase()
        if (query === "")
            return []
        const found = []
        for (let index = 0; index < settingsIndex.length; index += 1) {
            const entry = settingsIndex[index]
            if (String(entry.title + " " + entry.keywords).toLowerCase().indexOf(query) >= 0)
                found.push(entry)
            if (found.length >= 8)
                break
        }
        return found
    }

    readonly property var themeOptions: [
        { value: "light", label: qsTr("浅色"), glyph: "sun" },
        { value: "dark", label: qsTr("深色"), glyph: "moon" },
        { value: "system", label: qsTr("设备"), glyph: "desktop" }
    ]
    /// The seed palette behind the colour grid. Mid-tone saturated hues: the
    /// M3 derivation guards every container/ink pair for contrast, so any of
    /// these stays readable in both themes.
    readonly property var accentPalette: [
        "#007a7b", "#2563eb", "#4f46e5", "#7c3aed",
        "#c026d3", "#db2777", "#dc2626", "#ea580c",
        "#d97706", "#65a30d", "#16a34a", "#0891b2"
    ]
    /// The grid's circles: the brand seed first (painted at its light tone,
    /// so the swatch is the same schematic in both themes), then every custom
    /// seed. The system accent has no circle — the follow-device switch
    /// below the grid carries it, the way Chrome's panel splits the axes:
    /// mode (light/dark/device) above, colour source below.
    readonly property var accentSwatches: [
        { seed: "#0b57d0", brand: true }
    ].concat(root.accentPalette.map(function (seed) {
        return { seed: seed, brand: false }
    }))
    /// A custom accent picked off-palette (the colour dialog), i.e. no
    /// circle owns it; the eyedropper cell carries the selection badge then.
    readonly property bool customAccentOffPalette:
        Appearance.accent === "custom" && Appearance.customAccent !== ""
        && root.accentPalette.indexOf(Appearance.customAccent) < 0
    readonly property var languageOptions: [
        { value: "system", label: qsTr("跟随系统") },
        { value: "zh-CN", label: qsTr("简体中文") },
        { value: "zh-TW", label: qsTr("繁體中文") },
        { value: "en", label: "English" },
        { value: "ja", label: "日本語" },
        { value: "ko", label: "한국어" },
        { value: "fr", label: "Français" },
        { value: "de", label: "Deutsch" },
        { value: "es", label: "Español" },
        { value: "ru", label: "Русский" }
    ]
    readonly property var materialOptions: [
        { value: "none", label: qsTr("不透明") },
        { value: "mica", label: qsTr("云母 (Mica)") },
        { value: "mica-alt", label: qsTr("云母 Alt (Mica Alt)") },
        { value: "acrylic", label: qsTr("亚克力 (Acrylic)") }
    ]
    /// The material choice is a Windows concept; other platforms either have
    /// a single effect or none, so the section would only mislead.
    readonly property bool showMaterialChoices: Qt.platform.os === "windows"
    readonly property bool showSystemTitlebarChoice: Qt.platform.os === "linux"

    /// Grouping mirrors the Rust action catalogue. Everything here is edited
    /// by id, so a missing translation never changes the stored key.
    readonly property var shortcutGroups: [
        {
            title: qsTr("全局"),
            actions: [
                { id: "app.commandBar", label: qsTr("命令面板") },
                { id: "app.pathJump", label: qsTr("跳转路径") },
                { id: "app.toggleTerminal", label: qsTr("切换终端") },
                { id: "app.openSettings", label: qsTr("打开设置") },
                { id: "app.newWindow", label: qsTr("新建窗口") },
                { id: "app.newTab", label: qsTr("新建标签页") },
                { id: "app.closeTab", label: qsTr("关闭标签页") },
                { id: "app.reopenTab", label: qsTr("重新打开标签页") },
                { id: "app.nextTab", label: qsTr("下一个标签页") },
                { id: "app.previousTab", label: qsTr("上一个标签页") },
                { id: "app.toggleSidebar", label: qsTr("切换侧栏") },
                { id: "app.toggleInspector", label: qsTr("切换检查器") }
            ]
        },
        {
            title: qsTr("浏览与选择"),
            actions: [
                { id: "explorer.clearSelection", label: qsTr("清除选择") },
                { id: "explorer.goBack", label: qsTr("后退") },
                { id: "explorer.goForward", label: qsTr("前进") },
                { id: "explorer.focusSearch", label: qsTr("搜索") },
                { id: "explorer.selectAll", label: qsTr("全选") },
                { id: "explorer.selectPattern", label: qsTr("按通配符选中") },
                { id: "explorer.selectSameExtension", label: qsTr("选中同扩展名") },
                { id: "explorer.selectFilesOnly", label: qsTr("仅选中文件") },
                { id: "explorer.selectDirsOnly", label: qsTr("仅选中文件夹") },
                { id: "explorer.toggleHidden", label: qsTr("显示隐藏文件") },
                { id: "explorer.rename", label: qsTr("重命名") },
                { id: "explorer.preview", label: qsTr("预览") },
                { id: "explorer.switchPane", label: qsTr("切换窗格") },
                { id: "explorer.properties", label: qsTr("属性") },
                { id: "explorer.refresh", label: qsTr("刷新") },
                { id: "explorer.newFolder", label: qsTr("新建文件夹") },
                { id: "explorer.toggleSplit", label: qsTr("切换分屏") },
                { id: "explorer.displayOptions", label: qsTr("显示选项") },
                { id: "explorer.filters", label: qsTr("筛选") },
                { id: "explorer.cycleView", label: qsTr("切换视图") },
                { id: "explorer.viewList", label: qsTr("列表视图") },
                { id: "explorer.viewGrid", label: qsTr("网格视图") },
                { id: "explorer.viewColumn", label: qsTr("分栏视图") },
                { id: "explorer.zoomIn", label: qsTr("放大图标") },
                { id: "explorer.zoomOut", label: qsTr("缩小图标") },
                { id: "explorer.toggleSizeUnits", label: qsTr("切换大小单位") },
                { id: "explorer.toggleFlatten", label: qsTr("压平视图") },
                { id: "explorer.toggleTreeInList", label: qsTr("列表树形展开") },
                { id: "explorer.toggleSyncBrowsing", label: qsTr("双栏同步浏览") },
                { id: "explorer.compareDirectories", label: qsTr("对比左右目录") },
                { id: "explorer.compareFiles", label: qsTr("对比两个文件 (Diff)") },
                { id: "explorer.toggleTabLock", label: qsTr("锁定标签页根目录") },
                { id: "explorer.manageWorkspaces", label: qsTr("命名工作区") },
                { id: "explorer.toggleShelf", label: qsTr("暂存篮") },
                { id: "explorer.terminalJumpFolder", label: qsTr("终端跳转当前目录") }
            ]
        },
        {
            title: qsTr("文件操作"),
            actions: [
                { id: "explorer.copy", label: qsTr("复制") },
                { id: "explorer.cut", label: qsTr("剪切") },
                { id: "explorer.paste", label: qsTr("粘贴") },
                { id: "explorer.undo", label: qsTr("撤销") },
                { id: "explorer.redo", label: qsTr("重做") },
                { id: "explorer.redoAlt", label: qsTr("重做（备用键）") },
                { id: "explorer.trash", label: qsTr("移到回收站") },
                { id: "explorer.deletePermanent", label: qsTr("永久删除") },
                { id: "explorer.copyPath", label: qsTr("复制路径") },
                { id: "explorer.copyName", label: qsTr("复制名称") },
                { id: "explorer.openWith", label: qsTr("打开方式") },
                { id: "explorer.compressZip", label: qsTr("压缩为 ZIP") },
                { id: "explorer.extractHere", label: qsTr("解压到此处") },
                { id: "explorer.measureSize", label: qsTr("计算大小") },
                { id: "explorer.compareHashes", label: qsTr("比较 SHA-256") },
                { id: "explorer.findDuplicates", label: qsTr("查找重复文件") },
                { id: "explorer.analyzeSpace", label: qsTr("空间占用分析") },
                { id: "explorer.duplicate", label: qsTr("创建副本") },
                { id: "explorer.createShortcut", label: qsTr("创建快捷方式") },
                { id: "explorer.moveTo", label: qsTr("移动到…") },
                { id: "explorer.bulkRename", label: qsTr("批量重命名") },
                { id: "explorer.openSystemTerminal", label: qsTr("在终端中打开") }
            ]
        }
    ]

    /// Flattened once so the flickable list can use a single Repeater while
    /// still drawing section headers. `qsTr` in this binding is retranslated
    /// with the rest of the panel.
    readonly property var shortcutRows: {
        const rows = []
        for (let groupIndex = 0; groupIndex < shortcutGroups.length; ++groupIndex) {
            const group = shortcutGroups[groupIndex]
            rows.push({ header: true, title: group.title })
            for (let actionIndex = 0; actionIndex < group.actions.length; ++actionIndex) {
                const action = group.actions[actionIndex]
                rows.push({
                    header: false,
                    id: action.id,
                    label: action.label,
                    first: actionIndex === 0,
                    last: actionIndex === group.actions.length - 1
                })
            }
        }
        return rows
    }

    /// Lands on `pageId` with every page's fields re-synced from the stored
    /// preferences. Called by the shell when the settings tab is opened or
    /// re-activated, and once on completion for a session-restored tab.
    function show(pageId: string): void {
        root.page = pageId !== "" ? pageId : "general"
        root.captureId = ""
        root.shortcutError = ""
        root.terminalError = ""
        root.terminalStatus = ""
        root.syncTerminalFields()
        root.fontError = ""
        root.fontStatus = ""
        root.syncFontFields()
        Workspace.refreshDefaultManager()
        root.forceActiveFocus()
        Qt.callLater(function () {
            if (root.visible)
                root.forceActiveFocus()
        })
    }

    /// The one way the sidebar, the search box and accessibility actions
    /// change page, so the per-page refreshes live in exactly one place.
    function goToPage(pageId: string): void {
        root.page = pageId
        root.shortcutError = ""
        if (settingsSearch.text !== "")
            settingsSearch.text = ""
        if (pageId === "terminal")
            root.syncTerminalFields()
        else if (pageId === "general")
            Workspace.refreshDefaultManager()
        else if (pageId === "actions")
            root.refreshActions()
    }

    Component.onCompleted: {
        root.syncTerminalFields()
        root.syncFontFields()
        Workspace.refreshDefaultManager()
    }

    function syncTerminalFields(): void {
        terminalPage.syncTerminalFields()
    }

    /// One menu row per probed shell. The probe is cached in Rust, so opening
    /// this menu does not walk PATH or the WSL registry again.
    function shellMenuItems(): var {
        let profiles = []
        try {
            profiles = JSON.parse(Workspace.terminalShellProfiles())
        } catch (error) {
            console.warn("terminal profiles:", error)
        }
        return profiles.map(function (profile) {
            return {
                id: profile.id,
                label: profile.label,
                glyph: "terminal",
                checked: ExplorerPrefs.terminalProfile === profile.id
            }
        })
    }

    function openShellMenu(anchor: Item): void {
        const point = anchor.mapToItem(shellMenu, 0, 0)
        shellMenu.openAtRect(point.x, point.y, anchor.width, anchor.height,
                             4, false, root.shellMenuItems(), [], false)
    }

    function pickShellProfile(id: string): void {
        ExplorerPrefs.setString("terminalProfile", id)
        let profiles = []
        try {
            profiles = JSON.parse(Workspace.terminalShellProfiles())
        } catch (error) {
            console.warn("terminal profiles:", error)
        }
        const profile = profiles.find(function (entry) { return entry.id === id })
        if (profile) {
            terminalPage.setShellProgram(profile.program)
            root.terminalStatus = qsTr("已选择 %1").arg(profile.label)
        } else {
            root.terminalStatus = qsTr("已选择 %1").arg(id)
        }
        terminalStatusTimer.restart()
    }

    function installShellIntegration(): void {
        root.terminalStatus = Localize.message(Workspace.installShellIntegration())
        root.terminalError = ""
        terminalStatusTimer.restart()
    }

    function syncFontFields(): void {
        appearancePage.syncFontFields()
    }

    function saveFonts(): void {
        const ui = appearancePage.uiFontText.trim()
        const mono = appearancePage.monoFontText.trim()
        const installed = Theme.installedFontFamilies()
        if (ui !== "" && installed.indexOf(ui) < 0) {
            root.fontError = qsTr("未找到界面字体“%1”").arg(ui)
            return
        }
        if (mono !== "" && installed.indexOf(mono) < 0) {
            root.fontError = qsTr("未找到等宽字体“%1”").arg(mono)
            return
        }
        const uiChanged = ui !== Appearance.uiFontFamily
        Appearance.chooseFonts(ui, mono)
        root.fontError = ""
        root.fontStatus = uiChanged
            ? qsTr("已保存；界面字体在重新启动后生效")
            : qsTr("已保存")
        fontStatusTimer.restart()
    }

    /// The stored actions, unfiltered: a row whose program is missing must
    /// still be editable, and the menu is what hides it.
    property var actionDefinitions: []

    function hasToolbarExtra(id: string): bool {
        return String(ExplorerPrefs.toolbarExtras || "")
            .split(",")
            .map(function (part) { return part.trim() })
            .indexOf(id) >= 0
    }

    function toggleToolbarExtra(id: string): void {
        const current = String(ExplorerPrefs.toolbarExtras || "")
            .split(",")
            .map(function (part) { return part.trim() })
            .filter(function (part) { return part !== "" })
        const next = []
        let removed = false
        for (let index = 0; index < current.length; index += 1) {
            if (current[index] === id) {
                removed = true
                continue
            }
            if (next.indexOf(current[index]) < 0)
                next.push(current[index])
        }
        if (!removed)
            next.push(id)
        ExplorerPrefs.setString("toolbarExtras", next.join(","))
    }

    /// True when the landing page hides `section`. The stored value is a
    /// comma-separated list of hidden names, so an empty string means all four
    /// widgets are on.
    function homeSectionHidden(section: string): bool {
        const parts = ExplorerPrefs.hiddenHomeSections.split(",")
        for (let index = 0; index < parts.length; index += 1) {
            if (parts[index].trim() === section)
                return true
        }
        return false
    }

    function toggleHomeSection(section: string): void {
        const parts = []
        const stored = ExplorerPrefs.hiddenHomeSections.split(",")
        for (let index = 0; index < stored.length; index += 1) {
            const value = stored[index].trim()
            if (value !== "" && value !== section)
                parts.push(value)
        }
        if (!root.homeSectionHidden(section))
            parts.push(section)
        ExplorerPrefs.setString("hiddenHomeSections", parts.join(","))
    }

    function refreshActions(): void {
        try {
            root.actionDefinitions = JSON.parse(Workspace.customActionDefinitions())
        } catch (error) {
            root.actionDefinitions = []
        }
    }

    function bindingText(binding: string): string {
        return binding ? ShortcutJS.display(binding, root.isMac) : qsTr("未绑定")
    }

    /// Recognise fixed backend messages so the panel can translate them; a
    /// save error with a path suffix is kept verbatim.
    function backendError(text: string): string {
        switch (text) {
        case "Unknown shortcut action": return qsTr("未知的快捷键操作")
        case "Invalid shortcut format": return qsTr("快捷键格式无效")
        case "Could not set the default file manager": return qsTr("无法设置默认文件管理器")
        case "Could not read the default file manager status": return qsTr("无法读取默认文件管理器状态")
        }
        const log = /^Could not create log directory: (.+)$/.exec(text)
        if (log)
            return qsTr("无法创建日志目录：%1").arg(log[1])
        return Localize.message(text)
    }

    /// The platform layer reports the manual follow-up as a fixed sentence.
    function localizeDetail(text: string): string {
        switch (text) {
        case "Handles double-clicking folders and drives. To remap Win+E, use PowerToys Keyboard Manager.":
            return qsTr("已接管双击文件夹与盘符。如需替换 Win+E，建议使用 PowerToys Keyboard Manager 重映射。")
        case "Handles double-clicking folders and drives. To remap Win+E, use PowerToys Keyboard Manager. Before uninstalling the MSIX package, click Unset default to avoid leftover registry entries.":
            return qsTr("已接管双击文件夹与盘符。如需替换 Win+E，建议使用 PowerToys Keyboard Manager 重映射。")
                + " " + qsTr("卸载 MSIX 版前请先点击「取消默认」，避免残留注册表项。")
        case "Before uninstalling the MSIX package, click Unset default to avoid leftover registry entries.":
            return qsTr("卸载 MSIX 版前请先点击「取消默认」，避免残留注册表项。")
        case "macOS does not allow apps to remove their default status. Choose another app in Finder settings.":
            return qsTr("macOS 不允许应用自行取消默认身份，请在访达的设置中选择其他应用。")
        case "The registered file manager entry is out of date. Set dae as the default again.":
            return qsTr("已注册的文件管理器入口已失效，请重新设为默认。")
        default: return text
        }
    }

    function bindingFor(id: string): string {
        return root.shortcutMap && root.shortcutMap[id] ? root.shortcutMap[id] : ""
    }

    function conflictFor(id: string, binding: string): string {
        if (!binding)
            return ""
        for (let groupIndex = 0; groupIndex < shortcutGroups.length; ++groupIndex) {
            const actions = shortcutGroups[groupIndex].actions
            for (let actionIndex = 0; actionIndex < actions.length; ++actionIndex) {
                const action = actions[actionIndex]
                if (action.id !== id
                        && ShortcutJS.bindingsEqual(binding, root.bindingFor(action.id)))
                    return action.label
            }
        }
        return ""
    }

    readonly property bool capturing: root.captureId !== ""

    function beginCapture(id: string, label: string): void {
        root.captureId = id
        root.captureLabel = label
        root.shortcutError = ""
        captureOverlay.activateModal()
        captureLayer.forceActiveFocus()
        Qt.callLater(function () {
            if (root.capturing) {
                captureOverlay.activateModal()
                captureLayer.forceActiveFocus()
            }
        })
    }

    function cancelCapture(): void {
        root.captureId = ""
        root.forceActiveFocus()
    }

    function commitCapture(binding: string): void {
        const id = root.captureId
        if (id === "")
            return
        const conflict = root.conflictFor(id, binding)
        if (conflict !== "") {
            root.shortcutError = qsTr("“%1”已分配给“%2”").arg(root.bindingText(binding)).arg(conflict)
            root.captureId = ""
            root.forceActiveFocus()
            return
        }
        Workspace.setShortcut(id, binding)
        if (Workspace.lastError !== "")
            root.shortcutError = root.backendError(Workspace.lastError)
        root.captureId = ""
        root.forceActiveFocus()
    }

    function handleCaptureKey(event: var): void {
        if (event.key === Qt.Key_Escape) {
            root.cancelCapture()
            event.accepted = true
            return
        }
        if (event.key === Qt.Key_Backspace && event.modifiers === Qt.NoModifier) {
            root.commitCapture("")
            event.accepted = true
            return
        }
        const binding = ShortcutJS.record(event, root.isMac)
        if (binding === "") {
            event.accepted = true
            return
        }
        root.commitCapture(binding)
        event.accepted = true
    }

    function saveTerminal(): void {
        const size = parseInt(terminalPage.fontSizeText, 10)
        const lineHeight = parseFloat(terminalPage.lineHeightText)
        if (!(size >= 8 && size <= 24)) {
            root.terminalError = qsTr("字号需要在 8 到 24 之间")
            return
        }
        if (!(lineHeight >= 0.8 && lineHeight <= 3.0)) {
            root.terminalError = qsTr("行高需要在 0.80 到 3.00 之间")
            return
        }
        Workspace.saveTerminalSettings(size, lineHeight, terminalPage.fontFamilyText)
        ExplorerPrefs.setString("terminalShell", terminalPage.shellText)
        root.terminalError = ""
        root.terminalStatus = qsTr("已保存")
        terminalStatusTimer.restart()
    }

    // Escape is owned by ShellWindow's single modal handler; while a key is
    // being recorded that handler is disabled and the capture layer cancels
    // instead of closing the whole panel.

    function openRowResetMenu(rowItem: var, sourceItem: var, localX: real, localY: real): void {
        rowMenu.resetTarget = rowItem
        const point = sourceItem.mapToItem(rowMenu, localX, localY)
        rowMenu.openAt(point.x, point.y, [
            { id: "reset", label: qsTr("恢复默认值"), glyph: "undo" }
        ])
    }

    Timer {
        id: terminalStatusTimer
        interval: 2200
        onTriggered: root.terminalStatus = ""
    }

    Timer {
        id: fontStatusTimer
        interval: 3200
        onTriggered: root.fontStatus = ""
    }

    // A full page, not a dialog: the shell's tab strip, toolbar and status
    // bar stay live around it; everything between them belongs to settings.
    // The page sits on the tonal well (`inset`) so the raised section cards
    // read as plates on it, the way Chrome's settings content floats on
    // its grey ground.
    Rectangle {
        id: panel
        anchors.fill: parent
        color: Theme.inset
        clip: true

        // ---------------------------------------------------------------- nav
        // Material 2026 Wrapped settings rail: a clean headline, a contained
        // tonal search pill with segmented results, and destinations whose
        // shared capsule indicator rides the fast spatial spring between rows.
        Rectangle {
            id: sidebar
            width: panel.width < 900 ? 216 : 284
            height: parent.height
            color: "transparent"

            Text {
                x: 24
                y: 22
                text: qsTr("设置")
                color: root.textColor
                font.pixelSize: Theme.typeTitleLarge
                font.weight: Font.Medium
                font.variableAxes: Theme.fontAxesHero
                Accessible.role: Accessible.Heading
                Accessible.name: text
            }

            Rectangle {
                id: searchField

                // Above the nav column: the results popup hangs over it.
                z: 20

                x: 16
                y: 64
                width: parent.width - 32
                height: 40
                radius: height / 2
                color: settingsSearch.activeFocus ? Theme.raised : Theme.surfaceContainerHigh
                border.width: settingsSearch.activeFocus ? 2 : 0
                border.color: root.accent

                Behavior on color {
                    enabled: Theme.motion
                    ColorAnimation {
                        duration: Theme.motionFast
                        easing.type: Theme.motionEaseEffects
                    }
                }

                // Tonal hover layer when unfocused.
                Rectangle {
                    anchors.fill: parent
                    radius: height / 2
                    color: Theme.hover
                    opacity: searchHover.hovered && !settingsSearch.activeFocus ? 1 : 0
                    Accessible.ignored: true

                    Behavior on opacity {
                        enabled: Theme.motion
                        NumberAnimation {
                            duration: Theme.motionFast
                            easing.type: Theme.motionEaseEffects
                        }
                    }
                }

                HoverHandler {
                    id: searchHover
                }

                Glyph {
                    x: 14
                    anchors.verticalCenter: parent.verticalCenter
                    width: 18
                    height: 18
                    kind: "search"
                    tint: settingsSearch.activeFocus ? root.accent : Theme.inkOnSurfaceVariant
                }

                TextInput {
                    id: settingsSearch

                    Accessible.role: Accessible.EditableText
                    Accessible.name: qsTr("搜索设置")

                    anchors.left: parent.left
                    anchors.leftMargin: 40
                    anchors.right: parent.right
                    anchors.rightMargin: settingsSearch.text !== "" ? 38 : 14
                    anchors.verticalCenter: parent.verticalCenter
                    color: root.textColor
                    selectionColor: root.accent
                    selectedTextColor: Theme.inkOnAccent
                    font.pixelSize: Theme.typeBody
                    selectByMouse: true
                    clip: true
                    onTextChanged: root.searchCursor = 0
                    onAccepted: {
                        if (root.searchResults.length > 0) {
                            const idx = Math.max(0, Math.min(root.searchResults.length - 1,
                                                             root.searchCursor))
                            root.goToPage(root.searchResults[idx].page)
                        }
                    }
                    Keys.onDownPressed: {
                        if (root.searchResults.length > 0)
                            root.searchCursor = (root.searchCursor + 1) % root.searchResults.length
                    }
                    Keys.onUpPressed: {
                        if (root.searchResults.length > 0)
                            root.searchCursor = (root.searchCursor - 1 + root.searchResults.length)
                                % root.searchResults.length
                    }
                    Keys.onEscapePressed: text = ""
                }

                Text {
                    // displayText, not text: during IME composition the
                    // preedit string renders in the field while text is
                    // still empty, and the hint would print through it.
                    visible: settingsSearch.displayText === ""
                    x: 40
                    anchors.verticalCenter: parent.verticalCenter
                    text: qsTr("搜索设置")
                    color: Theme.inkOnSurfaceVariant
                    font.pixelSize: Theme.typeBody
                }

                Rectangle {
                    id: clearSearchButton
                    visible: settingsSearch.text !== ""
                    anchors.right: parent.right
                    anchors.rightMargin: 6
                    anchors.verticalCenter: parent.verticalCenter
                    width: 28
                    height: 28
                    radius: 14
                    color: clearSearchMouse.containsMouse ? Theme.hover : "transparent"

                    Glyph {
                        anchors.centerIn: parent
                        width: 14
                        height: 14
                        kind: "close"
                        tint: clearSearchMouse.containsMouse
                            ? root.textColor : Theme.inkOnSurfaceVariant
                    }

                    MouseArea {
                        id: clearSearchMouse
                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("清除搜索")
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: {
                            settingsSearch.text = ""
                            settingsSearch.forceActiveFocus()
                        }
                    }
                }

                // Soft shadow halo under the search results popup.
                Rectangle {
                    visible: searchResultsPopup.visible
                    anchors.fill: searchResultsPopup
                    anchors.topMargin: 4
                    anchors.bottomMargin: -4
                    anchors.leftMargin: -1
                    anchors.rightMargin: -1
                    radius: Theme.radiusControl + 1
                    color: Theme.dark ? Qt.rgba(0, 0, 0, 0.34) : Qt.rgba(0.06, 0.09, 0.16, 0.12)
                    Accessible.ignored: true
                    z: 9
                }

                Rectangle {
                    id: searchResultsPopup
                    visible: settingsSearch.text.trim() !== ""
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.top: parent.bottom
                    anchors.topMargin: 6
                    height: root.searchResults.length > 0
                        ? searchResultsColumn.implicitHeight + 12 : 48
                    radius: Theme.radiusControl
                    color: Theme.surfaceContainer
                    border.width: Theme.ruleWidth(Screen.devicePixelRatio)
                    border.color: Theme.glassEdge
                    z: 10

                    Text {
                        visible: root.searchResults.length === 0
                        anchors.centerIn: parent
                        text: qsTr("无匹配结果")
                        color: Theme.inkOnSurfaceVariant
                        font.pixelSize: Theme.typeCaption
                    }

                    Column {
                        id: searchResultsColumn

                        visible: root.searchResults.length > 0
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.leftMargin: 6
                        anchors.rightMargin: 6
                        anchors.top: parent.top
                        anchors.topMargin: 6
                        spacing: 2

                        Repeater {
                            model: root.searchResults

                            delegate: Rectangle {
                                id: searchResultRow

                                required property var modelData
                                required property int index

                                readonly property bool active: root.searchCursor === searchResultRow.index
                                readonly property bool isFirst: searchResultRow.index === 0
                                readonly property bool isLast:
                                    searchResultRow.index === root.searchResults.length - 1

                                width: parent.width
                                height: 42
                                topLeftRadius: isFirst ? Theme.radiusSegOuter : Theme.radiusSegInner
                                topRightRadius: isFirst ? Theme.radiusSegOuter : Theme.radiusSegInner
                                bottomLeftRadius: isLast ? Theme.radiusSegOuter : Theme.radiusSegInner
                                bottomRightRadius: isLast ? Theme.radiusSegOuter : Theme.radiusSegInner
                                color: searchResultRow.active ? Theme.secondaryContainer : Theme.raised

                                Rectangle {
                                    anchors.fill: parent
                                    topLeftRadius: parent.topLeftRadius
                                    topRightRadius: parent.topRightRadius
                                    bottomLeftRadius: parent.bottomLeftRadius
                                    bottomRightRadius: parent.bottomRightRadius
                                    color: Theme.hover
                                    opacity: searchResultMouse.containsMouse ? 1 : 0
                                    Accessible.ignored: true
                                }

                                Accessible.role: Accessible.Button
                                Accessible.name: searchResultRow.modelData.title
                                Accessible.onPressAction:
                                    root.goToPage(searchResultRow.modelData.page)

                                Text {
                                    x: 12
                                    anchors.verticalCenter: parent.verticalCenter
                                    width: parent.width - resultPagePill.width - 30
                                    text: searchResultRow.modelData.title
                                    color: searchResultRow.active
                                        ? Theme.inkOnSecondaryContainer : root.textColor
                                    font.pixelSize: Theme.typeBody
                                    font.weight: searchResultRow.active
                                        ? Theme.weightStrong : Font.Normal
                                    elide: Text.ElideRight
                                }

                                Rectangle {
                                    id: resultPagePill
                                    anchors.right: parent.right
                                    anchors.rightMargin: 10
                                    anchors.verticalCenter: parent.verticalCenter
                                    width: resultPageLabel.implicitWidth + 14
                                    height: 20
                                    radius: 10
                                    color: searchResultRow.active
                                        ? Theme.raised : Theme.surfaceContainer

                                    Text {
                                        id: resultPageLabel
                                        anchors.centerIn: parent
                                        text: root.pageTitleOf(searchResultRow.modelData.page)
                                        color: Theme.inkOnSurfaceVariant
                                        font.pixelSize: Theme.typeMicro
                                        elide: Text.ElideRight
                                    }
                                }

                                MouseArea {
                                    id: searchResultMouse

                                    anchors.fill: parent
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    onEntered: root.searchCursor = searchResultRow.index
                                    onClicked:
                                        root.goToPage(searchResultRow.modelData.page)
                                }
                            }
                        }
                    }
                }
            }

            Item {
                id: navHost
                x: 16
                y: 122
                width: parent.width - 32
                height: navColumn.implicitHeight

                /// Shared Material 2026 pill indicator sliding behind the
                /// destinations on the fast spatial spring.
                Rectangle {
                    id: navIndicator
                    readonly property int currentIndex: root.navOrder.indexOf(root.page)
                    visible: currentIndex >= 0
                    width: parent.width
                    height: 44
                    y: Math.max(0, currentIndex) * 46
                    radius: height / 2
                    color: Theme.secondaryContainer

                    Behavior on y {
                        enabled: Theme.motion
                        SpringAnimation {
                            spring: Theme.springSpatialFast
                            damping: Theme.dampSpatialFast
                            epsilon: 0.25
                        }
                    }
                }

                Column {
                    id: navColumn
                    width: parent.width
                    spacing: 2

                    NavItem { label: qsTr("常规与工具栏"); value: "general"; glyph: "gear" }
                    NavItem { label: qsTr("外观与字体"); value: "appearance"; glyph: "eye" }
                    NavItem { label: qsTr("终端"); value: "terminal"; glyph: "terminal" }
                    NavItem { label: qsTr("快捷键"); value: "shortcuts"; glyph: "list" }
                    NavItem { label: qsTr("外部动作"); value: "actions"; glyph: "external" }
                    NavItem { label: qsTr("标签"); value: "tags"; glyph: "tag" }
                    NavItem { label: qsTr("日志"); value: "logs"; glyph: "text" }
                }
            }
        }

        // ------------------------------------------------------------ content
        Item {
            id: content

            /// §B1: a single-column page keeps a measure and sits centred in
            /// the space the rail leaves, instead of stretching to a 1920 dp
            /// window. The pages keep their own narrower caps inside it, so
            /// the frame matches the widest page plus its 24 dp side margins;
            /// a wider frame would leave the page and its scrollbar adrift
            /// from each other at 1920 dp.
            readonly property int maxWidth: Theme.readingMaxWidth + 48

            x: sidebar.width + Math.max(0, Math.round(
                (parent.width - sidebar.width - content.width) / 2))
            width: Math.min(content.maxWidth, parent.width - sidebar.width)
            height: parent.height

            // --------------------------------------------------------- general
            SettingsGeneralPage {
                id: generalPage
                anchors.fill: parent
                visible: root.page === "general"
                defaultManagerCanSet: root.defaultManagerCanSet
                defaultManagerCanUnset: root.defaultManagerCanUnset
                defaultManagerState: root.defaultManagerState
                defaultManagerStateColor: root.defaultManagerStateColor
                configBundleStatus: root.configBundleStatus
                configBundleFailed: root.configBundleFailed
                backendErrorFn: root.backendError
                localizeDetailFn: root.localizeDetail
                hasToolbarExtraFn: root.hasToolbarExtra
                toggleToolbarExtraFn: root.toggleToolbarExtra
                onResetMenuRequested: function (r, s, x, y) { root.openRowResetMenu(r, s, x, y) }
                onExportConfigBundleRequested: root.chooseConfigBundleExport()
                onImportConfigBundleRequested: root.chooseConfigBundleImport()
            }

            ScrollBar {
                target: root.page === "general" ? generalPage : null
                anchors.right: parent.right
                anchors.rightMargin: 18
                anchors.top: parent.top
                anchors.bottom: parent.bottom
            }

            SettingsAppearancePage {
                id: appearancePage
                anchors.fill: parent
                visible: root.page === "appearance"
                themeOptions: root.themeOptions
                accentSwatches: root.accentSwatches
                customAccentOffPalette: root.customAccentOffPalette
                languageOptions: root.languageOptions
                materialOptions: root.materialOptions
                showMaterialChoices: root.showMaterialChoices
                showSystemTitlebarChoice: root.showSystemTitlebarChoice
                homeSectionHiddenFn: root.homeSectionHidden
                toggleHomeSectionFn: root.toggleHomeSection
                fontError: root.fontError
                fontStatus: root.fontStatus
                onChooseBackgroundRequested: root.chooseBackgroundImage()
                onSaveFontsRequested: root.saveFonts()
                onResetMenuRequested: function (r, s, x, y) { root.openRowResetMenu(r, s, x, y) }
            }

            ScrollBar {
                target: root.page === "appearance" ? appearancePage : null
                anchors.right: parent.right
                anchors.rightMargin: 18
                anchors.top: parent.top
                anchors.bottom: parent.bottom
            }

            // ------------------------------------------------------- shortcuts
            SettingsShortcutsPage {
                id: shortcutsPage
                anchors.fill: parent
                visible: root.page === "shortcuts"
                rows: root.shortcutRows
                shortcutMap: root.shortcutMap
                errorText: root.shortcutError
                bindingForFn: root.bindingFor
                bindingTextFn: root.bindingText
                onCaptureRequested: function (id, label) { root.beginCapture(id, label) }
                onResetAllRequested: {
                    root.shortcutError = ""
                    Workspace.resetShortcuts()
                }
                onResetOneRequested: function (id) {
                    root.shortcutError = ""
                    Workspace.resetShortcut(id)
                }
            }

            // --------------------------------------------------------- actions
            SettingsActionsPage {
                id: actionsPage
                anchors.fill: parent
                visible: root.page === "actions"
                actionDefinitions: root.actionDefinitions
                onRefreshRequested: root.refreshActions()
            }

            ScrollBar {
                target: root.page === "actions" ? actionsPage : null
                anchors.right: parent.right
                anchors.rightMargin: 18
                anchors.top: parent.top
                anchors.bottom: parent.bottom
            }

            // -------------------------------------------------------- terminal
            SettingsTerminalPage {
                id: terminalPage
                anchors.fill: parent
                visible: root.page === "terminal"
                errorText: root.terminalError
                statusText: root.terminalStatus
                onSaveRequested: root.saveTerminal()
                onShellMenuRequested: function (anchor) { root.openShellMenu(anchor) }
                onInstallIntegrationRequested: root.installShellIntegration()
                onResetMenuRequested: function (r, s, x, y) { root.openRowResetMenu(r, s, x, y) }
            }

            ScrollBar {
                target: root.page === "terminal" ? terminalPage : null
                anchors.right: parent.right
                anchors.rightMargin: 18
                anchors.top: parent.top
                anchors.bottom: parent.bottom
            }

            // ------------------------------------------------------------ tags
            SettingsTagsPage {
                id: tagsPage
                anchors.fill: parent
                visible: root.page === "tags"
                tagRevision: root.tagRevision
                tagError: root.tagError
                tagTaskStatus: root.tagTaskStatus
                tagTaskFailed: root.tagTaskFailed
                onCreateRequested: function (name, color) { root.createTag(name, color) }
                onUpdateRequested: function (id, name, color) { root.updateTag(id, name, color) }
                onRemoveRequested: function (id) { root.removeTag(id) }
                onExportRequested: root.chooseTagExport()
                onImportRequested: root.chooseTagImport()
                onRebuildRequested: root.rebuildTagIndex()
                onClearTaskStatusRequested: root.tagTaskStatus = ""
            }

            // ------------------------------------------------------------ logs
            SettingsLogsPage {
                id: logsPage
                anchors.fill: parent
                visible: root.page === "logs"
            }

            ScrollBar {
                target: root.page === "logs" ? logsPage : null
                anchors.right: parent.right
                anchors.rightMargin: 18
                anchors.top: parent.top
                anchors.bottom: parent.bottom
            }
        }

        /// The terminal page's shell picker. Rows come from the cached probe,
        /// so each open only serializes the profiles.
        Menu {
            id: shellMenu
            anchors.fill: parent
            dark: root.dark
            onActionTriggered: function (id) {
                root.pickShellProfile(id)
            }
        }

        /// §6.2: the per-row context menu. It carries the reset, so the row's
        /// secondary operation has an entrance that is neither hover nor a
        /// tab stop of its own.
        Menu {
            id: rowMenu
            anchors.fill: parent
            dark: root.dark
            property var resetTarget: null
            onActionTriggered: function (id) {
                if (id === "reset" && rowMenu.resetTarget !== null)
                    rowMenu.resetTarget.reset()
            }
        }

        // ------------------------------------------------------------ capture
        ModalOverlay {
            id: captureOverlay
            anchors.fill: parent
            active: root.captureId !== ""
            dark: root.dark
            accessibleTitle: qsTr("设置快捷键")
            panelWidth: Math.min(440, root.width - 64)
            panelHeight: 176
            radius: Theme.radiusControl
            closeOnScrim: false
            interceptKeys: false

            FocusScope {
                id: captureLayer
                anchors.fill: parent
                focus: true

                Keys.onPressed: function (event) {
                    root.handleCaptureKey(event)
                }

                Column {
                    anchors.fill: parent
                    anchors.margins: 22
                    spacing: 14

                    Row {
                        width: parent.width
                        spacing: 10

                        Rectangle {
                            width: 32
                            height: 32
                            radius: 10
                            color: Theme.primaryContainer
                            anchors.verticalCenter: parent.verticalCenter

                            Glyph {
                                anchors.centerIn: parent
                                width: 16
                                height: 16
                                kind: "list"
                                tint: Theme.inkOnPrimaryContainer
                            }
                        }

                        Text {
                            width: parent.width - 42
                            anchors.verticalCenter: parent.verticalCenter
                            text: qsTr("为“%1”录制快捷键").arg(root.captureLabel)
                            color: root.textColor
                            font.pixelSize: Theme.typeBody
                            font.weight: Theme.weightEmphasis
                            elide: Text.ElideRight
                        }
                    }

                    Rectangle {
                        width: parent.width
                        height: 50
                        radius: Theme.radiusSegOuter
                        color: Theme.surfaceContainer
                        border.width: 2
                        border.color: root.accent

                        Text {
                            anchors.centerIn: parent
                            text: qsTr("按下新的组合键…")
                            color: Theme.inkOnSurfaceVariant
                            font.pixelSize: Theme.typeBody
                        }
                    }

                    Row {
                        spacing: 8

                        Rectangle {
                            height: 22
                            width: clearHint.implicitWidth + 14
                            radius: 11
                            color: clearHintMouse.containsMouse ? Theme.hover : Theme.surfaceContainer

                            Accessible.role: Accessible.Button
                            Accessible.name: qsTr("Backspace 清除绑定")
                            Accessible.onPressAction: root.commitCapture("")

                            Text {
                                id: clearHint
                                anchors.centerIn: parent
                                text: qsTr("Backspace 清除绑定")
                                color: Theme.inkOnSurfaceVariant
                                font.pixelSize: Theme.typeMicro
                            }

                            MouseArea {
                                id: clearHintMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: root.commitCapture("")
                            }
                        }

                        Rectangle {
                            height: 22
                            width: cancelHint.implicitWidth + 14
                            radius: 11
                            color: cancelHintMouse.containsMouse ? Theme.hover : Theme.surfaceContainer

                            Accessible.role: Accessible.Button
                            Accessible.name: qsTr("Esc 取消")
                            Accessible.onPressAction: root.cancelCapture()

                            Text {
                                id: cancelHint
                                anchors.centerIn: parent
                                text: qsTr("Esc 取消")
                                color: Theme.inkOnSurfaceVariant
                                font.pixelSize: Theme.typeMicro
                            }

                            MouseArea {
                                id: cancelHintMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: root.cancelCapture()
                            }
                        }
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------ components
    /// A rail destination. The selection itself is the shared indicator the
    /// rail slides between rows (see `navIndicator`); a row only paints its
    /// hover layer, ripple and focus ring, and switches its ink when current.
    component NavItem: Item {
        id: nav

        property string label: ""
        property string value: ""
        property string glyph: ""
        readonly property bool current: root.page === nav.value

        width: parent ? parent.width : 0
        height: 44

        /// The settings pages are a tab list: the label is the name and the
        /// current page is the selection.
        Accessible.role: Accessible.PageTab
        Accessible.name: nav.label
        Accessible.selectable: true
        Accessible.selected: nav.current
        Accessible.onPressAction: root.goToPage(nav.value)

        activeFocusOnTab: true
        Keys.onReturnPressed: {
            navRipple.pulse()
            root.goToPage(nav.value)
        }
        Keys.onSpacePressed: {
            navRipple.pulse()
            root.goToPage(nav.value)
        }

        Rectangle {
            anchors.fill: parent
            radius: height / 2
            color: Theme.hover
            opacity: navMouse.containsMouse && !nav.current ? 1 : 0

            Behavior on opacity {
                enabled: Theme.motion
                NumberAnimation {
                    duration: Theme.motionFast
                    easing.type: Theme.motionEaseEffects
                }
            }
        }

        InkRipple {
            id: navRipple
            radius: nav.height / 2
        }

        Rectangle {
            anchors.fill: parent
            radius: height / 2
            color: "transparent"
            border.width: 2
            border.color: Theme.accent
            visible: nav.activeFocus
        }

        Glyph {
            x: 18
            anchors.verticalCenter: parent.verticalCenter
            width: 20
            height: 20
            kind: nav.glyph
            tint: nav.current ? Theme.inkOnSecondaryContainer : Theme.inkOnSurfaceVariant
        }

        Text {
            anchors.left: parent.left
            anchors.leftMargin: 52
            anchors.right: parent.right
            anchors.rightMargin: 16
            anchors.verticalCenter: parent.verticalCenter
            text: nav.label
            color: nav.current ? Theme.inkOnSecondaryContainer : Theme.inkOnSurfaceVariant
            font.pixelSize: Theme.typeBody
            font.weight: nav.current ? Theme.weightEmphasis : Font.Normal
            textFormat: Text.PlainText
            elide: Text.ElideRight
        }

        MouseArea {
            id: navMouse
            anchors.fill: parent
            hoverEnabled: true
            cursorShape: Qt.PointingHandCursor
            onPressed: function (mouse) { navRipple.burst(mouse.x, mouse.y) }
            onReleased: navRipple.release()
            onCanceled: navRipple.release()
            onClicked: root.goToPage(nav.value)
        }
    }

    /// The dialog hands back a URL; the preference stores a native path so the
    /// INI stays readable and `Image.source` can rebuild the URL.
    function localPath(url: var): string {
        let text = String(url)
        if (text.startsWith("file:///"))
            text = text.substring(Qt.platform.os === "windows" ? 8 : 7)
        else if (text.startsWith("file://"))
            text = text.substring(7)
        return decodeURIComponent(text)
    }

    /// Starts the image picker where people keep images: XDG's `Pictures`
    /// when it exists, otherwise the home folder. Localized user-dirs names
    /// are not guessed; the home fallback covers them.
    function picturesFolder(): string {
        const home = String(Workspace.homeDirectory || "").replace(/[\\/]+$/, "")
        if (home === "")
            return ""
        const pictures = home + "/Pictures"
        return Workspace.pathIsDirectory(pictures) ? pictures : home
    }

    function chooseBackgroundImage(): void {
        if (!root.customFilePicker) {
            backgroundDialog.open()
            return
        }
        root.filePicker.pick({
            title: qsTr("选择背景图片"),
            mode: "open",
            nameFilters: [qsTr("图片") + " (*.png *.jpg *.jpeg *.webp *.bmp *.gif)"],
            startFolder: root.picturesFolder()
        }, function (path) {
            ExplorerPrefs.setString("backgroundImage", path)
        })
    }

    function chooseTagImport(): void {
        if (!root.customFilePicker) {
            tagImportDialog.open()
            return
        }
        root.filePicker.pick({
            title: qsTr("导入标签定义"),
            mode: "open",
            nameFilters: [qsTr("标签定义") + " (*.toml)"]
        }, function (path) {
            root.importTags(path)
        })
    }

    function chooseTagExport(): void {
        if (!root.customFilePicker) {
            tagExportDialog.open()
            return
        }
        root.filePicker.pick({
            title: qsTr("导出标签定义"),
            mode: "save",
            defaultSuffix: "toml",
            nameFilters: [qsTr("标签定义") + " (*.toml)"]
        }, function (path) {
            root.exportTags(path)
        })
    }

    function chooseConfigBundleExport(): void {
        if (!root.customFilePicker) {
            configExportDialog.open()
            return
        }
        root.filePicker.pick({
            title: qsTr("导出配置包"),
            mode: "save",
            defaultSuffix: "zip",
            nameFilters: [qsTr("配置包") + " (*.zip)"]
        }, function (path) {
            root.exportConfigBundle(path)
        })
    }

    function chooseConfigBundleImport(): void {
        if (!root.customFilePicker) {
            configImportDialog.open()
            return
        }
        root.filePicker.pick({
            title: qsTr("导入配置包"),
            mode: "open",
            nameFilters: [qsTr("配置包") + " (*.zip)"]
        }, function (path) {
            root.importConfigBundle(path)
        })
    }

    FileDialog {
        id: backgroundDialog
        title: qsTr("选择背景图片")
        nameFilters: [qsTr("图片") + " (*.png *.jpg *.jpeg *.webp *.bmp *.gif)"]
        onAccepted: ExplorerPrefs.setString("backgroundImage",
                                            root.localPath(selectedFile))
    }

    /// Tag definitions are the same `tags.toml` document the config directory
    /// holds, so both dialogs offer exactly one filter.
    FileDialog {
        id: tagImportDialog
        title: qsTr("导入标签定义")
        nameFilters: [qsTr("标签定义") + " (*.toml)"]
        onAccepted: root.importTags(root.localPath(selectedFile))
    }

    FileDialog {
        id: tagExportDialog
        title: qsTr("导出标签定义")
        fileMode: FileDialog.SaveFile
        defaultSuffix: "toml"
        nameFilters: [qsTr("标签定义") + " (*.toml)"]
        onAccepted: root.exportTags(root.localPath(selectedFile))
    }

    FileDialog {
        id: configExportDialog
        title: qsTr("导出配置包")
        fileMode: FileDialog.SaveFile
        defaultSuffix: "zip"
        nameFilters: [qsTr("配置包") + " (*.zip)"]
        onAccepted: root.exportConfigBundle(root.localPath(selectedFile))
    }

    FileDialog {
        id: configImportDialog
        title: qsTr("导入配置包")
        nameFilters: [qsTr("配置包") + " (*.zip)"]
        onAccepted: root.importConfigBundle(root.localPath(selectedFile))
    }
}
