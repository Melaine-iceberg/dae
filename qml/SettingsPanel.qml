pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Dialogs
import QtQuick.Shapes
import QtQml.Models
import Qt.labs.synchronizer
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
    /// Which of the eight fixed tag colours the next tag gets. A picked option
    /// is stored as its light hex, so a tag keeps its identity across themes.
    property int draftTagIndex: 0
    /// Outcome of the last export/import/rebuild. `tagTaskFailed` only picks
    /// the colour; the text says what happened, including the skipped
    /// definitions an import refused.
    property string tagTaskStatus: ""
    property bool tagTaskFailed: false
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
        draftName.text = ""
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
                    ? qsTr("dae 已注册，等待系统确认")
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
          keywords: "动效 减少动效 窗口材质 云母 亚克力 背景效果 毛玻璃 启动 主页小部件 motion animation reduce material mica acrylic blur frosted glass home motionScheme reduceMotion material blur frostedGlass shellFirst hiddenHomeSections" },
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
                { id: "explorer.toggleHidden", label: qsTr("显示隐藏文件") },
                { id: "explorer.rename", label: qsTr("重命名") },
                { id: "explorer.preview", label: qsTr("预览") },
                { id: "explorer.switchPane", label: qsTr("切换窗格") },
                { id: "explorer.properties", label: qsTr("属性") },
                { id: "explorer.refresh", label: qsTr("刷新") },
                { id: "explorer.newFolder", label: qsTr("新建文件夹") },
                { id: "explorer.toggleSplit", label: qsTr("切换分屏") },
                { id: "explorer.displayOptions", label: qsTr("显示选项") },
                { id: "explorer.filters", label: qsTr("过滤") },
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
        sizeInput.text = Workspace.terminalFontSize
        terminalSizeScroll.value = Workspace.terminalFontSize
        heightInput.text = Workspace.terminalLineHeight.toFixed(2)
        familyInput.text = Workspace.terminalFontFamily
        shellInput.text = ExplorerPrefs.terminalShell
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

    function openShellMenu(anchor): void {
        const point = anchor.mapToItem(null, 0, anchor.height)
        shellMenu.openAt(point.x, point.y, root.shellMenuItems())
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
            shellInput.text = profile.program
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
        uiFontInput.text = Appearance.uiFontFamily
        monoFontInput.text = Appearance.monoFontFamily
    }

    function saveFonts(): void {
        const ui = uiFontInput.text.trim()
        const mono = monoFontInput.text.trim()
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
    property string newActionName: ""
    property string newActionCommand: "code"
    property string newActionArgs: "%d"
    property string newActionSelection: "directory"
    property string newActionExtensions: ""
    property string newActionCategories: ""
    property string newActionPlacement: "submenu"
    property bool newActionTerminal: false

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
        case "Confirm dae on the Default apps page in Windows Settings.":
            return qsTr("Windows 需要你在系统设置的「默认应用」页确认 dae。")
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
        const size = parseInt(sizeInput.text, 10)
        const lineHeight = parseFloat(heightInput.text)
        if (!(size >= 8 && size <= 24)) {
            root.terminalError = qsTr("字号需要在 8 到 24 之间")
            return
        }
        if (!(lineHeight >= 0.8 && lineHeight <= 3.0)) {
            root.terminalError = qsTr("行高需要在 0.80 到 3.00 之间")
            return
        }
        Workspace.saveTerminalSettings(size, lineHeight, familyInput.text)
        ExplorerPrefs.setString("terminalShell", shellInput.text)
        root.terminalError = ""
        root.terminalStatus = qsTr("已保存")
        terminalStatusTimer.restart()
    }

    // Escape is owned by ShellWindow's single modal handler; while a key is
    // being recorded that handler is disabled and the capture layer cancels
    // instead of closing the whole panel.

    /// Material 2026 Wrapped segmented group. A section is no longer one
    /// plate with hairlines between its rows: every visible child sits on its
    /// own tonal segment, neighbours 2 dp apart, the group's outer corners
    /// generous (`radiusSegOuter`) and the joins tight (`radiusSegInner`) —
    /// the segmented list M3's 2026 list update recommends for settings.
    ///
    /// The tiles are painted here, behind the content column, so rows and
    /// blocks stay plain items and a hidden child (a Linux-only row) simply
    /// drops out of the run, re-rounding its neighbours. A child whose
    /// `segmentJoin` is true shares the previous child's tile — a label row
    /// and the chip flow under it read as one segment.
    component SettingsCard: Item {
        id: card

        default property alias content: cardColumn.data

        width: parent ? parent.width : 0
        height: cardColumn.implicitHeight

        // The children are typed `Item`; the two optional segment hints are
        // declared by SettingsRow and SettingsBlock only.
        // qmllint disable missing-property
        readonly property var segments: {
            const out = []
            const kids = cardColumn.children
            for (let index = 0; index < kids.length; index += 1) {
                const kid = kids[index]
                if (!kid.visible || kid.height <= 0)
                    continue
                if (kid.segmentJoin === true && out.length > 0) {
                    const previous = out[out.length - 1]
                    previous.h = kid.y + kid.height - previous.y
                    continue
                }
                out.push({
                    y: kid.y,
                    h: kid.height,
                    row: kid.isSettingsRow === true ? kid : null
                })
            }
            return out
        }
        // qmllint enable missing-property

        Repeater {
            model: card.segments

            delegate: Rectangle {
                id: tile

                required property var modelData
                required property int index

                readonly property real topCorner: tile.index === 0
                    ? Theme.radiusSegOuter : Theme.radiusSegInner
                readonly property real bottomCorner: tile.index === card.segments.length - 1
                    ? Theme.radiusSegOuter : Theme.radiusSegInner
                // qmllint disable missing-property
                readonly property bool hovered: tile.modelData.row !== null
                    && tile.modelData.row.hovered === true
                // qmllint enable missing-property

                y: tile.modelData.y
                width: card.width
                height: tile.modelData.h
                topLeftRadius: tile.topCorner
                topRightRadius: tile.topCorner
                bottomLeftRadius: tile.bottomCorner
                bottomRightRadius: tile.bottomCorner
                color: Theme.raised

                /// The M3 hover state layer, on the segment rather than a
                /// smaller plate inside it: the whole row is the target.
                Rectangle {
                    anchors.fill: parent
                    topLeftRadius: tile.topCorner
                    topRightRadius: tile.topCorner
                    bottomLeftRadius: tile.bottomCorner
                    bottomRightRadius: tile.bottomCorner
                    color: Theme.hover
                    opacity: tile.hovered ? 1 : 0

                    Behavior on opacity {
                        enabled: Theme.motion
                        NumberAnimation {
                            duration: Theme.motionFast
                            easing.type: Theme.motionEaseEffects
                        }
                    }
                }
            }
        }

        Column {
            id: cardColumn
            x: 16
            width: card.width - 32
            spacing: 2
        }
    }

    /// A free-form segment for content that is not a key/value row: a chip
    /// flow, a status block, a pair of buttons. It only adds the segment's
    /// vertical padding; `segmentJoin` folds it into the row above.
    component SettingsBlock: Column {
        property bool segmentJoin: false

        width: parent ? parent.width : 0
        topPadding: segmentJoin ? 0 : 16
        bottomPadding: 16
        spacing: 12
    }

    /// The page's hero: a tonal shape badge carrying the destination's mark
    /// beside a headline. The badge springs in each time the page is shown,
    /// the one piece of expressive motion a settings page can afford.
    component PageHeader: Item {
        id: header

        property string title: ""
        property string glyph: ""
        default property alias trailing: trailingHost.data

        width: parent ? parent.width : 0
        height: 84

        onVisibleChanged: {
            if (header.visible && Theme.motion)
                badgeEntrance.restart()
        }

        Rectangle {
            id: badge

            x: 0
            anchors.verticalCenter: parent.verticalCenter
            width: 48
            height: 48
            radius: Theme.radiusControl
            color: Theme.primaryContainer

            Glyph {
                anchors.centerIn: parent
                width: 24
                height: 24
                kind: header.glyph
                tint: Theme.inkOnPrimaryContainer
            }

            SequentialAnimation {
                id: badgeEntrance

                ParallelAnimation {
                    PropertyAction { target: badge; property: "scale"; value: 0.92 }
                    PropertyAction { target: badge; property: "opacity"; value: 0.6 }
                }
                ParallelAnimation {
                    NumberAnimation {
                        target: badge
                        property: "scale"
                        to: 1
                        duration: Theme.motionFast
                        easing.type: Theme.motionEaseEffects
                    }
                    NumberAnimation {
                        target: badge
                        property: "opacity"
                        to: 1
                        duration: Theme.motionFast
                        easing.type: Theme.motionEaseEffects
                    }
                }
            }
        }

        Text {
            anchors.left: badge.right
            anchors.leftMargin: 16
            anchors.right: trailingHost.left
            anchors.rightMargin: 12
            anchors.verticalCenter: parent.verticalCenter
            text: header.title
            color: root.textColor
            font.pixelSize: Theme.typeHeadlineSmall
            font.weight: Font.Medium
            textFormat: Text.PlainText
            elide: Text.ElideRight
            Accessible.role: Accessible.Heading
            Accessible.name: header.title
        }

        Item {
            id: trailingHost
            anchors.right: parent.right
            anchors.verticalCenter: parent.verticalCenter
            width: childrenRect.width
            height: childrenRect.height
        }
    }

    /// A section label above a segmented group: primary-tinted, inset to the
    /// segment's content edge, and the only space between two groups.
    component SectionHeader: Item {
        property alias text: sectionLabel.text

        width: parent ? parent.width : 0
        height: 44

        Text {
            id: sectionLabel
            x: 16
            anchors.bottom: parent.bottom
            anchors.bottomMargin: 10
            color: Theme.readableInk(Theme.inset, Theme.accent)
            font.pixelSize: Theme.typeRow
            font.weight: Theme.weightEmphasis
            textFormat: Text.PlainText
            Accessible.role: Accessible.Heading
            Accessible.name: text
        }
    }

    /// §11.7: settings is a page, and every key-value row carries the control
    /// on the right and a per-row default beside it.
    component SettingsRow: Item {
        id: setting

        property string label
        property string description
        property bool showReset: true
        default property alias control: controlHost.data
        signal reset()

        /// Read by SettingsCard: a row's segment carries the hover layer.
        readonly property bool isSettingsRow: true
        readonly property bool segmentJoin: false
        readonly property bool hovered: rowHover.hovered

        width: parent ? parent.width : 0
        /// Each row is its own segment now, so it gets the breathing room a
        /// divider used to fake: 52 dp for a single line, 64 with a note.
        /// Still well short of the 56–88 dp touch rows; this is a desktop.
        height: Math.max(setting.description !== "" ? 64 : 52,
                         controlHost.height + 20)

        HoverHandler {
            id: rowHover
        }

        Column {
            anchors.left: parent.left
            anchors.verticalCenter: parent.verticalCenter
            width: Math.max(80, controlHost.x - 16)
            spacing: 2

            Text {
                width: parent.width
                text: setting.label
                color: root.textColor
                font.pixelSize: Theme.typeBody
                textFormat: Text.PlainText
                elide: Text.ElideRight
            }

            Text {
                visible: setting.description !== ""
                width: parent.width
                text: setting.description
                color: Theme.inkOnSurfaceVariant
                font.pixelSize: Theme.typeCaption
                textFormat: Text.PlainText
                elide: Text.ElideRight
            }
        }

        Item {
            id: controlHost
            anchors.right: setting.showReset ? resetButton.left : parent.right
            anchors.rightMargin: setting.showReset ? 8 : 0
            anchors.verticalCenter: parent.verticalCenter
            width: childrenRect.width
            height: childrenRect.height
        }

        /// §6.2: keyboard focus anywhere inside the row shows the reset, not
        /// only focus on the mark itself. `activeFocus` does not climb to an
        /// ancestor, so the row asks its own subtree; the reads inside the walk
        /// are what make the binding below re-evaluate when focus moves.
        function subtreeFocused(item: var): bool {
            if (item === null || item === undefined)
                return false
            if (item.activeFocus === true)
                return true
            const kids = item.children
            if (kids === undefined)
                return false
            for (let index = 0; index < kids.length; index += 1) {
                if (setting.subtreeFocused(kids[index]))
                    return true
            }
            return false
        }

        readonly property bool rowFocused: setting.subtreeFocused(setting)

        /// The reset is a hint, not a column of its own: a 28 dp undo mark
        /// that fades in on hover or focus. Fourteen "恢复默认" labels stacked
        /// at the right edge turned the page into a wall of grey text and
        /// pushed every control 80 dp away from the edge it belonged to.
        Rectangle {
            id: resetButton
            visible: setting.showReset
            anchors.right: parent.right
            anchors.rightMargin: 4
            anchors.verticalCenter: parent.verticalCenter
            width: 28
            height: 28
            radius: Theme.radiusFull
            color: resetMouse.containsMouse ? Theme.hover : "transparent"
            opacity: rowHover.hovered || resetMouse.containsMouse
                || resetButton.activeFocus || setting.rowFocused ? 1 : 0
            Behavior on opacity {
                enabled: Theme.motion
                NumberAnimation {
                    duration: Theme.motionFast
                    easing.type: Easing.OutCubic
                }
            }

            activeFocusOnTab: true
            Keys.onReturnPressed: setting.reset()
            Keys.onSpacePressed: setting.reset()

            Rectangle {
                anchors.fill: parent
                anchors.margins: -2
                radius: Theme.radiusFull
                color: "transparent"
                border.width: 2
                border.color: Theme.accent
                visible: resetButton.activeFocus
            }

            Glyph {
                anchors.centerIn: parent
                width: 14
                height: 14
                kind: "undo"
                tint: resetMouse.containsMouse ? root.textColor : root.mutedColor
            }

            ToolTip {
                text: qsTr("恢复默认")
            }

            MouseArea {
                id: resetMouse
                Accessible.role: Accessible.Button
                Accessible.name: qsTr("恢复%1的默认值").arg(setting.label)
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onClicked: setting.reset()
            }
        }

        /// §6.2: the reset's second entrance. Hover and focus show the mark;
        /// a right click anywhere on the row opens the same action, so the
        /// secondary operation is never reachable by hover alone.
        MouseArea {
            id: rowContextMouse
            anchors.fill: parent
            z: -1
            acceptedButtons: Qt.RightButton
            /// The row's own control and the reset button carry the keyboard
            /// path; this surface is the pointer's way to the same action.
            Accessible.ignored: true
            onPressed: function (mouse) {
                mouse.accepted = true
                if (!setting.showReset)
                    return
                rowMenu.resetTarget = setting
                const point = rowContextMouse.mapToItem(rowMenu, mouse.x, mouse.y)
                rowMenu.openAt(point.x, point.y, [
                    { id: "reset", label: qsTr("恢复默认值"), glyph: "undo" }
                ])
            }
        }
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
            width: panel.width < 900 ? 216 : 264
            height: parent.height
            color: "transparent"

            Text {
                x: 24
                y: 22
                text: qsTr("设置")
                color: root.textColor
                font.pixelSize: Theme.typeTitleLarge
                font.weight: Font.Medium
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
            readonly property int maxWidth: 880 + 48

            x: sidebar.width + Math.max(0, Math.round(
                (parent.width - sidebar.width - content.width) / 2))
            width: Math.min(content.maxWidth, parent.width - sidebar.width)
            height: parent.height

            // --------------------------------------------------------- general
            Flickable {
                id: generalPage

                anchors.fill: parent
                visible: root.page === "general"
                contentWidth: width
                contentHeight: generalColumn.implicitHeight + 48
                clip: true
                flickableDirection: Flickable.VerticalFlick
                boundsBehavior: Flickable.StopAtBounds

                Column {
                    id: generalColumn

                    x: 24
                    y: 20
                    width: Math.min(880, Math.max(320, content.width - 48))
                    spacing: 0

                    PageHeader {
                        title: qsTr("常规与工具栏")
                        glyph: "gear"
                    }

                    SectionHeader {
                        text: qsTr("浏览与交互")
                    }

                    SettingsCard {
                    SettingsRow {
                        label: qsTr("项目打开方式")
                        onReset: ExplorerPrefs.setBool("singleClickOpen", false)

                        Row {
                            spacing: 2
                            ChoiceChip {
                                label: qsTr("双击打开")
                                selected: !ExplorerPrefs.singleClickOpen
                                onClicked: ExplorerPrefs.setBool("singleClickOpen", false)
                            }
                            ChoiceChip {
                                label: qsTr("单击打开")
                                selected: ExplorerPrefs.singleClickOpen
                                onClicked: ExplorerPrefs.setBool("singleClickOpen", true)
                            }
                        }
                    }

                    SettingsRow {
                        label: qsTr("直接键入行为")
                        onReset: ExplorerPrefs.setString("typingAction", "jump")

                        Row {
                            spacing: 2
                            ChoiceChip {
                                label: qsTr("跳行定位")
                                selected: ExplorerPrefs.typingAction !== "filter"
                                onClicked: ExplorerPrefs.setString("typingAction", "jump")
                            }
                            ChoiceChip {
                                label: qsTr("即时过滤")
                                selected: ExplorerPrefs.typingAction === "filter"
                                onClicked: ExplorerPrefs.setString("typingAction", "filter")
                            }
                        }
                    }

                    SettingsRow {
                        label: qsTr("时间显示")
                        onReset: ExplorerPrefs.setString("timestampFormat", "relative")

                        Row {
                            spacing: 2
                            ChoiceChip {
                                label: qsTr("相对时间")
                                selected: ExplorerPrefs.timestampFormat !== "absolute"
                                onClicked: ExplorerPrefs.setString("timestampFormat", "relative")
                            }
                            ChoiceChip {
                                label: qsTr("完整时间")
                                selected: ExplorerPrefs.timestampFormat === "absolute"
                                onClicked: ExplorerPrefs.setString("timestampFormat", "absolute")
                            }
                        }
                    }

                    SettingsRow {
                        label: qsTr("大小单位")
                        onReset: ExplorerPrefs.setString("sizeUnits", "binary")

                        Row {
                            spacing: 2
                            ChoiceChip {
                                label: qsTr("二进制 (KiB)")
                                selected: ExplorerPrefs.sizeUnits !== "decimal"
                                onClicked: ExplorerPrefs.setString("sizeUnits", "binary")
                            }
                            ChoiceChip {
                                label: qsTr("十进制 (KB)")
                                selected: ExplorerPrefs.sizeUnits === "decimal"
                                onClicked: ExplorerPrefs.setString("sizeUnits", "decimal")
                            }
                        }
                    }

                    SettingsRow {
                        label: qsTr("新建标签页")
                        onReset: ExplorerPrefs.setString("newTabTarget", "current")

                        Row {
                            spacing: 2
                            ChoiceChip {
                                label: qsTr("当前目录")
                                selected: ExplorerPrefs.newTabTarget === "current"
                                onClicked: ExplorerPrefs.setString("newTabTarget", "current")
                            }
                            ChoiceChip {
                                label: qsTr("主目录")
                                selected: ExplorerPrefs.newTabTarget === "home"
                                onClicked: ExplorerPrefs.setString("newTabTarget", "home")
                            }
                            ChoiceChip {
                                label: qsTr("概览页")
                                selected: ExplorerPrefs.newTabTarget === "overview"
                                onClicked: ExplorerPrefs.setString("newTabTarget", "overview")
                            }
                        }
                    }

                    SettingsRow {
                        visible: Qt.platform.os === "windows"
                        label: qsTr("属性对话框")
                        onReset: ExplorerPrefs.setBool("nativeProperties", false)

                        Row {
                            spacing: 2
                            ChoiceChip {
                                label: qsTr("内置属性页")
                                selected: !ExplorerPrefs.nativeProperties
                                onClicked: ExplorerPrefs.setBool("nativeProperties", false)
                            }
                            ChoiceChip {
                                label: qsTr("系统原生")
                                selected: ExplorerPrefs.nativeProperties
                                onClicked: ExplorerPrefs.setBool("nativeProperties", true)
                            }
                        }
                    }

                    SettingsRow {
                        label: qsTr("启动时恢复标签页")
                        onReset: ExplorerPrefs.setBool("restoreSession", true)

                        Row {
                            spacing: 2
                            ChoiceChip {
                                label: qsTr("关闭")
                                selected: !ExplorerPrefs.restoreSession
                                onClicked: ExplorerPrefs.setBool("restoreSession", false)
                            }
                            ChoiceChip {
                                label: qsTr("开启")
                                selected: ExplorerPrefs.restoreSession
                                onClicked: ExplorerPrefs.setBool("restoreSession", true)
                            }
                        }
                    }
                    }


                    SectionHeader {
                        text: qsTr("复制与移动")
                        visible: Qt.platform.os === "linux"
                    }

                    SettingsCard {
                        visible: Qt.platform.os === "linux"

                        SettingsRow {
                        visible: Qt.platform.os === "linux"
                        label: qsTr("保留完整元数据")
                        onReset: Workspace.applyPreserveCopyMetadata(true)

                        Row {
                            spacing: 2
                            ChoiceChip {
                                label: qsTr("完整保留")
                                selected: Workspace.preserveCopyMetadata
                                onClicked: Workspace.applyPreserveCopyMetadata(true)
                            }
                            ChoiceChip {
                                label: qsTr("仅基本权限")
                                selected: !Workspace.preserveCopyMetadata
                                onClicked: Workspace.applyPreserveCopyMetadata(false)
                            }
                        }
                    }
                    }

                    SectionHeader {
                        text: qsTr("图形渲染")
                        visible: Qt.platform.os === "linux"
                    }

                    SettingsCard {
                        visible: Qt.platform.os === "linux"

                        SettingsRow {
                        visible: Qt.platform.os === "linux"
                        label: qsTr("Vulkan 渲染后端")
                        onReset: ExplorerPrefs.setBool("vulkanRhi", false)

                        Row {
                            spacing: 2
                            ChoiceChip {
                                label: qsTr("开启")
                                selected: ExplorerPrefs.vulkanRhi
                                onClicked: ExplorerPrefs.setBool("vulkanRhi", true)
                            }
                            ChoiceChip {
                                label: qsTr("关闭")
                                selected: !ExplorerPrefs.vulkanRhi
                                onClicked: ExplorerPrefs.setBool("vulkanRhi", false)
                            }
                        }
                    }
                    }


                    SectionHeader {
                        text: qsTr("文件列表")
                        visible: Qt.platform.os === "linux"
                    }

                    SettingsCard {
                        visible: Qt.platform.os === "linux"

                        SettingsRow {
                            visible: Qt.platform.os === "linux"
                            label: qsTr("懒加载元数据")
                            onReset: ExplorerPrefs.setBool("lazyMetadata", false)

                            Row {
                                spacing: 2
                                ChoiceChip {
                                    label: qsTr("关闭")
                                    selected: !ExplorerPrefs.lazyMetadata
                                    onClicked: ExplorerPrefs.setBool("lazyMetadata", false)
                                }
                                ChoiceChip {
                                    label: qsTr("开启")
                                    selected: ExplorerPrefs.lazyMetadata
                                    onClicked: ExplorerPrefs.setBool("lazyMetadata", true)
                                }
                            }
                        }
                    }


                    SectionHeader {
                        text: qsTr("删除与安全确认")
                    }

                    SettingsCard {
                    SettingsRow {
                        label: qsTr("移到回收站前确认")
                        onReset: ExplorerPrefs.setBool("confirmTrash", false)

                        Row {
                            spacing: 2
                            ChoiceChip {
                                label: qsTr("直接移入")
                                selected: !ExplorerPrefs.confirmTrash
                                onClicked: ExplorerPrefs.setBool("confirmTrash", false)
                            }
                            ChoiceChip {
                                label: qsTr("弹窗确认")
                                selected: ExplorerPrefs.confirmTrash
                                onClicked: ExplorerPrefs.setBool("confirmTrash", true)
                            }
                        }
                    }

                    SettingsRow {
                        label: qsTr("永久删除前确认")
                        onReset: ExplorerPrefs.setBool("confirmDelete", true)

                        Row {
                            spacing: 2
                            ChoiceChip {
                                label: qsTr("直接删除")
                                selected: !ExplorerPrefs.confirmDelete
                                onClicked: ExplorerPrefs.setBool("confirmDelete", false)
                            }
                            ChoiceChip {
                                label: qsTr("弹窗确认")
                                selected: ExplorerPrefs.confirmDelete
                                onClicked: ExplorerPrefs.setBool("confirmDelete", true)
                            }
                        }
                    }
                    }


                    SectionHeader {
                        text: qsTr("工具栏按钮")
                    }

                    SettingsCard {
                        SettingsBlock {
                            Flow {
                                width: parent.width
                                spacing: 8

                                Repeater {
                                    model: [
                                        { id: "newFolder", label: qsTr("新建文件夹") },
                                        { id: "split", label: qsTr("分栏开关") },
                                        { id: "terminal", label: qsTr("终端开关") },
                                        { id: "copyPath", label: qsTr("复制当前路径") },
                                        { id: "hidden", label: qsTr("隐藏文件开关") }
                                    ]

                                    delegate: ChoiceChip {
                                        required property var modelData
                                        Accessible.role: Accessible.CheckBox
                                        connected: false
                                        label: modelData.label
                                        selected: root.hasToolbarExtra(modelData.id)
                                        onClicked: root.toggleToolbarExtra(modelData.id)
                                    }
                                }
                            }
                        }

                        SettingsRow {
                            label: qsTr("工具栏默认布局")
                            showReset: false

                            SecondaryButton {
                                size: "md"
                                label: qsTr("恢复默认")
                                Accessible.name: qsTr("恢复默认工具栏")
                                onClicked: {
                                    ExplorerPrefs.setString("toolbarLeading",
                                                            "back,forward,up,refresh")
                                    ExplorerPrefs.setString("toolbarTrailing",
                                                            "search,trash,view,more")
                                    ExplorerPrefs.setString("toolbarExtras", "")
                                }
                            }
                        }
                    }


                    SectionHeader {
                        text: qsTr("默认文件管理器")
                    }

                    SettingsCard {
                        SettingsBlock {
                            Rectangle {
                                width: Math.min(parent.width, defaultStateRow.implicitWidth + 24)
                                height: 32
                                radius: 16
                                color: Workspace.defaultManagerIsDefault
                                    ? Qt.rgba(Theme.success.r, Theme.success.g, Theme.success.b, 0.14)
                                    : (Workspace.defaultManagerIsRegistered
                                       ? Qt.rgba(Theme.warning.r, Theme.warning.g, Theme.warning.b, 0.14)
                                       : Theme.surfaceContainer)

                                Row {
                                    id: defaultStateRow
                                    anchors.centerIn: parent
                                    spacing: 8

                                    Glyph {
                                        visible: Workspace.defaultManagerBusy
                                        anchors.verticalCenter: parent.verticalCenter
                                        width: 14
                                        height: 14
                                        kind: "refresh"
                                        tint: Theme.inkOnSurfaceVariant

                                        RotationAnimator on rotation {
                                            running: Workspace.defaultManagerBusy && Theme.motion
                                            loops: Animation.Infinite
                                            from: 0
                                            to: 360
                                            duration: Theme.motionSpin
                                        }
                                    }

                                    Glyph {
                                        visible: !Workspace.defaultManagerBusy && Workspace.defaultManagerIsDefault
                                        anchors.verticalCenter: parent.verticalCenter
                                        width: 14
                                        height: 14
                                        kind: "check"
                                        tint: Theme.success
                                    }

                                    Rectangle {
                                        visible: !Workspace.defaultManagerBusy && !Workspace.defaultManagerIsDefault
                                        anchors.verticalCenter: parent.verticalCenter
                                        width: 8
                                        height: 8
                                        radius: 4
                                        color: root.defaultManagerStateColor
                                    }

                                    Text {
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: root.defaultManagerState
                                        color: root.defaultManagerStateColor
                                        font.pixelSize: Theme.typeCaption
                                        font.weight: Theme.weightStrong
                                        textFormat: Text.PlainText
                                    }
                                }
                            }

                            Text {
                                width: Math.min(parent.width, 620)
                                visible: text !== ""
                                text: root.localizeDetail(Workspace.defaultManagerDetail)
                                color: Theme.inkOnSurfaceVariant
                                font.pixelSize: Theme.typeCaption
                                wrapMode: Text.WordWrap
                            }

                            Row {
                                spacing: 8

                                PrimaryButton {
                                    label: qsTr("设为默认")
                                    enabled: root.defaultManagerCanSet
                                    onClicked: Workspace.setDefaultFileManager()
                                }
                                SecondaryButton {
                                    label: qsTr("取消默认")
                                    enabled: root.defaultManagerCanUnset
                                    onClicked: Workspace.unsetDefaultFileManager()
                                }
                            }

                            Text {
                                width: Math.min(parent.width, 620)
                                visible: text !== ""
                                text: root.backendError(Workspace.defaultManagerError)
                                color: Theme.danger
                                font.pixelSize: Theme.typeCaption
                                wrapMode: Text.WordWrap
                            }
                        }
                    }
                }
            }

            ScrollBar {
                target: root.page === "general" ? generalPage : null
                anchors.right: parent.right
                anchors.rightMargin: 18
                anchors.top: parent.top
                anchors.bottom: parent.bottom
            }

            // Each page positions its own content from the top, so pages with
            // different heights share one frame without a layout dependency.
            // Appearance outgrew the frame once background effects joined it,
            // so this page is the one that scrolls.
            Flickable {
                id: appearancePage

                anchors.fill: parent
                visible: root.page === "appearance"
                contentWidth: width
                contentHeight: appearanceColumn.implicitHeight + 48
                clip: true
                flickableDirection: Flickable.VerticalFlick
                boundsBehavior: Flickable.StopAtBounds

                Column {
                    id: appearanceColumn

                    x: 24
                    y: 20
                    /// A settings page keeps a readable measure instead of
                    /// stretching rows to a 1200 dp window: the label and its
                    /// control stay one glance apart.
                    width: Math.min(880, Math.max(320, content.width - 48))
                    spacing: 0

                    PageHeader {
                        title: qsTr("外观与字体")
                        glyph: "eye"
                    }

                    // ── 颜色 ────────────────────────────────────────────────
                    SectionHeader {
                        text: qsTr("颜色")
                    }

                    SettingsCard {
                        // Material 2026 Wrapped colour studio: a connected
                        // theme-mode group above a tonal grid of three-tone
                        // seed circles (plus custom eyedropper), then separate
                        // segmented rows for OS accent sync and language.
                        SettingsBlock {
                            spacing: 16

                            // ── 浅色 / 深色 / 设备 (Connected Button Group) ──
                            Row {
                                id: themeModeRow
                                width: parent.width
                                spacing: 4

                                Repeater {
                                    model: root.themeOptions
                                    delegate: Rectangle {
                                        id: segmentItem
                                        required property int index
                                        required property var modelData
                                        readonly property bool picked:
                                            Appearance.theme === modelData.value
                                        readonly property bool isFirst: segmentItem.index === 0
                                        readonly property bool isLast:
                                            segmentItem.index === root.themeOptions.length - 1
                                        readonly property real pill: height / 2
                                        readonly property real restLeft:
                                            (segmentItem.picked || segmentItem.isFirst)
                                                ? segmentItem.pill : Theme.radiusSegInner
                                        readonly property real restRight:
                                            (segmentItem.picked || segmentItem.isLast)
                                                ? segmentItem.pill : Theme.radiusSegInner
                                        readonly property real leftCorner: segmentMouse.pressed
                                            ? Math.min(segmentItem.restLeft, Theme.radiusButtonPress)
                                            : segmentItem.restLeft
                                        readonly property real rightCorner: segmentMouse.pressed
                                            ? Math.min(segmentItem.restRight, Theme.radiusButtonPress)
                                            : segmentItem.restRight

                                        width: (themeModeRow.width - 8) / 3
                                        height: 44
                                        topLeftRadius: segmentItem.leftCorner
                                        bottomLeftRadius: segmentItem.leftCorner
                                        topRightRadius: segmentItem.rightCorner
                                        bottomRightRadius: segmentItem.rightCorner
                                        color: segmentItem.picked
                                            ? Theme.primary : Theme.surfaceContainer
                                        border.width: segmentItem.activeFocus ? 2 : 0
                                        border.color: segmentItem.picked
                                            ? Theme.inkOnAccent : Theme.accent

                                        Behavior on color {
                                            enabled: Theme.motion
                                            ColorAnimation {
                                                duration: Theme.motionFast
                                                easing.type: Theme.motionEaseEffects
                                            }
                                        }
                                        Behavior on topLeftRadius {
                                            enabled: Theme.motion
                                            SpringAnimation {
                                                spring: Theme.springSpatialFast
                                                damping: Theme.dampSpatialFast
                                                epsilon: 0.25
                                            }
                                        }
                                        Behavior on bottomLeftRadius {
                                            enabled: Theme.motion
                                            SpringAnimation {
                                                spring: Theme.springSpatialFast
                                                damping: Theme.dampSpatialFast
                                                epsilon: 0.25
                                            }
                                        }
                                        Behavior on topRightRadius {
                                            enabled: Theme.motion
                                            SpringAnimation {
                                                spring: Theme.springSpatialFast
                                                damping: Theme.dampSpatialFast
                                                epsilon: 0.25
                                            }
                                        }
                                        Behavior on bottomRightRadius {
                                            enabled: Theme.motion
                                            SpringAnimation {
                                                spring: Theme.springSpatialFast
                                                damping: Theme.dampSpatialFast
                                                epsilon: 0.25
                                            }
                                        }

                                        Rectangle {
                                            anchors.fill: parent
                                            topLeftRadius: parent.topLeftRadius
                                            bottomLeftRadius: parent.bottomLeftRadius
                                            topRightRadius: parent.topRightRadius
                                            bottomRightRadius: parent.bottomRightRadius
                                            color: Theme.hover
                                            opacity: segmentMouse.containsMouse
                                                && !segmentItem.picked ? 1 : 0
                                            Accessible.ignored: true
                                        }

                                        InkRipple {
                                            id: segmentRipple
                                            radius: Math.max(segmentItem.topLeftRadius,
                                                             segmentItem.topRightRadius)
                                            color: segmentItem.picked
                                                ? Theme.accentRipple : Theme.ripple
                                        }

                                        Accessible.role: Accessible.RadioButton
                                        Accessible.name: modelData.label
                                        Accessible.checkable: true
                                        Accessible.checked: segmentItem.picked
                                        Accessible.onPressAction:
                                            Appearance.chooseTheme(segmentItem.modelData.value)

                                        activeFocusOnTab: true
                                        Keys.onReturnPressed: {
                                            segmentRipple.pulse()
                                            Appearance.chooseTheme(segmentItem.modelData.value)
                                        }
                                        Keys.onSpacePressed: {
                                            segmentRipple.pulse()
                                            Appearance.chooseTheme(segmentItem.modelData.value)
                                        }

                                        Row {
                                            anchors.centerIn: parent
                                            spacing: 8

                                            Glyph {
                                                anchors.verticalCenter: parent.verticalCenter
                                                width: 16
                                                height: 16
                                                kind: segmentItem.picked
                                                    ? "check" : segmentItem.modelData.glyph
                                                tint: segmentItem.picked
                                                    ? Theme.inkOnAccent : Theme.inkOnSurfaceVariant
                                            }

                                            Text {
                                                anchors.verticalCenter: parent.verticalCenter
                                                text: segmentItem.modelData.label
                                                color: segmentItem.picked
                                                    ? Theme.inkOnAccent : Theme.inkOnSurfaceVariant
                                                font.pixelSize: Theme.typeBody
                                                font.weight: segmentItem.picked
                                                    ? Theme.weightEmphasis : Font.Normal
                                                textFormat: Text.PlainText
                                            }
                                        }

                                        MouseArea {
                                            id: segmentMouse
                                            anchors.fill: parent
                                            hoverEnabled: true
                                            cursorShape: Qt.PointingHandCursor
                                            onPressed: function (mouse) {
                                                segmentRipple.burst(mouse.x, mouse.y)
                                            }
                                            onReleased: segmentRipple.release()
                                            onCanceled: segmentRipple.release()
                                            onClicked: Appearance.chooseTheme(
                                                segmentItem.modelData.value)
                                        }
                                    }
                                }
                            }

                            // ── 色圈网格 + 取色格 ───────────────────────
                            Grid {
                                id: swatchGrid
                                width: parent.width
                                columns: width >= 540 ? 7 : 4
                                spacing: 8

                                Repeater {
                                    model: root.accentSwatches
                                    delegate: Rectangle {
                                        id: swatchTile
                                        required property var modelData
                                        readonly property bool picked: modelData.brand
                                            ? Appearance.accent === "brand"
                                            : Appearance.accent === "custom"
                                              && Appearance.customAccent === modelData.seed
                                        property color seed: modelData.seed
                                        readonly property var hsl: Theme.rgbToHsl(swatchTile.seed)
                                        // Three tones of one hue: pale container
                                        // on top, primary bottom-left, mid
                                        // secondary bottom-right.
                                        readonly property color toneTop:
                                            Theme.hslColor(swatchTile.hsl.h, swatchTile.hsl.s, 0.90, 1)
                                        readonly property color toneLeft:
                                            Theme.hslColor(swatchTile.hsl.h, swatchTile.hsl.s, 0.40, 1)
                                        readonly property color toneRight:
                                            Theme.hslColor(swatchTile.hsl.h, swatchTile.hsl.s, 0.68, 1)
                                        width: (swatchGrid.width - (swatchGrid.columns - 1) * 8)
                                            / swatchGrid.columns
                                        height: 76
                                        radius: swatchMouse.pressed
                                            ? Theme.radiusMd : Theme.radiusControl
                                        color: swatchTile.picked
                                            ? Theme.secondaryContainer
                                            : (swatchMouse.containsMouse
                                               ? Theme.fieldHover : Theme.surfaceContainer)
                                        border.width: swatchTile.activeFocus ? 2 : 0
                                        border.color: Theme.accent

                                        Behavior on radius {
                                            enabled: Theme.motion
                                            SpringAnimation {
                                                spring: Theme.springSpatialFast
                                                damping: Theme.dampSpatialFast
                                                epsilon: 0.25
                                            }
                                        }
                                        Behavior on color {
                                            enabled: Theme.motion
                                            ColorAnimation {
                                                duration: Theme.motionFast
                                                easing.type: Theme.motionEaseEffects
                                            }
                                        }

                                        Accessible.role: Accessible.RadioButton
                                        Accessible.name: modelData.brand
                                            ? qsTr("品牌色") : modelData.seed
                                        Accessible.checkable: true
                                        Accessible.checked: swatchTile.picked
                                        Accessible.onPressAction: swatchTile.pickedClicked()

                                        activeFocusOnTab: true
                                        Keys.onReturnPressed: swatchTile.pickedClicked()
                                        Keys.onSpacePressed: swatchTile.pickedClicked()
                                        function pickedClicked(): void {
                                            if (swatchTile.modelData.brand)
                                                Appearance.chooseAccent("brand")
                                            else
                                                Appearance.chooseCustomAccent(swatchTile.modelData.seed)
                                        }

                                        Item {
                                            id: swatchCircle

                                            anchors.centerIn: parent
                                            width: Math.min(50, parent.width - 20)
                                            height: width
                                            scale: swatchMouse.pressed ? 0.90
                                                : (swatchTile.picked ? 1.06 : 1)

                                            Behavior on scale {
                                                enabled: Theme.motion
                                                SpringAnimation {
                                                    spring: Theme.springSpatialFast
                                                    damping: Theme.dampSpatialFast
                                                    epsilon: 0.01
                                                }
                                            }

                                            Rectangle {
                                                anchors.fill: parent
                                                radius: width / 2
                                                color: swatchTile.toneRight
                                            }

                                            Shape {
                                                anchors.fill: parent
                                                preferredRendererType: Shape.CurveRenderer

                                                ShapePath {
                                                    strokeWidth: -1
                                                    fillColor: swatchTile.toneTop
                                                    startX: 0
                                                    startY: swatchCircle.height / 2
                                                    PathArc {
                                                        x: swatchCircle.width
                                                        y: swatchCircle.height / 2
                                                        radiusX: swatchCircle.width / 2
                                                        radiusY: swatchCircle.height / 2
                                                        direction: PathArc.Clockwise
                                                    }
                                                }

                                                ShapePath {
                                                    strokeWidth: -1
                                                    fillColor: swatchTile.toneLeft
                                                    startX: swatchCircle.width / 2
                                                    startY: swatchCircle.height / 2
                                                    PathLine {
                                                        x: 0
                                                        y: swatchCircle.height / 2
                                                    }
                                                    PathArc {
                                                        x: swatchCircle.width / 2
                                                        y: swatchCircle.height
                                                        radiusX: swatchCircle.width / 2
                                                        radiusY: swatchCircle.height / 2
                                                        direction: PathArc.Counterclockwise
                                                    }
                                                }
                                            }

                                            Rectangle {
                                                visible: swatchTile.picked
                                                x: parent.width / 2 + parent.width * 0.3536 - width / 2
                                                y: parent.height / 2 - parent.height * 0.3536 - height / 2
                                                width: 22
                                                height: 22
                                                radius: width / 2
                                                color: Theme.accent
                                                border.width: 2
                                                border.color: swatchTile.color

                                                Glyph {
                                                    anchors.centerIn: parent
                                                    width: 12
                                                    height: 12
                                                    kind: "check"
                                                    tint: Theme.inkOnAccent
                                                }
                                            }
                                        }

                                        ToolTip {
                                            text: swatchTile.modelData.brand
                                                ? qsTr("品牌色") : swatchTile.modelData.seed
                                        }

                                        MouseArea {
                                            id: swatchMouse
                                            anchors.fill: parent
                                            hoverEnabled: true
                                            cursorShape: Qt.PointingHandCursor
                                            onClicked: swatchTile.pickedClicked()
                                        }
                                    }
                                }

                                Rectangle {
                                    id: pickerTile

                                    readonly property bool picked: root.customAccentOffPalette
                                    width: (swatchGrid.width - (swatchGrid.columns - 1) * 8)
                                        / swatchGrid.columns
                                    height: 76
                                    radius: pickerMouse.pressed
                                        ? Theme.radiusMd : Theme.radiusControl
                                    color: pickerTile.picked ? Theme.secondaryContainer
                                        : (pickerMouse.containsMouse
                                           ? Theme.fieldHover : Theme.surfaceContainer)
                                    border.width: pickerTile.activeFocus ? 2 : 0
                                    border.color: Theme.accent

                                    Behavior on radius {
                                        enabled: Theme.motion
                                        SpringAnimation {
                                            spring: Theme.springSpatialFast
                                            damping: Theme.dampSpatialFast
                                            epsilon: 0.25
                                        }
                                    }
                                    Behavior on color {
                                        enabled: Theme.motion
                                        ColorAnimation {
                                            duration: Theme.motionFast
                                            easing.type: Theme.motionEaseEffects
                                        }
                                    }

                                    Accessible.role: Accessible.RadioButton
                                    Accessible.name: qsTr("自定义颜色")
                                    Accessible.checkable: true
                                    Accessible.checked: pickerTile.picked
                                    Accessible.onPressAction: accentPicker.open()

                                    activeFocusOnTab: true
                                    Keys.onReturnPressed: accentPicker.open()
                                    Keys.onSpacePressed: accentPicker.open()

                                    Glyph {
                                        anchors.centerIn: parent
                                        width: 22
                                        height: 22
                                        kind: "eyedropper"
                                        tint: pickerTile.picked
                                            ? Theme.inkOnSecondaryContainer : Theme.inkOnSurfaceVariant
                                    }

                                    Rectangle {
                                        visible: pickerTile.picked
                                        anchors.right: parent.right
                                        anchors.top: parent.top
                                        anchors.rightMargin: 6
                                        anchors.topMargin: 6
                                        width: 22
                                        height: 22
                                        radius: width / 2
                                        color: Theme.accent
                                        border.width: 2
                                        border.color: pickerTile.color

                                        Glyph {
                                            anchors.centerIn: parent
                                            width: 12
                                            height: 12
                                            kind: "check"
                                            tint: Theme.inkOnAccent
                                        }
                                    }

                                    ToolTip {
                                        text: Appearance.customAccent !== ""
                                            ? Appearance.customAccent : qsTr("自定义颜色")
                                    }

                                    MouseArea {
                                        id: pickerMouse
                                        anchors.fill: parent
                                        hoverEnabled: true
                                        cursorShape: Qt.PointingHandCursor
                                        onClicked: accentPicker.open()
                                    }
                                }
                            }

                            ColorDialog {
                                id: accentPicker
                                onAccepted: Appearance.chooseCustomAccent(selectedColor)
                            }
                        }

                        // ── 遵循设备强调色 ──────────────────────────────
                        SettingsRow {
                            label: qsTr("遵循设备强调色")
                            onReset: Appearance.chooseAccent("brand")

                            M3Switch {
                                id: followDeviceSwitch

                                checked: Appearance.accent === "system"
                                Accessible.name: qsTr("遵循设备强调色")
                                onClicked: Appearance.chooseAccent(
                                    Appearance.accent === "system" ? "brand" : "system")
                            }
                        }

                        // ── 界面语言 ────────────────────────────────────
                        SettingsRow {
                            label: qsTr("界面语言")
                            onReset: Appearance.chooseLanguage("system")
                        }

                        SettingsBlock {
                            segmentJoin: true

                            Flow {
                                width: parent.width
                                spacing: 8

                                Repeater {
                                    model: root.languageOptions
                                    delegate: ChoiceChip {
                                        required property var modelData
                                        connected: false
                                        label: modelData.label
                                        selected: Appearance.language === modelData.value
                                        onClicked: Appearance.chooseLanguage(modelData.value)
                                    }
                                }
                            }
                        }
                    }


                    // ── 网格与密度 ──────────────────────────────────────────
                    SectionHeader {
                        text: qsTr("网格与密度")
                    }

                    SettingsCard {
                    SettingsRow {
                        label: qsTr("界面密度")
                        onReset: ExplorerPrefs.setString("density", "comfortable")

                        Row {
                            spacing: 2

                            Repeater {
                                model: [
                                    { value: "compact", label: qsTr("紧凑") },
                                    { value: "comfortable", label: qsTr("标准") },
                                    { value: "spacious", label: qsTr("宽松") }
                                ]
                                delegate: ChoiceChip {
                                    required property var modelData
                                    label: modelData.label
                                    selected: ExplorerPrefs.density === modelData.value
                                    onClicked: ExplorerPrefs.setString("density",
                                                                       modelData.value)
                                }
                            }
                        }
                    }

                    SettingsRow {
                        label: qsTr("缩略图形状")
                        onReset: ExplorerPrefs.setString("gridThumb", "portrait")

                        Row {
                            spacing: 2

                            Repeater {
                                model: [
                                    { value: "portrait", label: qsTr("3:4") },
                                    { value: "square", label: qsTr("1:1") }
                                ]
                                delegate: ChoiceChip {
                                    required property var modelData
                                    label: modelData.label
                                    selected: ExplorerPrefs.gridThumb === modelData.value
                                    onClicked: ExplorerPrefs.setString("gridThumb",
                                                                       modelData.value)
                                }
                            }
                        }
                    }
                    }


                    // ── 界面 ────────────────────────────────────────────────
                    SectionHeader {
                        text: qsTr("界面")
                    }

                    SettingsCard {
                    SettingsRow {
                        label: qsTr("动效方案")
                        onReset: ExplorerPrefs.setString("motionScheme", "expressive")

                        Row {
                            spacing: 2

                            Repeater {
                                model: [
                                    { value: "expressive", label: qsTr("生动") },
                                    { value: "standard", label: qsTr("标准") }
                                ]
                                delegate: ChoiceChip {
                                    required property var modelData
                                    label: modelData.label
                                    selected: ExplorerPrefs.motionScheme === modelData.value
                                    onClicked: ExplorerPrefs.setString("motionScheme",
                                                                       modelData.value)
                                }
                            }
                        }
                    }

                    SettingsRow {
                        label: qsTr("减少动效")
                        onReset: ExplorerPrefs.setBool("reduceMotion", false)

                        M3Switch {
                            checked: ExplorerPrefs.reduceMotion
                            onClicked: ExplorerPrefs.setBool("reduceMotion",
                                                             !ExplorerPrefs.reduceMotion)
                        }
                    }

                    SettingsRow {
                        label: qsTr("窗口材质")
                        visible: root.showMaterialChoices
                        onReset: Appearance.chooseWindowMaterial("none")
                    }

                    SettingsBlock {
                        segmentJoin: true
                        visible: root.showMaterialChoices

                        Flow {
                            width: parent.width
                            spacing: 6

                            Repeater {
                                model: root.materialOptions
                                delegate: ChoiceChip {
                                    required property var modelData
                                    connected: false
                                    label: modelData.label
                                    selected: Appearance.windowMaterial === modelData.value
                                    onClicked: {
                                        // Enable the backdrop effect before
                                        // choosing a material so selecting
                                        // Acrylic never resolves through `none`.
                                        if (modelData.value !== "none"
                                                && !Appearance.blurEnabled)
                                            Appearance.chooseBlur(true)
                                        Appearance.chooseWindowMaterial(modelData.value)
                                    }
                                }
                            }
                        }
                    }

                    SettingsRow {
                        label: qsTr("背景效果")
                        onReset: Appearance.chooseBlur(false)

                        M3Switch {
                            checked: Appearance.blurEnabled
                            onClicked: Appearance.chooseBlur(!Appearance.blurEnabled)
                        }
                    }

                    SettingsRow {
                        label: qsTr("浮层毛玻璃")
                        onReset: Appearance.chooseFrostedGlass(true)

                        M3Switch {
                            checked: Appearance.frostedGlass
                            onClicked: Appearance.chooseFrostedGlass(!Appearance.frostedGlass)
                        }
                    }

                    SettingsRow {
                        label: qsTr("启动")
                        onReset: Appearance.chooseShellFirst(true)

                        M3Switch {
                            checked: Appearance.shellFirst
                            onClicked: Appearance.chooseShellFirst(!Appearance.shellFirst)
                        }
                    }

                    SettingsRow {
                        label: qsTr("主页小部件")
                        onReset: ExplorerPrefs.setString("hiddenHomeSections", "")
                    }

                    SettingsBlock {
                        segmentJoin: true

                        Flow {
                            width: parent.width
                            spacing: 8

                            Repeater {
                                model: [
                                    { value: "Projects", label: qsTr("项目") },
                                    { value: "Favorites", label: qsTr("已固定") },
                                    { value: "Recent", label: qsTr("最近") },
                                    { value: "Tags", label: qsTr("标签") },
                                    { value: "Drives", label: qsTr("驱动器") }
                                ]
                                delegate: ChoiceChip {
                                    required property var modelData
                                    Accessible.role: Accessible.CheckBox
                                    connected: false
                                    label: modelData.label
                                    selected: !root.homeSectionHidden(modelData.value)
                                    onClicked: root.toggleHomeSection(modelData.value)
                                }
                            }
                        }
                    }
                    }


                    // ── 背景 ───────────────────────────────────────────────
                    SectionHeader {
                        text: qsTr("背景")
                    }

                    SettingsCard {
                    SettingsRow {
                        label: qsTr("背景图")
                        onReset: ExplorerPrefs.setString("backgroundImage", "")
                    }

                    SettingsBlock {
                        segmentJoin: true

                        Row {
                            width: parent.width
                            spacing: 8

                            M3TextField {
                                id: backgroundField
                                width: Math.max(120, Math.min(380, parent.width - 156))
                                fieldHeight: Theme.controlLg
                                accessibleName: qsTr("背景图片路径")
                                Component.onCompleted: text = ExplorerPrefs.backgroundImage
                                onEditingFinished:
                                    ExplorerPrefs.setString("backgroundImage", text)

                                /// The picker, the reset row and the clear
                                /// button all write the preference. The field
                                /// cannot bind to it: typing assigns `text`
                                /// from the inside, which drops a binding.
                                Connections {
                                    target: ExplorerPrefs
                                    function onBackgroundImageChanged() {
                                        backgroundField.text = ExplorerPrefs.backgroundImage
                                    }
                                }
                            }

                            SecondaryButton {
                                size: "lg"
                                label: qsTr("选择…")
                                Accessible.name: qsTr("选择背景图片")
                                onClicked: root.chooseBackgroundImage()
                            }

                            M3Button {
                                variant: "outlined"
                                size: "lg"
                                label: qsTr("清除")
                                Accessible.name: qsTr("清除背景图片")
                                enabled: ExplorerPrefs.backgroundImage !== ""
                                onClicked: ExplorerPrefs.setString("backgroundImage", "")
                            }
                        }
                    }

                    SettingsRow {
                        label: qsTr("遮罩")
                        onReset: ExplorerPrefs.setNumber("backgroundDim", 70)

                        Row {
                            spacing: 2

                            Repeater {
                                model: [
                                    { value: 0, label: qsTr("无遮罩") },
                                    { value: 40, label: qsTr("轻") },
                                    { value: 70, label: qsTr("中") },
                                    { value: 90, label: qsTr("强") }
                                ]
                                delegate: ChoiceChip {
                                    required property var modelData
                                    label: modelData.label
                                    selected: ExplorerPrefs.backgroundDim === modelData.value
                                    onClicked: ExplorerPrefs.setNumber("backgroundDim",
                                                                      modelData.value)
                                }
                            }
                        }
                    }
                    }


                    // ── 字体 ───────────────────────────────────────────────
                    SectionHeader {
                        text: qsTr("字体")
                    }

                    SettingsCard {
                        SettingsBlock {
                            spacing: 12

                            Row {
                                width: parent.width
                                spacing: 12

                                Text {
                                    width: 96
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: qsTr("界面字体")
                                    color: root.textColor
                                    font.pixelSize: Theme.typeRow
                                }

                                M3TextField {
                                    id: uiFontInput
                                    width: Math.min(420, Math.max(120, parent.width - 108))
                                    fieldHeight: Theme.controlLg
                                    accessibleName: qsTr("界面字体")
                                    onAccepted: root.saveFonts()
                                }
                            }

                            Row {
                                width: parent.width
                                spacing: 12

                                Text {
                                    width: 96
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: qsTr("等宽字体")
                                    color: root.textColor
                                    font.pixelSize: Theme.typeRow
                                }

                                M3TextField {
                                    id: monoFontInput
                                    width: Math.min(420, Math.max(120, parent.width - 108))
                                    fieldHeight: Theme.controlLg
                                    accessibleName: qsTr("等宽字体")
                                    onAccepted: root.saveFonts()
                                }
                            }

                            Text {
                                width: Math.min(parent.width, 620)
                                visible: text !== ""
                                text: root.fontError
                                color: Theme.danger
                                font.pixelSize: Theme.typeCaption
                                wrapMode: Text.WordWrap
                            }

                            Row {
                                spacing: 12

                                PrimaryButton {
                                    label: qsTr("保存字体")
                                    onClicked: root.saveFonts()
                                }

                                Row {
                                    visible: root.fontStatus !== ""
                                    anchors.verticalCenter: parent.verticalCenter
                                    spacing: 6

                                    Glyph {
                                        anchors.verticalCenter: parent.verticalCenter
                                        width: 14
                                        height: 14
                                        kind: "check"
                                        tint: Theme.success
                                    }

                                    Text {
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: root.fontStatus
                                        color: Theme.success
                                        font.pixelSize: Theme.typeCaption
                                    }
                                }
                            }
                        }
                    }
                }
            }

            ScrollBar {
                target: root.page === "appearance" ? appearancePage : null
                anchors.right: parent.right
                anchors.rightMargin: 18
                anchors.top: parent.top
                anchors.bottom: parent.bottom
            }

            // ------------------------------------------------------- shortcuts
            Item {
                id: shortcutsPage
                anchors.fill: parent
                visible: root.page === "shortcuts"

                PageHeader {
                    id: shortcutsHeader
                    x: 24
                    y: 20
                    width: Math.min(880, Math.max(320, content.width - 48))
                    title: qsTr("快捷键")
                    glyph: "list"

                    SecondaryButton {
                        size: "md"
                        label: qsTr("全部恢复默认")
                        onClicked: {
                            root.shortcutError = ""
                            Workspace.resetShortcuts()
                        }
                    }
                }

                Rectangle {
                    id: shortcutErrorBanner
                    x: 24
                    y: shortcutsHeader.y + shortcutsHeader.height
                    width: Math.min(880, Math.max(320, content.width - 48))
                    height: shortcutErrorLabel.implicitHeight + 16
                    visible: root.shortcutError !== ""
                    radius: Theme.radiusMd
                    color: Theme.errorContainer

                    Text {
                        id: shortcutErrorLabel
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.leftMargin: 14
                        anchors.rightMargin: 14
                        anchors.verticalCenter: parent.verticalCenter
                        text: root.shortcutError
                        color: Theme.inkOnErrorContainer
                        font.pixelSize: Theme.typeCaption
                        wrapMode: Text.WordWrap
                    }
                }

                ListView {
                    id: shortcutList
                    x: 24
                    y: root.shortcutError !== ""
                        ? shortcutErrorBanner.y + shortcutErrorBanner.height + 8
                        : shortcutsHeader.y + shortcutsHeader.height
                    width: Math.min(880, Math.max(320, content.width - 48))
                    height: Math.max(0, content.height - y - 16)
                    spacing: 2
                    clip: true
                    reuseItems: true
                    cacheBuffer: 320
                    boundsBehavior: Flickable.StopAtBounds
                    model: root.shortcutRows

                    delegate: DelegateChooser {
                        id: shortcutChooser
                        role: "header"

                        DelegateChoice {
                            roleValue: true

                            Item {
                                id: headerRow

                                required property var modelData
                                width: shortcutList.width
                                height: 42

                                Text {
                                    x: 16
                                    anchors.bottom: parent.bottom
                                    anchors.bottomMargin: 8
                                    text: headerRow.modelData.title
                                    color: Theme.readableInk(Theme.inset, Theme.accent)
                                    font.pixelSize: Theme.typeRow
                                    font.weight: Theme.weightEmphasis
                                    textFormat: Text.PlainText
                                    Accessible.role: Accessible.Heading
                                    Accessible.name: text
                                }
                            }
                        }

                        DelegateChoice {
                            roleValue: false

                            Item {
                                id: shortcutRow

                                required property var modelData
                                readonly property bool isFirst: shortcutRow.modelData.first === true
                                readonly property bool isLast: shortcutRow.modelData.last === true
                                readonly property real topCorner: isFirst
                                    ? Theme.radiusSegOuter : Theme.radiusSegInner
                                readonly property real bottomCorner: isLast
                                    ? Theme.radiusSegOuter : Theme.radiusSegInner
                                readonly property string binding:
                                    root.bindingFor(shortcutRow.modelData.id)

                                width: shortcutList.width
                                height: 50

                                Rectangle {
                                    anchors.fill: parent
                                    topLeftRadius: shortcutRow.topCorner
                                    topRightRadius: shortcutRow.topCorner
                                    bottomLeftRadius: shortcutRow.bottomCorner
                                    bottomRightRadius: shortcutRow.bottomCorner
                                    color: Theme.raised

                                    Rectangle {
                                        anchors.fill: parent
                                        topLeftRadius: parent.topLeftRadius
                                        topRightRadius: parent.topRightRadius
                                        bottomLeftRadius: parent.bottomLeftRadius
                                        bottomRightRadius: parent.bottomRightRadius
                                        color: Theme.hover
                                        opacity: rowMouse.containsMouse
                                            || keyMouse.containsMouse ? 1 : 0
                                        Accessible.ignored: true

                                        Behavior on opacity {
                                            enabled: Theme.motion
                                            NumberAnimation {
                                                duration: Theme.motionFast
                                                easing.type: Theme.motionEaseEffects
                                            }
                                        }
                                    }

                                    Text {
                                        x: 16
                                        width: Math.max(80, bindingKey.x - 28)
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: shortcutRow.modelData.label
                                        color: root.textColor
                                        font.pixelSize: Theme.typeBody
                                        textFormat: Text.PlainText
                                        elide: Text.ElideRight
                                    }

                                    Rectangle {
                                        id: bindingKey
                                        anchors.right: resetKey.left
                                        anchors.rightMargin: 8
                                        anchors.verticalCenter: parent.verticalCenter
                                        width: Math.min(180, Math.max(58, bindingLabel.implicitWidth + 24))
                                        height: Theme.controlMd
                                        radius: height / 2
                                        color: keyMouse.containsMouse || bindingKey.activeFocus
                                            ? Theme.secondaryContainer
                                            : Theme.surfaceContainer
                                        border.width: bindingKey.activeFocus ? 2
                                            : (keyMouse.containsMouse ? 1 : 0)
                                        border.color: root.accent
                                        activeFocusOnTab: true
                                        Accessible.role: Accessible.Button
                                        Accessible.name: qsTr("设置快捷键：%1").arg(shortcutRow.modelData.label)
                                        Accessible.onPressAction: root.beginCapture(shortcutRow.modelData.id,
                                            shortcutRow.modelData.label)
                                        Keys.onReturnPressed: root.beginCapture(shortcutRow.modelData.id,
                                            shortcutRow.modelData.label)
                                        Keys.onSpacePressed: root.beginCapture(shortcutRow.modelData.id,
                                            shortcutRow.modelData.label)

                                        Behavior on color {
                                            enabled: Theme.motion
                                            ColorAnimation {
                                                duration: Theme.motionFast
                                                easing.type: Theme.motionEaseEffects
                                            }
                                        }

                                        Text {
                                            id: bindingLabel
                                            anchors.centerIn: parent
                                            width: parent.width - 14
                                            horizontalAlignment: Text.AlignHCenter
                                            text: root.bindingText(shortcutRow.binding)
                                            color: shortcutRow.binding
                                                ? (keyMouse.containsMouse
                                                   ? Theme.inkOnSecondaryContainer : root.textColor)
                                                : Theme.inkOnSurfaceVariant
                                            font.pixelSize: Theme.typeCaption
                                            font.weight: shortcutRow.binding
                                                ? Theme.weightStrong : Font.Normal
                                            font.family: Theme.monoFamily
                                            textFormat: Text.PlainText
                                            elide: Text.ElideRight
                                        }

                                        MouseArea {
                                            id: keyMouse
                                            Accessible.role: Accessible.Button
                                            Accessible.name: qsTr("设置快捷键：%1").arg(shortcutRow.modelData.label)
                                            anchors.fill: parent
                                            hoverEnabled: true
                                            cursorShape: Qt.PointingHandCursor
                                            onClicked: root.beginCapture(shortcutRow.modelData.id,
                                                shortcutRow.modelData.label)
                                        }
                                    }

                                    Rectangle {
                                        id: resetKey
                                        anchors.right: parent.right
                                        anchors.rightMargin: 12
                                        anchors.verticalCenter: parent.verticalCenter
                                        width: 28
                                        height: 28
                                        radius: 14
                                        color: shortcutResetMouse.containsMouse || resetKey.activeFocus
                                            ? Theme.hover : "transparent"
                                        border.width: resetKey.activeFocus ? 2 : 0
                                        border.color: root.accent
                                        activeFocusOnTab: true

                                        Accessible.role: Accessible.Button
                                        Accessible.name: qsTr("恢复默认快捷键")
                                        Accessible.description: shortcutRow.modelData.label
                                        Accessible.onPressAction: {
                                            root.shortcutError = ""
                                            Workspace.resetShortcut(shortcutRow.modelData.id)
                                        }
                                        Keys.onReturnPressed: {
                                            root.shortcutError = ""
                                            Workspace.resetShortcut(shortcutRow.modelData.id)
                                        }
                                        Keys.onSpacePressed: {
                                            root.shortcutError = ""
                                            Workspace.resetShortcut(shortcutRow.modelData.id)
                                        }

                                        Glyph {
                                            anchors.centerIn: parent
                                            width: 14
                                            height: 14
                                            kind: "undo"
                                            tint: shortcutResetMouse.containsMouse
                                                ? root.textColor : Theme.inkOnSurfaceVariant
                                        }

                                        ToolTip {
                                            text: qsTr("恢复默认快捷键")
                                        }

                                        MouseArea {
                                            id: shortcutResetMouse
                                            anchors.fill: parent
                                            hoverEnabled: true
                                            cursorShape: Qt.PointingHandCursor
                                            onClicked: {
                                                root.shortcutError = ""
                                                Workspace.resetShortcut(shortcutRow.modelData.id)
                                            }
                                        }
                                    }
                                }

                                MouseArea {
                                    id: rowMouse
                                    /// The row repeats the key pill's action on the empty space beside it,
                                    /// so the pill stays the one control the row announces.
                                    Accessible.ignored: true
                                    z: -1
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    onClicked: root.beginCapture(shortcutRow.modelData.id,
                                        shortcutRow.modelData.label)
                                }
                            }
                        }
                    }
                }

                ScrollBar {
                    target: shortcutList
                    anchors.right: parent.right
                    anchors.rightMargin: 12
                    y: shortcutList.y
                    height: shortcutList.height
                }
            }

            // --------------------------------------------------------- actions
            Flickable {
                id: actionsPage
                anchors.fill: parent
                visible: root.page === "actions"
                contentWidth: width
                contentHeight: actionsColumn.implicitHeight + 48
                clip: true
                flickableDirection: Flickable.VerticalFlick
                boundsBehavior: Flickable.StopAtBounds

                Column {
                    id: actionsColumn
                    x: 24
                    y: 20
                    width: Math.min(880, Math.max(320, content.width - 48))
                    spacing: 0

                    PageHeader {
                        title: qsTr("外部动作")
                        glyph: "external"
                    }

                    SectionHeader {
                        visible: root.actionDefinitions.length > 0
                        text: qsTr("已配置动作")
                    }

                    SettingsCard {
                        visible: root.actionDefinitions.length > 0

                        Repeater {
                            model: root.actionDefinitions

                            delegate: SettingsBlock {
                                id: actionRow
                                required property var modelData
                                required property int index

                                spacing: 10

                                property string editName: modelData.name
                                property string editCommand: modelData.command
                                property string editArgs: modelData.args
                                property string editSelection: modelData.selection
                                property string editExtensions:
                                    modelData.extensions !== undefined ? modelData.extensions : ""
                                property string editCategories:
                                    modelData.categories !== undefined ? modelData.categories : ""
                                property string editPlacement:
                                    modelData.placement !== undefined && modelData.placement !== ""
                                        ? modelData.placement : "submenu"
                                property bool editTerminal: modelData.terminal === true

                                M3FieldGroup {
                                    M3TextField {
                                        width: Math.max(120, Math.min(200, (actionRow.width - 2) * 0.4))
                                        fieldHeight: Theme.controlLg
                                        accessibleName: qsTr("动作名称")
                                        placeholder: qsTr("名称")
                                        Synchronizer on text {
                                            sourceObject: actionRow
                                            sourceProperty: "editName"
                                        }
                                    }

                                    M3TextField {
                                        width: Math.max(120, Math.min(260, (actionRow.width - 2) * 0.6))
                                        fieldHeight: Theme.controlLg
                                        mono: true
                                        accessibleName: qsTr("动作命令")
                                        placeholder: qsTr("命令")
                                        Synchronizer on text {
                                            sourceObject: actionRow
                                            sourceProperty: "editCommand"
                                        }
                                    }
                                }

                                Row {
                                    spacing: 2

                                    Repeater {
                                        model: [
                                            { value: "any", label: qsTr("任意") },
                                            { value: "file", label: qsTr("文件") },
                                            { value: "directory", label: qsTr("文件夹") },
                                            { value: "multiple", label: qsTr("多选") }
                                        ]
                                        delegate: ChoiceChip {
                                            required property var modelData
                                            label: modelData.label
                                            selected: actionRow.editSelection === modelData.value
                                            onClicked: actionRow.editSelection = modelData.value
                                        }
                                    }
                                }

                                M3TextField {
                                    width: parent.width
                                    fieldHeight: 46
                                    multiline: true
                                    mono: true
                                    accessibleName: qsTr("动作参数")
                                    Synchronizer on text {
                                        sourceObject: actionRow
                                        sourceProperty: "editArgs"
                                    }
                                }

                                Row {
                                    width: parent.width
                                    spacing: 8

                                    M3TextField {
                                        width: Math.max(120, (parent.width - 8) / 2)
                                        fieldHeight: Theme.controlLg
                                        mono: true
                                        accessibleName: qsTr("动作扩展名")
                                        placeholder: qsTr("扩展名（如 jpg,png）")
                                        Synchronizer on text {
                                            sourceObject: actionRow
                                            sourceProperty: "editExtensions"
                                        }
                                    }

                                    M3TextField {
                                        width: Math.max(120, (parent.width - 8) / 2)
                                        fieldHeight: Theme.controlLg
                                        mono: true
                                        accessibleName: qsTr("动作类别")
                                        placeholder: qsTr("类别（如 image,archive）")
                                        Synchronizer on text {
                                            sourceObject: actionRow
                                            sourceProperty: "editCategories"
                                        }
                                    }
                                }

                                Flow {
                                    width: parent.width
                                    spacing: 8

                                    Row {
                                        spacing: 2

                                        Repeater {
                                            model: [
                                                { value: "submenu", label: qsTr("二级菜单") },
                                                { value: "inline", label: qsTr("首页上下文") },
                                                { value: "top", label: qsTr("首页顶部") }
                                            ]
                                            delegate: ChoiceChip {
                                                required property var modelData
                                                label: modelData.label
                                                selected: actionRow.editPlacement === modelData.value
                                                onClicked: actionRow.editPlacement = modelData.value
                                            }
                                        }
                                    }

                                    ChoiceChip {
                                        Accessible.role: Accessible.CheckBox
                                        connected: false
                                        label: qsTr("终端运行")
                                        selected: actionRow.editTerminal
                                        onClicked: actionRow.editTerminal = !actionRow.editTerminal
                                    }
                                }

                                Row {
                                    spacing: 8

                                    SecondaryButton {
                                        size: "md"
                                        enabled: actionRow.editName.trim() !== ""
                                            && actionRow.editCommand.trim() !== ""
                                        label: qsTr("保存")
                                        Accessible.name: qsTr("保存动作")
                                        onClicked: {
                                            Workspace.saveCustomAction(actionRow.modelData.id,
                                                actionRow.editName, actionRow.editCommand,
                                                actionRow.editArgs, actionRow.editSelection,
                                                actionRow.editExtensions, actionRow.editCategories,
                                                actionRow.editPlacement, actionRow.editTerminal)
                                            root.refreshActions()
                                        }
                                    }

                                    M3Button {
                                        variant: "danger"
                                        size: "md"
                                        label: qsTr("删除")
                                        Accessible.name: qsTr("删除动作")
                                        onClicked: {
                                            Workspace.removeCustomAction(actionRow.modelData.id)
                                            root.refreshActions()
                                        }
                                    }
                                }
                            }
                        }
                    }

                    SectionHeader {
                        text: qsTr("新增动作")
                    }

                    SettingsCard {
                        SettingsBlock {
                            spacing: 12

                            Flow {
                                width: parent.width
                                spacing: 8

                                Repeater {
                                    model: [
                                        {
                                            label: qsTr("预设：VS Code 打开目录"),
                                            name: qsTr("VS Code 打开"),
                                            command: "code",
                                            args: "%d",
                                            selection: "directory",
                                            placement: "top",
                                            terminal: false
                                        },
                                        {
                                            label: qsTr("预设：用文本编辑器打开文件"),
                                            name: qsTr("用 Code 编辑"),
                                            command: "code",
                                            args: "%f",
                                            selection: "file",
                                            placement: "submenu",
                                            terminal: false
                                        },
                                        {
                                            label: qsTr("预设：Git 状态检查"),
                                            name: qsTr("查看 Git 状态"),
                                            command: "git",
                                            args: "-C\n%d\nstatus",
                                            selection: "any",
                                            placement: "submenu",
                                            terminal: true
                                        }
                                    ]

                                    delegate: SecondaryButton {
                                        required property var modelData
                                        size: "md"
                                        label: modelData.label
                                        onClicked: {
                                            root.newActionName = modelData.name
                                            root.newActionCommand = modelData.command
                                            root.newActionArgs = modelData.args
                                            root.newActionSelection = modelData.selection
                                            root.newActionPlacement = modelData.placement
                                            root.newActionTerminal = modelData.terminal
                                        }
                                    }
                                }
                            }

                            M3FieldGroup {
                                M3TextField {
                                    width: Math.max(120, Math.min(200, (actionsColumn.width - 34) * 0.4))
                                    fieldHeight: Theme.controlLg
                                    accessibleName: qsTr("新动作名称")
                                    placeholder: qsTr("名称")
                                    Synchronizer on text {
                                        sourceObject: root
                                        sourceProperty: "newActionName"
                                    }
                                }

                                M3TextField {
                                    width: Math.max(120, Math.min(260, (actionsColumn.width - 34) * 0.6))
                                    fieldHeight: Theme.controlLg
                                    mono: true
                                    accessibleName: qsTr("新动作命令")
                                    placeholder: qsTr("命令")
                                    Synchronizer on text {
                                        sourceObject: root
                                        sourceProperty: "newActionCommand"
                                    }
                                }
                            }

                            Row {
                                spacing: 2

                                Repeater {
                                    model: [
                                        { value: "any", label: qsTr("任意") },
                                        { value: "file", label: qsTr("文件") },
                                        { value: "directory", label: qsTr("文件夹") },
                                        { value: "multiple", label: qsTr("多选") }
                                    ]
                                    delegate: ChoiceChip {
                                        required property var modelData
                                        label: modelData.label
                                        selected: root.newActionSelection === modelData.value
                                        onClicked: root.newActionSelection = modelData.value
                                    }
                                }
                            }

                            M3TextField {
                                width: parent.width
                                fieldHeight: 46
                                multiline: true
                                mono: true
                                accessibleName: qsTr("新动作参数")
                                Synchronizer on text {
                                    sourceObject: root
                                    sourceProperty: "newActionArgs"
                                }
                            }

                            Row {
                                width: parent.width
                                spacing: 8

                                M3TextField {
                                    width: Math.max(120, (parent.width - 8) / 2)
                                    fieldHeight: Theme.controlLg
                                    mono: true
                                    accessibleName: qsTr("新动作扩展名")
                                    placeholder: qsTr("扩展名（如 jpg,png）")
                                    Synchronizer on text {
                                        sourceObject: root
                                        sourceProperty: "newActionExtensions"
                                    }
                                }

                                M3TextField {
                                    width: Math.max(120, (parent.width - 8) / 2)
                                    fieldHeight: Theme.controlLg
                                    mono: true
                                    accessibleName: qsTr("新动作类别")
                                    placeholder: qsTr("类别（如 image,archive）")
                                    Synchronizer on text {
                                        sourceObject: root
                                        sourceProperty: "newActionCategories"
                                    }
                                }
                            }

                            Flow {
                                width: parent.width
                                spacing: 8

                                Row {
                                    spacing: 2

                                    Repeater {
                                        model: [
                                            { value: "submenu", label: qsTr("二级菜单") },
                                            { value: "inline", label: qsTr("首页上下文") },
                                            { value: "top", label: qsTr("首页顶部") }
                                        ]
                                        delegate: ChoiceChip {
                                            required property var modelData
                                            label: modelData.label
                                            selected: root.newActionPlacement === modelData.value
                                            onClicked: root.newActionPlacement = modelData.value
                                        }
                                    }
                                }

                                ChoiceChip {
                                    Accessible.role: Accessible.CheckBox
                                    connected: false
                                    label: qsTr("终端运行")
                                    selected: root.newActionTerminal
                                    onClicked: root.newActionTerminal = !root.newActionTerminal
                                }
                            }

                            Row {
                                spacing: 8

                                PrimaryButton {
                                    enabled: root.newActionName.trim() !== ""
                                        && root.newActionCommand.trim() !== ""
                                    label: qsTr("添加")
                                    Accessible.name: qsTr("添加动作")
                                    onClicked: {
                                        if (root.newActionName.trim() === ""
                                                || root.newActionCommand.trim() === "")
                                            return
                                        Workspace.saveCustomAction("", root.newActionName,
                                            root.newActionCommand, root.newActionArgs,
                                            root.newActionSelection, root.newActionExtensions,
                                            root.newActionCategories, root.newActionPlacement,
                                            root.newActionTerminal)
                                        root.newActionName = ""
                                        root.newActionArgs = "%d"
                                        root.newActionExtensions = ""
                                        root.newActionCategories = ""
                                        root.newActionPlacement = "submenu"
                                        root.newActionTerminal = false
                                        root.refreshActions()
                                    }
                                }

                                SecondaryButton {
                                    label: qsTr("恢复内置动作")
                                    onClicked: {
                                        Workspace.resetCustomActions()
                                        root.refreshActions()
                                    }
                                }
                            }
                        }
                    }
                }
            }

            ScrollBar {
                target: root.page === "actions" ? actionsPage : null
                anchors.right: parent.right
                anchors.rightMargin: 18
                anchors.top: parent.top
                anchors.bottom: parent.bottom
            }

            // -------------------------------------------------------- terminal
            Flickable {
                id: terminalPage
                anchors.fill: parent
                visible: root.page === "terminal"
                contentWidth: width
                contentHeight: terminalColumn.implicitHeight + 48
                clip: true
                flickableDirection: Flickable.VerticalFlick
                boundsBehavior: Flickable.StopAtBounds

                Column {
                    id: terminalColumn
                    x: 24
                    y: 20
                    width: Math.min(880, Math.max(320, content.width - 48))
                    spacing: 0

                    PageHeader {
                        title: qsTr("终端")
                        glyph: "terminal"
                    }

                    SectionHeader {
                        text: qsTr("排版")
                    }

                    SettingsCard {
                        SettingsRow {
                            label: qsTr("字号")
                            showReset: false

                            Flow {
                                spacing: 8

                                M3TextField {
                                    id: sizeInput
                                    width: 68
                                    fieldHeight: Theme.controlLg
                                    inputHints: Qt.ImhDigitsOnly
                                    accessibleName: qsTr("字号")
                                    onAccepted: root.saveTerminal()
                                    onEdited: {
                                        const parsed = parseInt(sizeInput.text)
                                        if (!isNaN(parsed) && parsed >= 8 && parsed <= 24
                                                && terminalSizeScroll.value !== parsed)
                                            terminalSizeScroll.value = parsed
                                    }
                                }

                                Row {
                                    spacing: Theme.space050

                                    M3Button {
                                        variant: "icon"
                                        size: "sm"
                                        glyph: "minus"
                                        tip: qsTr("减小终端字号")
                                        anchors.verticalCenter: parent.verticalCenter
                                        onClicked: terminalSizeScroll.step(-1)
                                    }

                                    ScrollField {
                                        id: terminalSizeScroll
                                        width: 112
                                        rowHeight: Theme.controlLg
                                        from: 8
                                        to: 24
                                        stepSize: 1
                                        label: qsTr("终端字号")
                                        Component.onCompleted:
                                            terminalSizeScroll.value = Workspace.terminalFontSize
                                        onMoved: function (value) {
                                            const next = String(value)
                                            if (sizeInput.text !== next)
                                                sizeInput.text = next
                                        }
                                    }

                                    M3Button {
                                        variant: "icon"
                                        size: "sm"
                                        glyph: "plus"
                                        tip: qsTr("增大终端字号")
                                        anchors.verticalCenter: parent.verticalCenter
                                        onClicked: terminalSizeScroll.step(1)
                                    }

                                    Text {
                                        anchors.verticalCenter: parent.verticalCenter
                                        leftPadding: 4
                                        text: qsTr("8 – 24")
                                        color: Theme.inkOnSurfaceVariant
                                        font.pixelSize: Theme.typeCaption
                                    }
                                }
                            }
                        }

                        SettingsRow {
                            label: qsTr("行高")
                            showReset: false

                            Row {
                                spacing: 8

                                M3TextField {
                                    id: heightInput
                                    width: 90
                                    fieldHeight: Theme.controlLg
                                    accessibleName: qsTr("行高")
                                    onAccepted: root.saveTerminal()
                                }

                                Text {
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: qsTr("0.80 – 3.00")
                                    color: Theme.inkOnSurfaceVariant
                                    font.pixelSize: Theme.typeCaption
                                }
                            }
                        }

                        SettingsRow {
                            label: qsTr("字体")
                            showReset: false

                            M3TextField {
                                id: familyInput
                                width: Math.min(340, Math.max(140, terminalColumn.width - 180))
                                fieldHeight: Theme.controlLg
                                accessibleName: qsTr("字体")
                                placeholder: qsTr("默认等宽字体")
                                onAccepted: root.saveTerminal()
                            }
                        }
                    }

                    SectionHeader {
                        text: qsTr("Shell 与交互")
                    }

                    SettingsCard {
                        SettingsRow {
                            label: qsTr("Shell")
                            showReset: false
                        }

                        SettingsBlock {
                            segmentJoin: true

                            Row {
                                width: parent.width
                                spacing: 8

                                M3TextField {
                                    id: shellInput
                                    width: Math.max(120, Math.min(360,
                                        parent.width - shellPickerButton.width - 8))
                                    fieldHeight: Theme.controlLg
                                    mono: true
                                    accessibleName: qsTr("Shell")
                                    placeholder: qsTr("默认 Shell")
                                    onAccepted: root.saveTerminal()
                                    /// A hand-typed command is the custom path; picking a
                                    /// profile from the menu is the other one.
                                    onEdited: ExplorerPrefs.setString("terminalProfile", "")
                                }

                                SecondaryButton {
                                    id: shellPickerButton
                                    size: "lg"
                                    label: qsTr("已安装的 Shell…")
                                    onClicked: root.openShellMenu(shellPickerButton)
                                }
                            }
                        }

                        SettingsRow {
                            visible: Qt.platform.os === "windows"
                            label: qsTr("Shell 集成")
                            showReset: false

                            SecondaryButton {
                                size: "md"
                                label: qsTr("安装到 PowerShell $PROFILE")
                                onClicked: root.installShellIntegration()
                            }
                        }

                        SettingsRow {
                            label: qsTr("选中即复制")
                            onReset: ExplorerPrefs.setBool("copyOnSelect", false)

                            Row {
                                spacing: 2

                                Repeater {
                                    model: [
                                        { value: false, label: qsTr("关闭") },
                                        { value: true, label: qsTr("开启") }
                                    ]
                                    delegate: ChoiceChip {
                                        required property var modelData
                                        label: modelData.label
                                        selected: ExplorerPrefs.copyOnSelect === modelData.value
                                        onClicked: ExplorerPrefs.setBool("copyOnSelect",
                                                                         modelData.value)
                                    }
                                }
                            }
                        }
                    }

                    Item { width: 1; height: 16 }

                    Text {
                        id: terminalErrorText
                        width: Math.min(parent.width, 620)
                        visible: text !== ""
                        bottomPadding: 10
                        text: root.terminalError
                        color: Theme.danger
                        font.pixelSize: Theme.typeCaption
                        wrapMode: Text.WordWrap
                    }

                    Row {
                        spacing: 12

                        PrimaryButton {
                            label: qsTr("保存终端设置")
                            onClicked: root.saveTerminal()
                        }

                        Row {
                            visible: root.terminalStatus !== ""
                            anchors.verticalCenter: parent.verticalCenter
                            spacing: 6

                            Glyph {
                                anchors.verticalCenter: parent.verticalCenter
                                width: 14
                                height: 14
                                kind: "check"
                                tint: Theme.success
                            }

                            Text {
                                id: terminalStatusText
                                anchors.verticalCenter: parent.verticalCenter
                                text: root.terminalStatus
                                color: Theme.success
                                font.pixelSize: Theme.typeCaption
                            }
                        }
                    }
                }
            }

            ScrollBar {
                target: root.page === "terminal" ? terminalPage : null
                anchors.right: parent.right
                anchors.rightMargin: 18
                anchors.top: parent.top
                anchors.bottom: parent.bottom
            }

            // ------------------------------------------------------------ tags
            // Definitions only: which files carry a tag is edited in the
            // listing, and the storage boundary (a stream on NTFS/APFS/ext4,
            // an index elsewhere) is stated once, here, rather than in every
            // row that writes a tag.
            Item {
                id: tagsPage
                anchors.fill: parent
                visible: root.page === "tags"

                readonly property var tags: {
                    if (root.tagRevision >= 0) {
                        try {
                            return JSON.parse(TagStore.tagsJson)
                        } catch (error) {
                            return []
                        }
                    }
                    return []
                }

                readonly property int measure: Math.min(880, Math.max(320, content.width - 48))

                PageHeader {
                    id: tagsHeader
                    x: 24
                    y: 20
                    width: tagsPage.measure
                    title: qsTr("标签")
                    glyph: "tag"
                }

                Rectangle {
                    id: tagCreateCard
                    x: 24
                    y: tagsHeader.y + tagsHeader.height
                    width: tagsPage.measure
                    height: tagCreateFlow.implicitHeight + 24
                    radius: Theme.radiusSegOuter
                    color: Theme.raised

                    Flow {
                        id: tagCreateFlow
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.leftMargin: 16
                        anchors.rightMargin: 16
                        anchors.verticalCenter: parent.verticalCenter
                        spacing: 12

                        M3TextField {
                            id: draftName
                            width: Math.min(200, Math.max(120, tagCreateCard.width - 32))
                            fieldHeight: Theme.controlLg
                            tabStop: true
                            accessibleName: qsTr("新标签名称")
                            placeholder: qsTr("输入标签名称")
                            onAccepted: root.createTag(draftName.text,
                                Theme.tagPaletteLight[root.draftTagIndex])
                        }

                        Row {
                            height: Theme.controlLg
                            spacing: 8

                            Repeater {
                                model: [0, 1, 2, 3, 4, 5, 6, 7]

                                TagSwatch {
                                    required property int modelData
                                    anchors.verticalCenter: parent.verticalCenter
                                    option: modelData
                                    selected: root.draftTagIndex === modelData
                                    onClicked: root.draftTagIndex = modelData
                                }
                            }
                        }

                        PrimaryButton {
                            label: qsTr("添加")
                            onClicked: root.createTag(draftName.text,
                                Theme.tagPaletteLight[root.draftTagIndex])
                        }
                    }
                }

                Rectangle {
                    id: tagErrorBanner
                    x: 24
                    y: tagCreateCard.y + tagCreateCard.height + 10
                    width: tagsPage.measure
                    height: tagErrorLabel.implicitHeight + 16
                    visible: root.tagError !== ""
                    radius: Theme.radiusMd
                    color: Theme.errorContainer

                    Text {
                        id: tagErrorLabel
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.leftMargin: 14
                        anchors.rightMargin: 14
                        anchors.verticalCenter: parent.verticalCenter
                        text: root.tagError
                        color: Theme.inkOnErrorContainer
                        font.pixelSize: Theme.typeCaption
                        wrapMode: Text.Wrap
                    }
                }

                Rectangle {
                    x: 24
                    y: tagCreateCard.y + tagCreateCard.height + 14
                    width: tagsPage.measure
                    height: 76
                    visible: tagsPage.tags.length === 0 && root.tagError === ""
                    radius: Theme.radiusSegOuter
                    color: Theme.raised

                    Row {
                        anchors.centerIn: parent
                        spacing: 10

                        Glyph {
                            anchors.verticalCenter: parent.verticalCenter
                            width: 18
                            height: 18
                            kind: "tag"
                            tint: Theme.inkOnSurfaceVariant
                        }

                        Text {
                            anchors.verticalCenter: parent.verticalCenter
                            text: qsTr("暂无标签")
                            color: Theme.inkOnSurfaceVariant
                            font.pixelSize: Theme.typeBody
                        }
                    }
                }

                ListView {
                    id: tagList
                    x: 24
                    y: (root.tagError !== ""
                        ? tagErrorBanner.y + tagErrorBanner.height
                        : tagCreateCard.y + tagCreateCard.height) + 12
                    width: tagsPage.measure
                    height: Math.max(0, tagFooter.y - y - 12)
                    clip: true
                    reuseItems: true
                    cacheBuffer: 320
                    boundsBehavior: Flickable.StopAtBounds
                    model: tagsPage.tags
                    spacing: 2

                    delegate: Rectangle {
                        id: tagRow
                        required property int index
                        required property var modelData

                        readonly property bool isFirst: tagRow.index === 0
                        readonly property bool isLast: tagRow.index === tagsPage.tags.length - 1
                        readonly property real topCorner: isFirst
                            ? Theme.radiusSegOuter : Theme.radiusSegInner
                        readonly property real bottomCorner: isLast
                            ? Theme.radiusSegOuter : Theme.radiusSegInner

                        width: ListView.view.width
                        height: 54
                        topLeftRadius: tagRow.topCorner
                        topRightRadius: tagRow.topCorner
                        bottomLeftRadius: tagRow.bottomCorner
                        bottomRightRadius: tagRow.bottomCorner
                        color: Theme.raised

                        ListView.onPooled: {
                            if (nameInput.activeFocus)
                                nameInput.focus = false
                        }
                        ListView.onReused: nameInput.text = tagRow.modelData.name

                        Rectangle {
                            x: 16
                            width: 10
                            height: 10
                            radius: width / 2
                            anchors.verticalCenter: parent.verticalCenter
                            color: Theme.tagColorFor(tagRow.modelData.color)
                        }

                        Rectangle {
                            id: nameField
                            x: 38
                            width: Math.max(96, Math.min(200, tagRow.width - 436))
                            height: Theme.controlLg
                            anchors.verticalCenter: parent.verticalCenter
                            radius: Theme.radiusSm
                            color: Theme.surfaceContainer
                            border.width: nameInput.activeFocus ? 2 : 0
                            border.color: Theme.accent

                            TextInput {
                                id: nameInput
                                Accessible.role: Accessible.EditableText
                                Accessible.name: qsTr("标签名称")
                                anchors.fill: parent
                                anchors.leftMargin: 10
                                anchors.rightMargin: 10
                                verticalAlignment: TextInput.AlignVCenter
                                color: Theme.ink
                                font.pixelSize: Theme.typeBody
                                selectByMouse: true
                                activeFocusOnTab: true
                                Component.onCompleted: text = tagRow.modelData.name
                            }
                        }

                        Row {
                            id: tagRowSwatches
                            x: nameField.x + nameField.width + 14
                            height: parent.height
                            anchors.verticalCenter: parent.verticalCenter
                            spacing: 8

                            Repeater {
                                model: [0, 1, 2, 3, 4, 5, 6, 7]

                                TagSwatch {
                                    required property int modelData
                                    anchors.verticalCenter: parent.verticalCenter
                                    option: modelData
                                    selected: Theme.tagColorIndex(tagRow.modelData.color)
                                        === modelData
                                    onClicked: root.updateTag(tagRow.modelData.id,
                                        nameInput.text,
                                        Theme.tagPaletteLight[modelData])
                                }
                            }
                        }

                        Rectangle {
                            x: tagRowSwatches.x + tagRowSwatches.width + 14
                            visible: tagRow.width >= 580
                            anchors.verticalCenter: parent.verticalCenter
                            width: tagCountLabel.implicitWidth + 14
                            height: 22
                            radius: 11
                            color: Theme.surfaceContainer

                            Text {
                                id: tagCountLabel
                                anchors.centerIn: parent
                                text: qsTr("%1 项").arg(tagRow.modelData.count)
                                color: Theme.inkOnSurfaceVariant
                                font.family: Theme.monoFamily
                                font.pixelSize: Theme.typeMicro
                                font.features: { "tnum": 1 }
                                textFormat: Text.PlainText
                            }
                        }

                        Row {
                            anchors.right: parent.right
                            anchors.rightMargin: 12
                            anchors.verticalCenter: parent.verticalCenter
                            spacing: 4

                            SmallButton {
                                label: qsTr("保存")
                                onClicked: root.updateTag(tagRow.modelData.id,
                                                          nameInput.text,
                                                          tagRow.modelData.color)
                            }

                            SmallButton {
                                label: qsTr("删除")
                                onClicked: root.removeTag(tagRow.modelData.id)
                            }
                        }
                    }
                }

                ScrollBar {
                    target: tagList
                    anchors.right: parent.right
                    anchors.rightMargin: 12
                    y: tagList.y
                    height: tagList.height
                }

                Column {
                    id: tagFooter
                    x: 24
                    y: content.height - implicitHeight - 16
                    width: tagsPage.measure
                    spacing: 10

                    Rectangle {
                        width: Math.min(parent.width, tagTaskLabel.implicitWidth + 52)
                        height: Math.max(30, tagTaskLabel.implicitHeight + 14)
                        visible: root.tagTaskStatus !== ""
                        radius: Theme.radiusMd
                        color: root.tagTaskFailed
                            ? Theme.errorContainer : Theme.secondaryContainer

                        Text {
                            id: tagTaskLabel
                            anchors.left: parent.left
                            anchors.right: tagTaskClose.left
                            anchors.leftMargin: 14
                            anchors.rightMargin: 6
                            anchors.verticalCenter: parent.verticalCenter
                            text: root.tagTaskStatus
                            color: root.tagTaskFailed
                                ? Theme.inkOnErrorContainer : Theme.inkOnSecondaryContainer
                            font.pixelSize: Theme.typeCaption
                            wrapMode: Text.Wrap
                            maximumLineCount: 2
                            elide: Text.ElideRight
                        }

                        Item {
                            id: tagTaskClose
                            anchors.right: parent.right
                            anchors.rightMargin: 6
                            anchors.verticalCenter: parent.verticalCenter
                            width: 22
                            height: 22
                            activeFocusOnTab: root.tagTaskStatus !== ""
                            Accessible.role: Accessible.Button
                            Accessible.name: qsTr("关闭")
                            Accessible.onPressAction: root.tagTaskStatus = ""
                            Keys.onReturnPressed: root.tagTaskStatus = ""
                            Keys.onSpacePressed: root.tagTaskStatus = ""

                            Rectangle {
                                anchors.fill: parent
                                radius: height / 2
                                color: tagTaskCloseMouse.containsMouse ? Theme.hover : "transparent"
                                border.width: tagTaskClose.activeFocus ? 2 : 0
                                border.color: Theme.primary
                            }

                            Glyph {
                                anchors.centerIn: parent
                                width: 10
                                height: 10
                                kind: "close"
                                tint: root.tagTaskFailed
                                    ? Theme.inkOnErrorContainer : Theme.inkOnSecondaryContainer
                            }

                            MouseArea {
                                id: tagTaskCloseMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: root.tagTaskStatus = ""
                            }
                        }
                    }

                    Row {
                        spacing: 8

                        SecondaryButton {
                            label: qsTr("导出…")
                            onClicked: root.chooseTagExport()
                        }
                        SecondaryButton {
                            label: qsTr("导入…")
                            onClicked: root.chooseTagImport()
                        }
                        SecondaryButton {
                            label: qsTr("重建索引")
                            onClicked: root.rebuildTagIndex()
                        }
                    }
                }
            }

            // ------------------------------------------------------------ logs
            Flickable {
                id: logsPage
                anchors.fill: parent
                visible: root.page === "logs"
                contentWidth: width
                contentHeight: logsColumn.implicitHeight + 48
                clip: true
                flickableDirection: Flickable.VerticalFlick
                boundsBehavior: Flickable.StopAtBounds

                Column {
                    id: logsColumn
                    x: 24
                    y: 20
                    width: Math.min(880, Math.max(320, content.width - 48))
                    spacing: 0

                    PageHeader {
                        title: qsTr("日志")
                        glyph: "text"
                    }

                    SectionHeader {
                        text: qsTr("诊断文件")
                    }

                    SettingsCard {
                        SettingsBlock {
                            spacing: 10

                            Text {
                                text: qsTr("日志目录")
                                color: root.textColor
                                font.pixelSize: Theme.typeBody
                                font.weight: Theme.weightStrong
                            }

                            Rectangle {
                                width: parent.width
                                height: Theme.controlLg + 4
                                radius: Theme.radiusMd
                                color: Theme.surfaceContainer

                                Text {
                                    anchors.fill: parent
                                    anchors.leftMargin: 12
                                    anchors.rightMargin: 12
                                    verticalAlignment: Text.AlignVCenter
                                    text: Workspace.logDirectory
                                    color: root.textColor
                                    font.pixelSize: Theme.typeRow
                                    font.family: Theme.monoFamily
                                    elide: Text.ElideMiddle
                                }
                            }

                            PrimaryButton {
                                glyph: "external"
                                label: qsTr("打开日志目录")
                                onClicked: Workspace.openLogDirectory()
                            }
                        }

                        SettingsBlock {
                            spacing: 10

                            Text {
                                text: qsTr("崩溃转储")
                                color: root.textColor
                                font.pixelSize: Theme.typeBody
                                font.weight: Theme.weightStrong
                            }

                            Rectangle {
                                width: parent.width
                                height: Theme.controlLg + 4
                                radius: Theme.radiusMd
                                color: Theme.surfaceContainer

                                Text {
                                    anchors.fill: parent
                                    anchors.leftMargin: 12
                                    anchors.rightMargin: 12
                                    verticalAlignment: Text.AlignVCenter
                                    text: Workspace.crashDumpDirectory
                                    color: root.textColor
                                    font.pixelSize: Theme.typeRow
                                    font.family: Theme.monoFamily
                                    elide: Text.ElideMiddle
                                }
                            }

                            SecondaryButton {
                                glyph: "external"
                                label: qsTr("打开崩溃转储目录")
                                onClicked: Workspace.openCrashDumpDirectory()
                            }
                        }
                    }
                }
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

    /// One option of a setting, in one of two Material 2026 shapes:
    ///
    ///  * connected (the default) — a segment of a connected button group.
    ///    Siblings in the same Row sit 2 dp apart with tight 4 dp joins and
    ///    pill ends; the chosen segment morphs into a full pill, grows a
    ///    check and breathes 2 dp wider on the fast spatial spring, and a
    ///    press squeezes its corners toward `radiusButtonPress`.
    ///  * `connected: false` — a filter chip, for multi-select sets and long
    ///    flows (toolbar buttons, languages, home widgets): 8 dp corners and
    ///    an outline at rest, tonal with a leading check when on.
    ///
    /// Either way the choice never rests on colour alone: the check and the
    /// heavier label carry it too.
    component ChoiceChip: Rectangle {
        id: chip

        property string label: ""
        property bool selected: false
        property bool connected: true
        property color swatch: "transparent"
        signal clicked()

        readonly property bool isChoiceChip: true
        // A Row's children are typed `Item`; only chips declare the marker.
        // qmllint disable missing-property
        readonly property var peers: {
            const out = []
            const kids = chip.parent ? chip.parent.children : []
            for (let index = 0; index < kids.length; index += 1) {
                const kid = kids[index]
                if (kid.isChoiceChip === true && kid.visible)
                    out.push(kid)
            }
            return out
        }
        // qmllint enable missing-property
        readonly property bool isFirst: chip.peers.length === 0 || chip.peers[0] === chip
        readonly property bool isLast: chip.peers.length === 0
            || chip.peers[chip.peers.length - 1] === chip
        readonly property bool pressed: chipMouse.pressed
        readonly property bool hasSwatch: chip.swatch.a > 0
        readonly property bool showCheck: chip.selected && !chip.hasSwatch
        readonly property real pill: chip.height / 2
        readonly property real restLeft: !chip.connected
            ? (chip.selected ? chip.pill : Theme.radiusMd)
            : (chip.selected || chip.isFirst ? chip.pill : Theme.radiusSegInner)
        readonly property real restRight: !chip.connected
            ? (chip.selected ? chip.pill : Theme.radiusMd)
            : (chip.selected || chip.isLast ? chip.pill : Theme.radiusSegInner)
        readonly property real leftCorner: chip.pressed
            ? Math.min(chip.restLeft, Theme.radiusButtonPress) : chip.restLeft
        readonly property real rightCorner: chip.pressed
            ? Math.min(chip.restRight, Theme.radiusButtonPress) : chip.restRight
        readonly property real sidePad: chip.connected
            ? (chip.selected ? 16 : 14) : (chip.showCheck ? 10 : 14)

        width: contentRow.implicitWidth + chip.sidePad * 2
        height: Theme.controlLg
        topLeftRadius: chip.leftCorner
        bottomLeftRadius: chip.leftCorner
        topRightRadius: chip.rightCorner
        bottomRightRadius: chip.rightCorner
        color: chip.selected ? Theme.secondaryContainer
            : (chip.connected ? Theme.surfaceContainer : "transparent")
        border.width: chip.activeFocus ? 2 : (!chip.connected && !chip.selected ? 1 : 0)
        border.color: chip.activeFocus ? Theme.accent : Theme.outlineVariant
        opacity: chip.enabled ? 1 : 0.38

        Behavior on width {
            enabled: Theme.motion
            SpringAnimation {
                spring: Theme.springSpatialFast
                damping: Theme.dampSpatialFast
                epsilon: 0.25
            }
        }
        Behavior on color {
            enabled: Theme.motion
            ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
        }
        Behavior on topLeftRadius {
            enabled: Theme.motion
            SpringAnimation {
                spring: Theme.springSpatialFast
                damping: Theme.dampSpatialFast
                epsilon: 0.25
            }
        }
        Behavior on bottomLeftRadius {
            enabled: Theme.motion
            SpringAnimation {
                spring: Theme.springSpatialFast
                damping: Theme.dampSpatialFast
                epsilon: 0.25
            }
        }
        Behavior on topRightRadius {
            enabled: Theme.motion
            SpringAnimation {
                spring: Theme.springSpatialFast
                damping: Theme.dampSpatialFast
                epsilon: 0.25
            }
        }
        Behavior on bottomRightRadius {
            enabled: Theme.motion
            SpringAnimation {
                spring: Theme.springSpatialFast
                damping: Theme.dampSpatialFast
                epsilon: 0.25
            }
        }

        /// A chip is one choice in a mutually exclusive set, which is a radio
        /// button however it is drawn; multi-select call sites say CheckBox.
        Accessible.role: Accessible.RadioButton
        Accessible.name: chip.label
        Accessible.checkable: true
        Accessible.checked: chip.selected
        Accessible.onPressAction: chip.clicked()

        activeFocusOnTab: true
        Keys.onReturnPressed: {
            chipRipple.pulse()
            chip.clicked()
        }
        Keys.onSpacePressed: {
            chipRipple.pulse()
            chip.clicked()
        }

        /// The hover state layer, shaped like the segment it sits on.
        Rectangle {
            anchors.fill: parent
            topLeftRadius: chip.topLeftRadius
            bottomLeftRadius: chip.bottomLeftRadius
            topRightRadius: chip.topRightRadius
            bottomRightRadius: chip.bottomRightRadius
            color: Theme.hover
            opacity: chipMouse.containsMouse ? 1 : 0
        }

        InkRipple {
            id: chipRipple
            radius: Math.max(chip.topLeftRadius, chip.topRightRadius)
        }

        Row {
            id: contentRow
            anchors.centerIn: parent
            spacing: 6

            Glyph {
                visible: chip.showCheck
                anchors.verticalCenter: parent.verticalCenter
                width: 14
                height: 14
                kind: "check"
                tint: Theme.inkOnSecondaryContainer
            }

            Rectangle {
                visible: chip.hasSwatch
                anchors.verticalCenter: parent.verticalCenter
                width: 12
                height: 12
                radius: width / 2
                color: chip.swatch
                border.width: 1
                border.color: chip.selected ? Theme.inkOnSecondaryContainer : Theme.outlineVariant
            }

            Text {
                id: chipText
                anchors.verticalCenter: parent.verticalCenter
                text: chip.label
                color: chip.selected ? Theme.inkOnSecondaryContainer : Theme.inkOnSurfaceVariant
                font.pixelSize: Theme.typeCaption
                font.weight: chip.selected ? Theme.weightEmphasis : Font.Normal
                textFormat: Text.PlainText
            }
        }

        MouseArea {
            id: chipMouse
            anchors.fill: parent
            hoverEnabled: true
            cursorShape: Qt.PointingHandCursor
            onPressed: function (mouse) { chipRipple.burst(mouse.x, mouse.y) }
            onReleased: chipRipple.release()
            onCanceled: chipRipple.release()
            onClicked: chip.clicked()
        }
    }

    /// The page's buttons are the shell's one M3 Expressive button: pill
    /// shaped, ripple, focus ring and the press morph. Filled for the page's
    /// commit action, tonal for everything beside it, text for row actions.
    component PrimaryButton: M3Button {
        variant: "filled"
        size: "lg"
    }

    component SecondaryButton: M3Button {
        variant: "tonal"
        size: "lg"
    }

    component SmallButton: M3Button {
        variant: "text"
        size: "md"
    }

    /// One of the eight tag colours. The chosen one wears an outer ring and a
    /// check, so the pick reads without telling hues apart; a press squeezes
    /// the dot on the fast spatial spring.
    component TagSwatch: Rectangle {
        id: swatch

        property int option: 0
        property bool selected: false

        signal clicked()

        width: 20
        height: 20
        radius: width / 2
        color: Theme.tagColor(option)
        scale: tagSwatchMouse.pressed ? 0.86 : 1

        Behavior on scale {
            enabled: Theme.motion
            SpringAnimation {
                spring: Theme.springSpatialFast
                damping: Theme.dampSpatialFast
                epsilon: 0.01
            }
        }

        Accessible.role: Accessible.RadioButton
        Accessible.name: qsTr("标签颜色 %1").arg(swatch.option + 1)
        Accessible.checkable: true
        Accessible.checked: swatch.selected
        Accessible.onPressAction: swatch.clicked()

        Rectangle {
            anchors.centerIn: parent
            width: parent.width + 6
            height: parent.height + 6
            radius: width / 2
            color: "transparent"
            border.width: 2
            border.color: Theme.ink
            visible: swatch.selected
        }

        Glyph {
            anchors.centerIn: parent
            width: 12
            height: 12
            visible: swatch.selected
            kind: "check"
            tint: Theme.readableInk(swatch.color, Theme.white)
        }

        MouseArea {
            id: tagSwatchMouse
            anchors.fill: parent
            cursorShape: Qt.PointingHandCursor
            onClicked: swatch.clicked()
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
}
