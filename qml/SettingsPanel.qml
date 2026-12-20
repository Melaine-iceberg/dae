pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Dialogs
import QtQuick.Shapes
import QtQml.Models
import Qt.labs.synchronizer
import dae 1.0
import "Localize.js" as Localize
import "Shortcut.js" as ShortcutJS
import "DialogFocus.js" as DialogFocus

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

    Keys.onTabPressed: function (event) {
        event.accepted = DialogFocus.cycle(root, true)
    }
    Keys.onBacktabPressed: function (event) {
        event.accepted = DialogFocus.cycle(root, false)
    }

    focus: visible

    Accessible.role: Accessible.Dialog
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
          keywords: "单击打开 双击打开 打开方式 直接键入 跳行定位 即时过滤 时间显示 大小单位 新建标签页 属性对话框 系统原生属性 启动时恢复标签页 会话 singleClickOpen typingAction timestampFormat sizeUnits newTabTarget nativeProperties restoreSession" },
        { page: "general", title: qsTr("复制与移动"),
          keywords: "复制 移动 元数据 权限 ACL 保留完整元数据 preserveCopyMetadata" },
        { page: "general", title: qsTr("图形渲染"),
          keywords: "Vulkan 渲染后端 GPU QSG_RHI_BACKEND vulkanRhi" },
        { page: "general", title: qsTr("文件列表"),
          keywords: "懒加载 元数据 statx 大目录 性能 lazyMetadata" },
        { page: "general", title: qsTr("删除与安全确认"),
          keywords: "删除 移到回收站 永久删除 确认 confirmTrash confirmDelete" },
        { page: "general", title: qsTr("工具栏按钮"),
          keywords: "工具栏按钮 快捷按钮 地址栏右侧 toolbarLeading toolbarTrailing toolbarExtras" },
        { page: "general", title: qsTr("默认文件管理器"),
          keywords: "默认应用 默认文件管理器 注册 系统关联 defaultManager" },
        { page: "appearance", title: qsTr("颜色"),
          keywords: "主题 深色 浅色 设备 跟随系统 强调色 遵循设备 自定义色 取色 界面语言 语言 theme accent language customAccent" },
        { page: "appearance", title: qsTr("网格与密度"),
          keywords: "界面密度 紧凑 标准 宽松 缩略图形状 文件大小单位 density gridThumb sizeUnits" },
        { page: "appearance", title: qsTr("界面"),
          keywords: "动效 减少动效 窗口材质 云母 亚克力 背景效果 毛玻璃 启动 主页小部件 motionScheme reduceMotion material blur frostedGlass shellFirst hiddenHomeSections" },
        { page: "appearance", title: qsTr("背景"),
          keywords: "背景图 背景图片 遮罩 壁纸 backgroundImage backgroundDim" },
        { page: "appearance", title: qsTr("字体"),
          keywords: "界面字体 等宽字体 字体族名 uiFont monoFont" },
        { page: "terminal", title: qsTr("终端"),
          keywords: "终端 字号 行高 字体 Shell 选中即复制 terminalFontSize terminalLineHeight terminalShell terminalProfile copyOnSelect" },
        { page: "shortcuts", title: qsTr("快捷键"),
          keywords: "快捷键 绑定 录制 清除绑定 恢复默认 shortcut" },
        { page: "actions", title: qsTr("外部动作"),
          keywords: "外部动作 程序 参数 预设 自定义动作 actions" },
        { page: "tags", title: qsTr("标签"),
          keywords: "标签 定义 颜色 导入 导出 重建索引 tags" },
        { page: "logs", title: qsTr("日志"),
          keywords: "日志 log 记录" }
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
    readonly property string backgroundNote: {
        if (Qt.platform.os === "linux")
            return root.blurSupported
                ? qsTr("当前 Wayland 合成器支持 ext-background-effect-v1，背景模糊可用。")
                : qsTr("当前 Wayland 合成器未提供 ext-background-effect-v1；窗口会保持实色背景。")
        if (Qt.platform.os === "osx")
            return root.blurSupported
                ? qsTr("macOS 使用系统毛玻璃效果，跟随窗口的深浅色。")
                : qsTr("当前系统不支持窗口背景模糊。")
        return ""
    }

    /// Grouping mirrors the Rust action catalogue. Everything here is edited
    /// by id, so a missing translation never changes the stored key.
    readonly property var shortcutGroups: [
        {
            title: qsTr("全局"),
            actions: [
                { id: "app.commandBar", label: qsTr("命令面板"),
                  detail: qsTr("打开文件与命令的快速搜索") },
                { id: "app.pathJump", label: qsTr("跳转路径"),
                  detail: qsTr("在地址栏中直接输入路径") },
                { id: "app.toggleTerminal", label: qsTr("切换终端"),
                  detail: qsTr("显示或隐藏内嵌终端") },
                { id: "app.openSettings", label: qsTr("打开设置"),
                  detail: qsTr("打开这个设置面板") },
                { id: "app.newWindow", label: qsTr("新建窗口"),
                  detail: qsTr("在相同目录打开一个新窗口") },
                { id: "app.newTab", label: qsTr("新建标签页"),
                  detail: qsTr("在当前标签页之后新建一个") },
                { id: "app.closeTab", label: qsTr("关闭标签页"),
                  detail: qsTr("关闭当前标签页") },
                { id: "app.reopenTab", label: qsTr("重新打开标签页"),
                  detail: qsTr("恢复最近关闭的标签页") },
                { id: "app.nextTab", label: qsTr("下一个标签页"),
                  detail: qsTr("按顺序切换到下一个标签页") },
                { id: "app.previousTab", label: qsTr("上一个标签页"),
                  detail: qsTr("按顺序切换到上一个标签页") },
                { id: "app.toggleSidebar", label: qsTr("切换侧栏"),
                  detail: qsTr("显示或隐藏侧栏") },
                { id: "app.toggleInspector", label: qsTr("切换检查器"),
                  detail: qsTr("显示或隐藏右侧检查器") }
            ]
        },
        {
            title: qsTr("浏览与选择"),
            actions: [
                { id: "explorer.clearSelection", label: qsTr("清除选择"),
                  detail: qsTr("取消当前所有选中项") },
                { id: "explorer.goBack", label: qsTr("后退"),
                  detail: qsTr("回到上一个访问过的文件夹") },
                { id: "explorer.goForward", label: qsTr("前进"),
                  detail: qsTr("回到后退之前所在的文件夹") },
                { id: "explorer.focusSearch", label: qsTr("搜索"),
                  detail: qsTr("把焦点移到搜索框") },
                { id: "explorer.selectAll", label: qsTr("全选"),
                  detail: qsTr("选中当前目录的全部条目") },
                { id: "explorer.toggleHidden", label: qsTr("显示隐藏文件"),
                  detail: qsTr("切换隐藏文件和目录的可见性") },
                { id: "explorer.rename", label: qsTr("重命名"),
                  detail: qsTr("重命名当前选中项") },
                { id: "explorer.preview", label: qsTr("预览"),
                  detail: qsTr("打开或关闭当前项的预览") },
                { id: "explorer.switchPane", label: qsTr("切换窗格"),
                  detail: qsTr("在分屏的两个窗格之间移动焦点") },
                { id: "explorer.properties", label: qsTr("属性"),
                  detail: qsTr("打开选中项的属性") },
                { id: "explorer.refresh", label: qsTr("刷新"),
                  detail: qsTr("重新读取当前目录") },
                { id: "explorer.newFolder", label: qsTr("新建文件夹"),
                  detail: qsTr("在当前位置新建文件夹") },
                { id: "explorer.toggleSplit", label: qsTr("切换分屏"),
                  detail: qsTr("打开或关闭双窗格") },
                { id: "explorer.displayOptions", label: qsTr("显示选项"),
                  detail: qsTr("打开视图、排序与列菜单") },
                { id: "explorer.filters", label: qsTr("过滤"),
                  detail: qsTr("打开类型、时间与大小过滤") },
                { id: "explorer.cycleView", label: qsTr("切换视图"),
                  detail: qsTr("在列表、网格与分栏之间循环") },
                { id: "explorer.viewList", label: qsTr("列表视图"),
                  detail: qsTr("直接切换到详细列表") },
                { id: "explorer.viewGrid", label: qsTr("网格视图"),
                  detail: qsTr("直接切换到图标网格") },
                { id: "explorer.viewColumn", label: qsTr("分栏视图"),
                  detail: qsTr("直接切换到 Miller 分栏") },
                { id: "explorer.toggleSizeUnits", label: qsTr("切换大小单位"),
                  detail: qsTr("在 KB/MB 与 KiB/MiB 之间切换") },
                { id: "explorer.toggleFlatten", label: qsTr("压平视图"),
                  detail: qsTr("将当前文件夹子目录中的文件平铺列出") },
                { id: "explorer.toggleTreeInList", label: qsTr("列表树形展开"),
                  detail: qsTr("在列表视图内用折叠三角就地展开子目录") },
                { id: "explorer.toggleSyncBrowsing", label: qsTr("双栏同步浏览"),
                  detail: qsTr("分屏时在一侧进入或返回子目录同步联动对侧") },
                { id: "explorer.compareDirectories", label: qsTr("对比左右目录"),
                  detail: qsTr("在分屏下高亮仅左侧、仅右侧、较新与不同哈希文件") },
                { id: "explorer.toggleTabLock", label: qsTr("锁定标签页根目录"),
                  detail: qsTr("允许浏览子目录并可随时点击锁徽章回到锁定根") },
                { id: "explorer.manageWorkspaces", label: qsTr("命名工作区"),
                  detail: qsTr("打开工作区管理器保存或切换整套标签与分屏布局") },
                { id: "explorer.toggleShelf", label: qsTr("暂存篮"),
                  detail: qsTr("显示或隐藏侧栏暂存篮") },
                { id: "explorer.terminalJumpFolder", label: qsTr("终端跳转当前目录"),
                  detail: qsTr("让内嵌终端 cd 到当前标签的文件夹") }
            ]
        },
        {
            title: qsTr("文件操作"),
            actions: [
                { id: "explorer.copy", label: qsTr("复制"),
                  detail: qsTr("把选中项复制到剪贴板") },
                { id: "explorer.cut", label: qsTr("剪切"),
                  detail: qsTr("把选中项剪切到剪贴板") },
                { id: "explorer.paste", label: qsTr("粘贴"),
                  detail: qsTr("把剪贴板内容粘贴到当前目录") },
                { id: "explorer.undo", label: qsTr("撤销"),
                  detail: qsTr("撤销上一次文件操作") },
                { id: "explorer.redo", label: qsTr("重做"),
                  detail: qsTr("重做上一次撤销的操作") },
                { id: "explorer.redoAlt", label: qsTr("重做（备用键）"),
                  detail: qsTr("重做的第二个快捷键") },
                { id: "explorer.trash", label: qsTr("移到回收站"),
                  detail: qsTr("把选中项移到回收站") },
                { id: "explorer.deletePermanent", label: qsTr("永久删除"),
                  detail: qsTr("不经过回收站直接删除") },
                { id: "explorer.copyPath", label: qsTr("复制路径"),
                  detail: qsTr("把选中项的完整路径复制到剪贴板") },
                { id: "explorer.copyName", label: qsTr("复制名称"),
                  detail: qsTr("只复制选中项的名称") },
                { id: "explorer.openWith", label: qsTr("打开方式"),
                  detail: qsTr("选择用哪个程序打开选中项") },
                { id: "explorer.compressZip", label: qsTr("压缩为 ZIP"),
                  detail: qsTr("把选中项压缩成一个 ZIP") },
                { id: "explorer.extractHere", label: qsTr("解压到此处"),
                  detail: qsTr("就地解开选中的压缩包") },
                { id: "explorer.measureSize", label: qsTr("计算大小"),
                  detail: qsTr("统计选中文件夹占用的空间") },
                { id: "explorer.compareHashes", label: qsTr("比较 SHA-256"),
                  detail: qsTr("比较两个本地文件的 SHA-256") },
                { id: "explorer.findDuplicates", label: qsTr("查找重复文件"),
                  detail: qsTr("扫描当前目录中的重复文件") },
                { id: "explorer.analyzeSpace", label: qsTr("空间占用分析"),
                  detail: qsTr("打开矩形树图与空间清理榜单统计磁盘占用") },
                { id: "explorer.duplicate", label: qsTr("创建副本"),
                  detail: qsTr("在同目录创建选中项的副本") },
                { id: "explorer.createShortcut", label: qsTr("创建快捷方式"),
                  detail: qsTr("为选中项创建快捷方式") },
                { id: "explorer.moveTo", label: qsTr("移动到…"),
                  detail: qsTr("把选中项移动到另一个文件夹") },
                { id: "explorer.bulkRename", label: qsTr("批量重命名"),
                  detail: qsTr("用规则重命名当前选择") },
                { id: "explorer.openSystemTerminal", label: qsTr("在终端中打开"),
                  detail: qsTr("在系统终端中打开当前目录") }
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
                    detail: action.detail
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
        root.terminalStatus = Workspace.installShellIntegration()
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

    /// One section's rows on one raised plate, the way Chrome groups a
    /// settings sub-page: 12 dp corners, a hairline edge, and rows inset so
    /// their dividers stop short of the card edge. The default property
    /// feeds the inner column, so a section reads as plain rows between
    /// `SettingsCard { ... }` braces.
    component SettingsCard: Rectangle {
        id: card

        property int contentSpacing: 0
        default property alias content: cardColumn.data

        width: parent ? parent.width : 0
        height: cardColumn.implicitHeight + 16
        radius: Theme.radiusLg
        color: Theme.raised
        border.width: Theme.ruleWidth(Screen.devicePixelRatio)
        border.color: root.hairline

        Column {
            id: cardColumn
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.leftMargin: 16
            anchors.rightMargin: 16
            anchors.top: parent.top
            anchors.topMargin: 8
            spacing: card.contentSpacing
        }
    }

    /// §11.7: settings is a page, and every key-value row carries the control
    /// on the right and a per-row default beside it.
    component SettingsRow: Item {
        id: setting

        property string label
        property string description
        property bool showReset: true
        /// The last row of a card carries no divider: the card's own edge
        /// closes the group.
        property bool showSeparator: true
        default property alias control: controlHost.data
        signal reset()

        width: parent ? parent.width : 0
        /// A row with a second line needs the extra 14 dp: at 40 dp the 12 px
        /// note sat two pixels under the 14 px label and the pair read as one
        /// smudged line, with the separator touching the descenders.
        height: setting.description !== "" ? 54 : 44

        HoverHandler {
            id: rowHover
        }

        Text {
            id: rowLabel
            x: 0
            y: setting.description !== ""
                ? 7 : Math.round((setting.height - rowLabel.height) / 2)
            width: Math.max(80, controlHost.x - 12)
            text: setting.label
            color: root.textColor
            font.pixelSize: Theme.typeBody
            textFormat: Text.PlainText
            elide: Text.ElideRight
        }

        Text {
            visible: setting.description !== ""
            x: 0
            y: rowLabel.y + rowLabel.height + 3
            width: Math.max(80, controlHost.x - 12)
            text: setting.description
            color: root.faintColor
            font.pixelSize: Theme.typeCaption
            textFormat: Text.PlainText
            elide: Text.ElideRight
        }

        Item {
            id: controlHost
            anchors.right: setting.showReset ? resetButton.left : parent.right
            anchors.rightMargin: setting.showReset ? 8 : 0
            anchors.verticalCenter: parent.verticalCenter
            width: childrenRect.width
            height: childrenRect.height
        }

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
                || resetButton.activeFocus ? 1 : 0
            Behavior on opacity {
                NumberAnimation {
                    duration: 110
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

        Rectangle {
            visible: setting.showSeparator
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.bottom: parent.bottom
            height: Theme.ruleWidth(Screen.devicePixelRatio)
            color: root.hairline
            opacity: 0.7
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
        // Chrome's settings rail: a title, a search pill, then destinations
        // with icons whose selection is a full pill. No divider — the page
        // ground continues under the rail.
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
            }

            Rectangle {
                id: searchField

                // Above the nav column: the results popup hangs over it.
                z: 20

                x: 16
                y: 62
                width: parent.width - 32
                height: 40
                radius: 20
                color: root.fieldColor
                border.width: 1
                border.color: settingsSearch.activeFocus
                    ? root.accent : Theme.outlineVariant

                Glyph {
                    x: 14
                    anchors.verticalCenter: parent.verticalCenter
                    width: 18
                    height: 18
                    kind: "search"
                    tint: root.mutedColor
                }

                TextInput {
                    id: settingsSearch

                    Accessible.role: Accessible.EditableText
                    Accessible.name: qsTr("搜索设置")

                    anchors.left: parent.left
                    anchors.leftMargin: 40
                    anchors.right: parent.right
                    anchors.rightMargin: 12
                    anchors.verticalCenter: parent.verticalCenter
                    color: root.textColor
                    selectionColor: root.accent
                    selectedTextColor: Theme.inkOnAccent
                    font.pixelSize: Theme.typeBody
                    selectByMouse: true
                    clip: true
                    onAccepted: {
                        if (root.searchResults.length > 0)
                            root.goToPage(root.searchResults[0].page)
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
                    color: root.faintColor
                    font.pixelSize: Theme.typeBody
                }

                Rectangle {
                    visible: settingsSearch.text.trim() !== ""
                        && root.searchResults.length > 0
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.top: parent.bottom
                    anchors.topMargin: 6
                    height: searchResultsColumn.implicitHeight + 12
                    radius: Theme.radiusLg
                    color: Theme.raised
                    border.width: Theme.ruleWidth(Screen.devicePixelRatio)
                    border.color: root.hairline
                    z: 10

                    Column {
                        id: searchResultsColumn

                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: parent.top
                        anchors.topMargin: 6
                        spacing: 2

                        Repeater {
                            model: root.searchResults

                            delegate: Rectangle {
                                id: searchResultRow

                                required property var modelData

                                width: parent.width
                                height: 40
                                radius: 20
                                color: searchResultMouse.containsMouse
                                    ? root.hoverFill : "transparent"

                                Accessible.role: Accessible.Button
                                Accessible.name: searchResultRow.modelData.title
                                Accessible.onPressAction:
                                    root.goToPage(searchResultRow.modelData.page)

                                Text {
                                    x: 16
                                    anchors.verticalCenter: parent.verticalCenter
                                    width: parent.width - resultPageLabel.width - 32
                                    text: searchResultRow.modelData.title
                                    color: root.textColor
                                    font.pixelSize: Theme.typeBody
                                    elide: Text.ElideRight
                                }

                                Text {
                                    id: resultPageLabel

                                    anchors.right: parent.right
                                    anchors.rightMargin: 16
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: root.pageTitleOf(searchResultRow.modelData.page)
                                    color: root.faintColor
                                    font.pixelSize: Theme.typeCaption
                                    elide: Text.ElideRight
                                }

                                MouseArea {
                                    id: searchResultMouse

                                    anchors.fill: parent
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    onClicked:
                                        root.goToPage(searchResultRow.modelData.page)
                                }
                            }
                        }
                    }
                }
            }

            Column {
                x: 16
                y: 118
                width: parent.width - 32
                spacing: 4

                NavItem { label: qsTr("常规与工具栏"); value: "general"; glyph: "gear" }
                NavItem { label: qsTr("外观与字体"); value: "appearance"; glyph: "eye" }
                NavItem { label: qsTr("终端"); value: "terminal"; glyph: "terminal" }
                NavItem { label: qsTr("快捷键"); value: "shortcuts"; glyph: "list" }
                NavItem { label: qsTr("外部动作"); value: "actions"; glyph: "external" }
                NavItem { label: qsTr("标签"); value: "tags"; glyph: "tag" }
                NavItem { label: qsTr("日志"); value: "logs"; glyph: "text" }
            }
        }

        // ------------------------------------------------------------ content
        Item {
            id: content
            x: sidebar.width
            width: parent.width - sidebar.width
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

                    Text {
                        text: qsTr("常规与工具栏")
                        color: root.textColor
                        font.pixelSize: Theme.typeHeading
                        font.weight: Font.Medium
                    }

                    Text {
                        y: 6
                        width: Math.min(parent.width, 620)
                        text: qsTr("日常交互方式、安全确认、自定义工具栏按钮与默认应用关联。")
                        color: root.mutedColor
                        font.pixelSize: Theme.typeCaption
                        wrapMode: Text.WordWrap
                    }

                    Item { width: 1; height: 18 }

                    Text {
                        height: 34
                        verticalAlignment: Text.AlignBottom
                        text: qsTr("浏览与交互")
                        color: Theme.inkSecondary
                        font.pixelSize: Theme.typeCaption
                        font.weight: Font.DemiBold
                    }

                    SettingsCard {
                    SettingsRow {
                        label: qsTr("项目打开方式")
                        description: qsTr("控制单击文件或文件夹时的默认动作（按 Ctrl / Shift 仍可多选）。")
                        onReset: ExplorerPrefs.setBool("singleClickOpen", false)

                        Row {
                            spacing: 6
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
                        description: qsTr("在列表内直接按下字符键时，按拼音首字母跳行定位或打开即时过滤栏。")
                        onReset: ExplorerPrefs.setString("typingAction", "jump")

                        Row {
                            spacing: 6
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
                        description: qsTr("列表中“修改时间”与“创建时间”的呈现方式。")
                        onReset: ExplorerPrefs.setString("timestampFormat", "relative")

                        Row {
                            spacing: 6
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
                        description: qsTr("选择 1024 进制 (KiB/MiB) 或 1000 进制 (KB/MB)。")
                        onReset: ExplorerPrefs.setString("sizeUnits", "binary")

                        Row {
                            spacing: 6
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
                        description: qsTr("点击 + 或按 Ctrl+T 时打开的初始位置。")
                        onReset: ExplorerPrefs.setString("newTabTarget", "current")

                        Row {
                            spacing: 6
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
                        description: qsTr("点击“属性”时弹出 Windows 系统原生的属性对话框；默认关闭，使用内置属性页。")
                        onReset: ExplorerPrefs.setBool("nativeProperties", false)

                        Row {
                            spacing: 6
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
                        showSeparator: false
                        description: qsTr("下次打开应用时恢复上次退出前打开的文件夹标签。")
                        onReset: ExplorerPrefs.setBool("restoreSession", true)

                        Row {
                            spacing: 6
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

                    Item { width: 1; height: 14 }

                    Text {
                        height: 34
                        verticalAlignment: Text.AlignBottom
                        text: qsTr("复制与移动")
                        color: Theme.inkSecondary
                        font.pixelSize: Theme.typeCaption
                        font.weight: Font.DemiBold
                        visible: Qt.platform.os === "linux"
                    }

                    SettingsCard {
                        visible: Qt.platform.os === "linux"

                        SettingsRow {
                        visible: Qt.platform.os === "linux"
                        label: qsTr("保留完整元数据")
                        showSeparator: false
                        description: qsTr("本地复制和跨磁盘移动时保留权限、ACL、扩展属性及纳秒时间戳。关闭可加快大量小文件的复制，但目标文件只获得基本权限。")
                        onReset: Workspace.applyPreserveCopyMetadata(true)

                        Row {
                            spacing: 6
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

                    Text {
                        height: 34
                        verticalAlignment: Text.AlignBottom
                        text: qsTr("图形渲染")
                        color: Theme.inkSecondary
                        font.pixelSize: Theme.typeCaption
                        font.weight: Font.DemiBold
                        visible: Qt.platform.os === "linux"
                    }

                    SettingsCard {
                        visible: Qt.platform.os === "linux"

                        SettingsRow {
                        visible: Qt.platform.os === "linux"
                        label: qsTr("Vulkan 渲染后端")
                        showSeparator: false
                        description: qsTr("让 Qt Quick 使用 Vulkan 后端（QSG_RHI_BACKEND=vulkan）绘制界面。修改后需要重启应用才生效；若环境中已设置 QSG_RHI_BACKEND，则以环境变量为准。")
                        onReset: ExplorerPrefs.setBool("vulkanRhi", false)

                        Row {
                            spacing: 6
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

                    Item { width: 1; height: 14 }

                    Text {
                        height: 34
                        verticalAlignment: Text.AlignBottom
                        text: qsTr("文件列表")
                        color: Theme.inkSecondary
                        font.pixelSize: Theme.typeCaption
                        font.weight: Font.DemiBold
                        visible: Qt.platform.os === "linux"
                    }

                    SettingsCard {
                        visible: Qt.platform.os === "linux"

                        SettingsRow {
                            visible: Qt.platform.os === "linux"
                            label: qsTr("懒加载元数据")
                            showSeparator: false
                            description: qsTr("先显示文件名与类型，再在后台补齐大小、时间、权限等元数据。大目录的列表行会更早出现，但会多消耗约 20% CPU；对之后打开的目录生效，仅 Linux 支持。")
                            onReset: ExplorerPrefs.setBool("lazyMetadata", false)

                            Row {
                                spacing: 6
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

                    Item { width: 1; height: 14 }

                    Text {
                        height: 34
                        verticalAlignment: Text.AlignBottom
                        text: qsTr("删除与安全确认")
                        color: Theme.inkSecondary
                        font.pixelSize: Theme.typeCaption
                        font.weight: Font.DemiBold
                    }

                    SettingsCard {
                    SettingsRow {
                        label: qsTr("移到回收站前确认")
                        description: qsTr("按 Delete 或从菜单删除本地文件时是否弹出确认窗口。")
                        onReset: ExplorerPrefs.setBool("confirmTrash", false)

                        Row {
                            spacing: 6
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
                        showSeparator: false
                        description: qsTr("使用 Shift+Delete 永久删除（无法撤回）时弹出确认窗口。")
                        onReset: ExplorerPrefs.setBool("confirmDelete", true)

                        Row {
                            spacing: 6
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

                    Item { width: 1; height: 14 }

                    Text {
                        height: 34
                        verticalAlignment: Text.AlignBottom
                        text: qsTr("工具栏按钮")
                        color: Theme.inkSecondary
                        font.pixelSize: Theme.typeCaption
                        font.weight: Font.DemiBold
                    }

                    Text {
                        width: Math.min(parent.width, 620)
                        text: qsTr("启用常用快捷按钮显示在地址栏右侧；也可以直接拖动工具栏图标调整排序。")
                        color: root.faintColor
                        font.pixelSize: Theme.typeCaption
                        wrapMode: Text.WordWrap
                    }

                    Item { width: 1; height: 8 }

                    SettingsCard {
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
                                label: modelData.label
                                selected: root.hasToolbarExtra(modelData.id)
                                onClicked: root.toggleToolbarExtra(modelData.id)
                            }
                        }
                    }

                    Item { width: 1; height: 6 }

                    SettingsRow {
                        label: qsTr("工具栏默认布局")
                        description: qsTr("恢复默认图标顺序并清空附加快捷按钮。")
                        showReset: false
                        showSeparator: false

                        Rectangle {
                            width: 96
                            height: Theme.controlMd
                            radius: Theme.radiusSm
                            color: toolbarResetMouse.containsMouse
                                ? root.hoverFill : "transparent"
                            border.width: 1
                            border.color: Theme.outlineVariant

                            Text {
                                anchors.centerIn: parent
                                text: qsTr("恢复默认")
                                color: root.accent
                                font.pixelSize: Theme.typeCaption
                                font.weight: Theme.weightStrong
                            }

                            MouseArea {
                                id: toolbarResetMouse
                                Accessible.role: Accessible.Button
                                Accessible.name: qsTr("恢复默认工具栏")
                                anchors.fill: parent
                                hoverEnabled: true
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
                    }

                    Item { width: 1; height: 14 }

                    Text {
                        height: 34
                        verticalAlignment: Text.AlignBottom
                        text: qsTr("默认文件管理器")
                        color: Theme.inkSecondary
                        font.pixelSize: Theme.typeCaption
                        font.weight: Font.DemiBold
                    }

                    Text {
                        width: Math.min(parent.width, 620)
                        text: qsTr("把 dae 注册为系统打开文件夹的默认应用，并在 Linux 上让其他应用的文件选择器改用 dae。该项修改操作系统关联，不写入 settings.toml。")
                        color: root.faintColor
                        font.pixelSize: Theme.typeCaption
                        wrapMode: Text.WordWrap
                    }

                    Item { width: 1; height: 10 }

                    SettingsCard {
                    Row {
                        height: Theme.controlXs
                        spacing: 7

                        Glyph {
                            visible: Workspace.defaultManagerBusy
                            anchors.verticalCenter: parent.verticalCenter
                            width: 12
                            height: 12
                            kind: "refresh"
                            tint: root.faintColor

                            RotationAnimator on rotation {
                                running: Workspace.defaultManagerBusy
                                loops: Animation.Infinite
                                from: 0
                                to: 360
                                duration: 900
                            }
                        }

                        Glyph {
                            visible: !Workspace.defaultManagerBusy && Workspace.defaultManagerIsDefault
                            anchors.verticalCenter: parent.verticalCenter
                            width: 12
                            height: 12
                            kind: "check"
                            tint: Theme.success
                        }

                        Text {
                            anchors.verticalCenter: parent.verticalCenter
                            text: root.defaultManagerState
                            color: root.defaultManagerStateColor
                            font.pixelSize: Theme.typeCaption
                        }
                    }

                    Item {
                        width: 1
                        height: Workspace.defaultManagerDetail !== "" ? 6 : 0
                    }

                    Text {
                        width: Math.min(parent.width, 620)
                        visible: text !== ""
                        text: root.localizeDetail(Workspace.defaultManagerDetail)
                        color: root.mutedColor
                        font.pixelSize: Theme.typeCaption
                        wrapMode: Text.WordWrap
                    }

                    Item { width: 1; height: 10 }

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

                    Text {
                        text: qsTr("外观与字体")
                        color: root.textColor
                        font.pixelSize: Theme.typeHeading
                        font.weight: Font.Medium
                    }

                    Text {
                        y: 6
                        width: Math.min(parent.width, 620)
                        text: qsTr("颜色、密度、材质、背景与字体都在这里；外观与等宽字体立即生效。")
                        color: root.mutedColor
                        font.pixelSize: Theme.typeCaption
                        wrapMode: Text.WordWrap
                    }

                    Item { width: 1; height: 18 }

                    // ── 颜色 ────────────────────────────────────────────────
                    Text {
                        height: 34
                        verticalAlignment: Text.AlignBottom
                        text: qsTr("颜色")
                        color: Theme.inkSecondary
                        font.pixelSize: Theme.typeCaption
                        font.weight: Font.DemiBold
                    }

                    SettingsCard {
                    // Chrome's 自定义外观 panel, mapped onto the store's two
                    // axes: the segmented control is Appearance.theme (设备
                    // is "system"), a circle picks the accent seed (brand
                    // first, then the custom palette), the eyedropper cell
                    // opens the colour dialog, and the switch under the grid
                    // is accent === "system" — Chrome's follow-device-colours
                    // is the OS accent, separate from the light/dark mode.
                    // Picking a circle while the switch is on therefore turns
                    // it off: the accent source moves with the pick.
                    Item {
                        width: parent.width
                        height: appearancePicker.implicitHeight + 20

                        Column {
                            id: appearancePicker

                            x: 0
                            y: 10
                            /// Chrome's panel is a narrow column; in a wide
                            /// card the same grid would stretch its tiles to
                            /// banners, so the picker keeps a panel measure.
                            width: Math.min(parent.width, 560)
                            spacing: 14

                            // ── 浅色 / 深色 / 设备 ──────────────────────
                            Rectangle {
                                width: parent.width
                                height: 44
                                radius: height / 2
                                color: Theme.canvas
                                border.width: Theme.edgeWidth
                                border.color: Theme.outlineVariant

                                Row {
                                    anchors.fill: parent
                                    anchors.margins: 4
                                    spacing: 0

                                    Repeater {
                                        model: root.themeOptions
                                        delegate: Rectangle {
                                            id: segmentItem
                                            required property var modelData
                                            readonly property bool picked:
                                                Appearance.theme === modelData.value
                                            width: parent.width / 3
                                            height: parent.height
                                            radius: height / 2
                                            color: segmentItem.picked
                                                ? Theme.accent
                                                : (segmentMouse.containsMouse
                                                   ? Theme.hover : "transparent")

                                            Behavior on color {
                                                enabled: Theme.motion
                                                ColorAnimation {
                                                    duration: Theme.motionFast
                                                    easing.type: Theme.motionEaseEffects
                                                }
                                            }

                                            Accessible.role: Accessible.RadioButton
                                            Accessible.name: modelData.label
                                            Accessible.checkable: true
                                            Accessible.checked: segmentItem.picked
                                            Accessible.onPressAction:
                                                Appearance.chooseTheme(segmentItem.modelData.value)

                                            activeFocusOnTab: true
                                            Keys.onReturnPressed:
                                                Appearance.chooseTheme(segmentItem.modelData.value)
                                            Keys.onSpacePressed:
                                                Appearance.chooseTheme(segmentItem.modelData.value)

                                            Rectangle {
                                                anchors.fill: parent
                                                anchors.margins: 2
                                                radius: height / 2
                                                color: "transparent"
                                                border.width: 2
                                                border.color: Theme.accent
                                                visible: segmentItem.activeFocus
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
                                                        ? Theme.inkOnAccent : Theme.inkSecondary
                                                }

                                                Text {
                                                    anchors.verticalCenter: parent.verticalCenter
                                                    text: segmentItem.modelData.label
                                                    color: segmentItem.picked
                                                        ? Theme.inkOnAccent : root.mutedColor
                                                    font.pixelSize: Theme.typeBody
                                                    font.weight: segmentItem.picked
                                                        ? Theme.weightStrong : Font.Normal
                                                }
                                            }

                                            MouseArea {
                                                id: segmentMouse
                                                anchors.fill: parent
                                                hoverEnabled: true
                                                cursorShape: Qt.PointingHandCursor
                                                onClicked: Appearance.chooseTheme(
                                                    segmentItem.modelData.value)
                                            }
                                        }
                                    }
                                }
                            }

                            // ── 色圈网格 + 取色格 ───────────────────────
                            Grid {
                                width: parent.width
                                columns: 4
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
                                        // Chrome's circle is three tones of one
                                        // hue: pale container on top, primary
                                        // bottom-left, mid secondary bottom-right.
                                        readonly property color toneTop:
                                            Theme.hslColor(swatchTile.hsl.h, swatchTile.hsl.s, 0.90, 1)
                                        readonly property color toneLeft:
                                            Theme.hslColor(swatchTile.hsl.h, swatchTile.hsl.s, 0.40, 1)
                                        readonly property color toneRight:
                                            Theme.hslColor(swatchTile.hsl.h, swatchTile.hsl.s, 0.68, 1)
                                        width: (appearancePicker.width - 24) / 4
                                        height: 84
                                        radius: Theme.radiusLg
                                        color: swatchMouse.containsMouse
                                            ? Theme.fieldHover : Theme.inset

                                        Accessible.role: Accessible.RadioButton
                                        Accessible.name: modelData.brand
                                            ? qsTr("品牌色") : modelData.seed
                                        Accessible.checkable: true
                                        Accessible.checked: swatchTile.picked
                                        Accessible.onPressAction: {
                                            if (swatchTile.modelData.brand)
                                                Appearance.chooseAccent("brand")
                                            else
                                                Appearance.chooseCustomAccent(swatchTile.modelData.seed)
                                        }

                                        activeFocusOnTab: true
                                        Keys.onReturnPressed: swatchTile.pickedClicked()
                                        Keys.onSpacePressed: swatchTile.pickedClicked()
                                        function pickedClicked(): void {
                                            if (swatchTile.modelData.brand)
                                                Appearance.chooseAccent("brand")
                                            else
                                                Appearance.chooseCustomAccent(swatchTile.modelData.seed)
                                        }

                                        Rectangle {
                                            anchors.fill: parent
                                            anchors.margins: 3
                                            radius: Theme.radiusMd
                                            color: "transparent"
                                            border.width: 2
                                            border.color: Theme.accent
                                            visible: swatchTile.activeFocus
                                        }

                                        Item {
                                            id: swatchCircle

                                            anchors.centerIn: parent
                                            width: Math.min(58, parent.width - 24)
                                            height: width

                                            Rectangle {
                                                anchors.fill: parent
                                                radius: width / 2
                                                color: swatchTile.toneRight
                                            }

                                            Shape {
                                                anchors.fill: parent
                                                preferredRendererType: Shape.CurveRenderer

                                                // Top semicircle, then the
                                                // bottom-left quadrant; the
                                                // base circle shows through as
                                                // the bottom-right quadrant.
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
                                    width: (appearancePicker.width - 24) / 4
                                    height: 84
                                    radius: Theme.radiusLg
                                    color: pickerTile.picked ? Theme.selection
                                        : (pickerMouse.containsMouse
                                           ? Theme.fieldHover : Theme.inset)

                                    Accessible.role: Accessible.RadioButton
                                    Accessible.name: qsTr("自定义颜色")
                                    Accessible.checkable: true
                                    Accessible.checked: pickerTile.picked
                                    Accessible.onPressAction: accentPicker.open()

                                    activeFocusOnTab: true
                                    Keys.onReturnPressed: accentPicker.open()
                                    Keys.onSpacePressed: accentPicker.open()

                                    Rectangle {
                                        anchors.fill: parent
                                        anchors.margins: 3
                                        radius: Theme.radiusMd
                                        color: "transparent"
                                        border.width: 2
                                        border.color: Theme.accent
                                        visible: pickerTile.activeFocus
                                    }

                                    Glyph {
                                        anchors.centerIn: parent
                                        width: 22
                                        height: 22
                                        kind: "eyedropper"
                                        tint: pickerTile.picked
                                            ? Theme.accent : Theme.inkSecondary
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

                            Rectangle {
                                width: parent.width
                                height: Theme.ruleWidth(Screen.devicePixelRatio)
                                color: root.hairline
                            }

                            // ── 遵循设备强调色 ──────────────────────────
                            Item {
                                width: parent.width
                                height: 40

                                Text {
                                    anchors.left: parent.left
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: qsTr("遵循设备强调色")
                                    color: root.textColor
                                    font.pixelSize: Theme.typeBody
                                }

                                M3Switch {
                                    id: followDeviceSwitch

                                    anchors.right: parent.right
                                    anchors.verticalCenter: parent.verticalCenter
                                    checked: Appearance.accent === "system"
                                    Accessible.name: qsTr("遵循设备强调色")
                                    onClicked: Appearance.chooseAccent(
                                        Appearance.accent === "system" ? "brand" : "system")
                                }
                            }
                        }

                        ColorDialog {
                            id: accentPicker
                            onAccepted: Appearance.chooseCustomAccent(selectedColor)
                        }
                    }

                    Rectangle {
                        x: 0
                        width: Math.min(parent.width, 560)
                        height: Theme.ruleWidth(Screen.devicePixelRatio)
                        color: root.hairline
                    }

                    SettingsRow {
                        label: qsTr("界面语言")
                        showSeparator: false
                        description: qsTr("切换后整个窗口立即重新翻译。")
                        onReset: Appearance.chooseLanguage("system")
                    }

                    Flow {
                        width: parent.width
                        spacing: 8

                        Repeater {
                            model: root.languageOptions
                            delegate: ChoiceChip {
                                required property var modelData
                                label: modelData.label
                                selected: Appearance.language === modelData.value
                                onClicked: Appearance.chooseLanguage(modelData.value)
                            }
                        }
                    }
                    }

                    Item { width: 1; height: 14 }

                    // ── 网格与密度 ──────────────────────────────────────────
                    Text {
                        height: 34
                        verticalAlignment: Text.AlignBottom
                        text: qsTr("网格与密度")
                        color: Theme.inkSecondary
                        font.pixelSize: Theme.typeCaption
                        font.weight: Font.DemiBold
                    }

                    SettingsCard {
                    SettingsRow {
                        label: qsTr("界面密度")
                        description: qsTr("影响文件列表的行高与网格间距。")
                        onReset: ExplorerPrefs.setString("density", "comfortable")

                        Row {
                            spacing: 8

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
                        description: qsTr("网格视图的缩略图比例；1:1 更适合图标。")
                        onReset: ExplorerPrefs.setString("gridThumb", "portrait")

                        Row {
                            spacing: 8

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

                    SettingsRow {
                        label: qsTr("文件大小单位")
                        showSeparator: false
                        description: qsTr("只影响显示；排序与比较仍用字节数。")
                        onReset: ExplorerPrefs.setString("sizeUnits", "binary")

                        Row {
                            spacing: 8

                            Repeater {
                                model: [
                                    { value: "binary", label: qsTr("二进制（KiB）") },
                                    { value: "decimal", label: qsTr("十进制（KB）") }
                                ]
                                delegate: ChoiceChip {
                                    required property var modelData
                                    label: modelData.label
                                    selected: ExplorerPrefs.sizeUnits === modelData.value
                                    onClicked: ExplorerPrefs.setString("sizeUnits",
                                                                       modelData.value)
                                }
                            }
                        }
                    }
                    }

                    Item { width: 1; height: 14 }

                    // ── 界面 ────────────────────────────────────────────────
                    Text {
                        height: 34
                        verticalAlignment: Text.AlignBottom
                        text: qsTr("界面")
                        color: Theme.inkSecondary
                        font.pixelSize: Theme.typeCaption
                        font.weight: Font.DemiBold
                    }

                    SettingsCard {
                    SettingsRow {
                        label: qsTr("动效方案")
                        description: qsTr("生动方案带弹簧过冲；标准方案平稳落入，不回弹。")
                        onReset: ExplorerPrefs.setString("motionScheme", "expressive")

                        Row {
                            spacing: 8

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
                        description: qsTr("开启后所有过渡改为瞬时切换。")
                        onReset: ExplorerPrefs.setBool("reduceMotion", false)

                        M3Switch {
                            checked: ExplorerPrefs.reduceMotion
                            onClicked: ExplorerPrefs.setBool("reduceMotion",
                                                             !ExplorerPrefs.reduceMotion)
                        }
                    }

                    SettingsRow {
                        label: qsTr("窗口材质")
                        description: qsTr("Mica 从壁纸取色，Mica Alt 色调更重、适合标签栏，Acrylic 实时模糊；仅作用于顶部标签栏。选择材质会开启背景效果，默认不透明。")
                        visible: root.showMaterialChoices
                        onReset: Appearance.chooseWindowMaterial("none")

                        Row {
                            spacing: 8

                            Repeater {
                                model: root.materialOptions
                                delegate: ChoiceChip {
                                    required property var modelData
                                    label: modelData.label
                                    selected: Appearance.windowMaterial === modelData.value
                                    onClicked: {
                                        Appearance.chooseWindowMaterial(modelData.value)
                                        // A material cannot composite while the
                                        // background effect is off; picking one
                                        // is the request to turn it on.
                                        if (modelData.value !== "none"
                                                && !Appearance.blurEnabled)
                                            Appearance.chooseBlur(true)
                                    }
                                }
                            }
                        }
                    }

                    SettingsRow {
                        label: qsTr("背景效果")
                        description: root.backgroundNote !== ""
                            ? root.backgroundNote : qsTr("关闭则使用实色，适合远程桌面环境。")
                        onReset: Appearance.chooseBlur(false)

                        M3Switch {
                            checked: Appearance.blurEnabled
                            onClicked: Appearance.chooseBlur(!Appearance.blurEnabled)
                        }
                    }

                    SettingsRow {
                        label: qsTr("浮层毛玻璃")
                        description: qsTr("菜单、对话框等浮层模糊背后内容；关闭改为不透明表面，适合性能较弱的设备。")
                        onReset: Appearance.chooseFrostedGlass(true)

                        M3Switch {
                            checked: Appearance.frostedGlass
                            onClicked: Appearance.chooseFrostedGlass(!Appearance.frostedGlass)
                        }
                    }

                    SettingsRow {
                        label: qsTr("启动")
                        description: qsTr("先显示纯色窗口，界面在它后面加载；下次启动生效。")
                        onReset: Appearance.chooseShellFirst(true)

                        M3Switch {
                            checked: Appearance.shellFirst
                            onClicked: Appearance.chooseShellFirst(!Appearance.shellFirst)
                        }
                    }

                    SettingsRow {
                        label: qsTr("主页小部件")
                        showSeparator: false
                        description: qsTr("关闭一项后，概览页对应的分组整段隐藏。")
                        onReset: ExplorerPrefs.setString("hiddenHomeSections", "")

                        Row {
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
                                    label: modelData.label
                                    selected: !root.homeSectionHidden(modelData.value)
                                    onClicked: root.toggleHomeSection(modelData.value)
                                }
                            }
                        }
                    }
                    }

                    Item { width: 1; height: 14 }

                    // ── 背景 ───────────────────────────────────────────────
                    Text {
                        height: 34
                        verticalAlignment: Text.AlignBottom
                        text: qsTr("背景")
                        color: Theme.inkSecondary
                        font.pixelSize: Theme.typeCaption
                        font.weight: Font.DemiBold
                    }

                    SettingsCard {
                    SettingsRow {
                        label: qsTr("背景图")
                        description: qsTr("图片铺在列表后面，列表用半透明画布盖住它。")
                        onReset: ExplorerPrefs.setString("backgroundImage", "")

                        Row {
                            spacing: 8

                            Item {
                                width: 220
                                height: Theme.controlMd

                                FieldFrame {
                                    anchors.fill: parent
                                }

                                TextInput {
                                    Accessible.role: Accessible.EditableText
                                    Accessible.name: qsTr("背景图片路径")
                                    anchors.fill: parent
                                    anchors.leftMargin: 8
                                    anchors.rightMargin: 8
                                    verticalAlignment: TextInput.AlignVCenter
                                    text: ExplorerPrefs.backgroundImage
                                    color: root.textColor
                                    selectionColor: root.accent
                                    selectedTextColor: Theme.inkOnAccent
                                    font.pixelSize: Theme.typeCaption
                                    selectByMouse: true
                                    clip: true
                                    onEditingFinished:
                                        ExplorerPrefs.setString("backgroundImage", text)
                                }
                            }

                            Rectangle {
                                width: 68
                                height: Theme.controlMd
                                radius: Theme.radiusSm
                                color: chooseMouse.containsMouse
                                    ? root.hoverFill : "transparent"
                                border.width: 1
                                border.color: Theme.outlineVariant

                                Text {
                                    anchors.centerIn: parent
                                    text: qsTr("选择…")
                                    color: root.accent
                                    font.pixelSize: Theme.typeCaption
                                    font.weight: Theme.weightStrong
                                }

                                MouseArea {
                                    id: chooseMouse
                                    Accessible.role: Accessible.Button
                                    Accessible.name: qsTr("选择背景图片")
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    onClicked: root.chooseBackgroundImage()
                                }
                            }

                            Rectangle {
                                width: 68
                                height: Theme.controlMd
                                radius: Theme.radiusSm
                                color: clearMouse.containsMouse
                                    ? root.hoverFill : "transparent"
                                border.width: 1
                                border.color: Theme.outlineVariant
                                enabled: ExplorerPrefs.backgroundImage !== ""
                                opacity: enabled ? 1 : 0.45

                                Text {
                                    anchors.centerIn: parent
                                    text: qsTr("清除")
                                    color: root.mutedColor
                                    font.pixelSize: Theme.typeCaption
                                }

                                MouseArea {
                                    id: clearMouse
                                    Accessible.role: Accessible.Button
                                    Accessible.name: qsTr("清除背景图片")
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    enabled: parent.enabled
                                    onClicked:
                                        ExplorerPrefs.setString("backgroundImage", "")
                                }
                            }
                        }
                    }

                    SettingsRow {
                        label: qsTr("遮罩")
                        showSeparator: false
                        description: qsTr("遮罩越高，背景图上的文字越清楚。")
                        onReset: ExplorerPrefs.setNumber("backgroundDim", 70)

                        Row {
                            spacing: 8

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

                    Item { width: 1; height: 14 }

                    // ── 字体 ───────────────────────────────────────────────
                    Text {
                        height: 34
                        verticalAlignment: Text.AlignBottom
                        text: qsTr("字体")
                        color: Theme.inkSecondary
                        font.pixelSize: Theme.typeCaption
                        font.weight: Font.DemiBold
                    }

                    SettingsCard {
                    Text {
                        width: Math.min(parent.width, 620)
                        text: qsTr("输入系统已安装的字体族名；留空使用内置字体。界面字体在重启后生效，等宽字体立即生效。")
                        color: root.faintColor
                        font.pixelSize: Theme.typeCaption
                        wrapMode: Text.WordWrap
                    }

                    Item { width: 1; height: 10 }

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

                        Item {
                            width: Math.min(420, parent.width - 108)
                            height: Theme.controlLg

                            FieldFrame {
                                id: uiFontFrame
                                anchors.fill: parent
                            }

                            TextInput {
                                id: uiFontInput
                                Accessible.role: Accessible.EditableText
                                Accessible.name: qsTr("界面字体")
                                anchors.fill: uiFontFrame
                                anchors.leftMargin: 10
                                anchors.rightMargin: 10
                                verticalAlignment: TextInput.AlignVCenter
                                color: root.textColor
                                selectionColor: root.accent
                                selectedTextColor: Theme.inkOnAccent
                                font.pixelSize: Theme.typeRow
                                selectByMouse: true
                                clip: true
                                onAccepted: root.saveFonts()
                            }
                        }
                    }

                    Item { width: 1; height: 4 }

                    Text {
                        leftPadding: 108
                        width: Math.min(parent.width, 528)
                        text: qsTr("留空使用内置 Google Sans Flex；中文回退到系统字体。")
                        color: root.faintColor
                        font.pixelSize: Theme.typeCaption
                        wrapMode: Text.WordWrap
                    }

                    Item { width: 1; height: 12 }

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

                        Item {
                            width: Math.min(420, parent.width - 108)
                            height: Theme.controlLg

                            FieldFrame {
                                id: monoFontFrame
                                anchors.fill: parent
                            }

                            TextInput {
                                id: monoFontInput
                                Accessible.role: Accessible.EditableText
                                Accessible.name: qsTr("等宽字体")
                                anchors.fill: monoFontFrame
                                anchors.leftMargin: 10
                                anchors.rightMargin: 10
                                verticalAlignment: TextInput.AlignVCenter
                                color: root.textColor
                                selectionColor: root.accent
                                selectedTextColor: Theme.inkOnAccent
                                font.pixelSize: Theme.typeRow
                                selectByMouse: true
                                clip: true
                                onAccepted: root.saveFonts()
                            }
                        }
                    }

                    Item { width: 1; height: 4 }

                    Text {
                        leftPadding: 108
                        width: Math.min(parent.width, 528)
                        text: qsTr("留空使用内置 Google Sans Code；终端、大小、速率与代码预览共用。")
                        color: root.faintColor
                        font.pixelSize: Theme.typeCaption
                        wrapMode: Text.WordWrap
                    }

                    Text {
                        width: Math.min(parent.width, 620)
                        visible: text !== ""
                        topPadding: 8
                        text: root.fontError
                        color: Theme.danger
                        font.pixelSize: Theme.typeCaption
                        wrapMode: Text.WordWrap
                    }

                    Item { width: 1; height: 10 }

                    Row {
                        spacing: 12

                        PrimaryButton {
                            label: qsTr("保存字体")
                            onClicked: root.saveFonts()
                        }

                        Text {
                            anchors.verticalCenter: parent.verticalCenter
                            text: root.fontStatus
                            color: Theme.success
                            font.pixelSize: Theme.typeCaption
                        }
                    }

                    }
                    Item { width: 1; height: 18 }

                    Rectangle {
                        width: parent.width
                        height: Theme.ruleWidth(Screen.devicePixelRatio)
                        color: root.hairline
                    }

                    Text {
                        y: 12
                        width: parent.width
                        text: qsTr("外观、语言、背景效果、启动方式与终端排版保存在 settings.toml；视图与交互偏好保存在 explorer-qt.ini。")
                        color: root.faintColor
                        font.pixelSize: Theme.typeCaption
                        wrapMode: Text.WordWrap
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
                anchors.fill: parent
                visible: root.page === "shortcuts"

                Text {
                    x: 24; y: 20
                    text: qsTr("快捷键")
                    color: root.textColor
                    font.pixelSize: Theme.typeHeading
                    font.weight: Font.Medium
                }
                Text {
                    x: 24; y: 50
                    width: content.width - 160
                    text: qsTr("点击右侧按键重新录制。按 Backspace 清除绑定，按 Esc 取消；重复的绑定不会被保存。")
                    color: root.mutedColor
                    font.pixelSize: Theme.typeCaption
                    wrapMode: Text.WordWrap
                }

                SmallButton {
                    x: content.width - 24 - width
                    y: 24
                    label: qsTr("全部恢复默认")
                    onClicked: {
                        root.shortcutError = ""
                        Workspace.resetShortcuts()
                    }
                }

                Text {
                    x: 24; y: 68
                    width: content.width - 48
                    visible: text !== ""
                    text: root.shortcutError
                    color: Theme.warning
                    font.pixelSize: Theme.typeCaption
                    wrapMode: Text.WordWrap
                }

                Rectangle {
                    x: 24
                    y: root.shortcutError !== "" ? 92 : 76
                    width: Math.min(880, content.width - 48)
                    height: content.height - y - 8
                    radius: Theme.radiusLg
                    color: Theme.raised
                    border.width: Theme.ruleWidth(Screen.devicePixelRatio)
                    border.color: root.hairline
                }

                ListView {
                    id: shortcutList
                    x: 40
                    y: root.shortcutError !== "" ? 92 : 76
                    width: Math.min(880, content.width - 48) - 32
                    height: content.height - y - 8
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
                                height: 34

                                /// The group is the header text; giving it an
                                /// explicit name keeps AT-SPI clean.
                                Text {
                                    anchors.left: parent.left
                                    anchors.bottom: parent.bottom
                                    anchors.bottomMargin: 8
                                    text: headerRow.modelData.title
                                    color: Theme.inkSecondary
                                    font.pixelSize: Theme.typeCaption
                                    font.weight: Font.DemiBold
                                    textFormat: Text.PlainText
                                    Accessible.role: Accessible.StaticText
                                    Accessible.name: text
                                }
                            }
                        }

                        DelegateChoice {
                            roleValue: false

                            Item {
                                id: shortcutRow

                                required property var modelData
                                width: shortcutList.width
                                height: 40

                                Rectangle {
                                    anchors.fill: parent
                                    radius: Theme.radiusSm
                                    color: rowMouse.containsMouse ? root.hoverFill : "transparent"

                                    Text {
                                        x: 0
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: shortcutRow.modelData.label
                                        color: root.textColor
                                        font.pixelSize: Theme.typeRow
                                        textFormat: Text.PlainText
                                    }
                                    Text {
                                        x: Math.min(190, parent.width * 0.35)
                                        width: parent.width - x - 180
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: shortcutRow.modelData.detail
                                        color: root.faintColor
                                        font.pixelSize: Theme.typeCaption
                                        textFormat: Text.PlainText
                                        elide: Text.ElideRight
                                    }

                                    Rectangle {
                                        id: bindingKey
                                        anchors.right: resetKey.left
                                        anchors.rightMargin: 8
                                        anchors.verticalCenter: parent.verticalCenter
                                        width: Math.min(156, bindingLabel.implicitWidth + 22)
                                        height: Theme.controlSm + 2
                                        radius: Theme.radiusSm
                                        color: keyMouse.containsMouse ? root.selectedFill : root.fieldColor
                                        border.width: 1
                                        border.color: keyMouse.containsMouse ? root.accent : root.hairline

                                        Text {
                                            id: bindingLabel
                                            anchors.centerIn: parent
                                            width: parent.width - 12
                                            horizontalAlignment: Text.AlignHCenter
                                            text: root.bindingText(root.bindingFor(shortcutRow.modelData.id))
                                            color: root.bindingFor(shortcutRow.modelData.id)
                                                ? root.textColor : root.faintColor
                                            font.pixelSize: Theme.typeCaption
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
                                            onClicked: root.beginCapture(shortcutRow.modelData.id,
                                                shortcutRow.modelData.label)
                                        }
                                    }

                                    Rectangle {
                                        id: resetKey
                                        anchors.right: parent.right
                                        anchors.rightMargin: 4
                                        anchors.verticalCenter: parent.verticalCenter
                                        width: 28
                                        height: Theme.controlSm
                                        radius: Theme.radiusSm
                                        color: resetMouse.containsMouse ? root.hoverFill : "transparent"

                                        /// A glyph-only button: the arrow is the
                                        /// picture, the name is the meaning.
                                        Accessible.role: Accessible.Button
                                        Accessible.name: qsTr("恢复默认快捷键")
                                        Accessible.onPressAction: {
                                            root.shortcutError = ""
                                            Workspace.resetShortcut(shortcutRow.modelData.id)
                                        }

                                        Glyph {
                                            anchors.centerIn: parent
                                            width: 14
                                            height: 14
                                            kind: "undo"
                                            tint: resetMouse.containsMouse
                                                ? root.textColor : root.faintColor
                                        }

                                        ToolTip {
                                            text: qsTr("恢复默认快捷键")
                                        }

                                        MouseArea {
                                            id: resetMouse
                                            anchors.fill: parent
                                            hoverEnabled: true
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
                                    onClicked: root.beginCapture(shortcutRow.modelData.id,
                                        shortcutRow.modelData.label)
                                }
                            }
                        }
                    }
                }

                /// The shortcut table is its own scroller under the page
                /// header; its bar is the shared capsule, not a thinner
                /// special case.
                ScrollBar {
                    target: shortcutList
                    x: shortcutList.x + shortcutList.width + 2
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
                contentHeight: actionsColumn.height + 48
                clip: true
                flickableDirection: Flickable.VerticalFlick
                boundsBehavior: Flickable.StopAtBounds

                Column {
                    id: actionsColumn
                    x: 24
                    y: 20
                    width: actionsPage.width - 48
                    spacing: 10

                    Text {
                        text: qsTr("动作")
                        color: root.textColor
                        font.pixelSize: Theme.typeHeading
                        font.weight: Font.Medium
                    }

                    Text {
                        width: parent.width
                        text: qsTr("动作把选中的文件或文件夹交给外部程序，参数逐个传递，不经过 shell。占位符：%f 首个选中项，%F 每一项（各成一个参数），%d 当前目录，%u 首个选中项的 file: 地址。参数每行一个。只列出程序在 PATH 上的动作。")
                        color: root.mutedColor
                        font.pixelSize: Theme.typeCaption
                        wrapMode: Text.WordWrap
                    }

                    Repeater {
                        model: root.actionDefinitions

                        delegate: Column {
                            id: actionRow
                            required property var modelData
                            required property int index

                            width: actionsColumn.width
                            spacing: 6

                            property string editName: modelData.name
                            property string editCommand: modelData.command
                            property string editArgs: modelData.args
                            property string editSelection: modelData.selection
                            property string editExtensions: modelData.extensions !== undefined ? modelData.extensions : ""
                            property string editCategories: modelData.categories !== undefined ? modelData.categories : ""
                            property string editPlacement: modelData.placement !== undefined && modelData.placement !== "" ? modelData.placement : "submenu"
                            property bool editTerminal: modelData.terminal === true

                            Rectangle {
                                width: parent.width
                                height: Theme.ruleWidth(Screen.devicePixelRatio)
                                color: root.hairline
                            }

                            Row {
                                spacing: 8

                                FieldFrame {
                                    width: 160
                                    height: Theme.controlMd
                                }
                                TextInput {
                                    Accessible.role: Accessible.EditableText
                                    Accessible.name: qsTr("动作名称")
                                    anchors.verticalCenter: parent.verticalCenter
                                    width: 152
                                    height: Theme.controlMd
                                    Synchronizer on text {
                                        sourceObject: actionRow
                                        sourceProperty: "editName"
                                    }
                                    verticalAlignment: TextInput.AlignVCenter
                                    color: root.textColor
                                    selectionColor: root.accent
                                    selectedTextColor: Theme.inkOnAccent
                                    font.pixelSize: Theme.typeCaption
                                    selectByMouse: true
                                    clip: true
                                }

                                FieldFrame {
                                    width: 180
                                    height: Theme.controlMd
                                }
                                TextInput {
                                    Accessible.role: Accessible.EditableText
                                    Accessible.name: qsTr("动作命令")
                                    anchors.verticalCenter: parent.verticalCenter
                                    width: 172
                                    height: Theme.controlMd
                                    Synchronizer on text {
                                        sourceObject: actionRow
                                        sourceProperty: "editCommand"
                                    }
                                    verticalAlignment: TextInput.AlignVCenter
                                    color: root.textColor
                                    selectionColor: root.accent
                                    selectedTextColor: Theme.inkOnAccent
                                    font.pixelSize: Theme.typeCaption
                                    font.family: Theme.monoFamily
                                    selectByMouse: true
                                    clip: true
                                }
                            }

                            Row {
                                spacing: 6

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

                            FieldFrame {
                                width: parent.width
                                height: 46

                                TextInput {
                                    Accessible.role: Accessible.EditableText
                                    Accessible.name: qsTr("动作参数")
                                    anchors.fill: parent
                                    anchors.leftMargin: 8
                                    anchors.rightMargin: 8
                                    anchors.topMargin: 6
                                    anchors.bottomMargin: 6
                                    Synchronizer on text {
                                        sourceObject: actionRow
                                        sourceProperty: "editArgs"
                                    }
                                    color: root.textColor
                                    selectionColor: root.accent
                                    selectedTextColor: Theme.inkOnAccent
                                    font.pixelSize: Theme.typeCaption
                                    font.family: Theme.monoFamily
                                    selectByMouse: true
                                    clip: true
                                    wrapMode: TextInput.WrapAnywhere
                                }
                            }

                            Row {
                                width: parent.width
                                spacing: 8

                                FieldFrame {
                                    width: Math.max(120, (parent.width - 8) / 2)
                                    height: Theme.controlMd

                                    Text {
                                        anchors.fill: parent
                                        anchors.leftMargin: 8
                                        anchors.rightMargin: 8
                                        verticalAlignment: Text.AlignVCenter
                                        text: qsTr("扩展名（如 jpg,png）")
                                        color: root.faintColor
                                        font.pixelSize: Theme.typeCaption
                                        elide: Text.ElideRight
                                        visible: actionExtInput.displayText === ""
                                    }

                                    TextInput {
                                        id: actionExtInput
                                        Accessible.role: Accessible.EditableText
                                        Accessible.name: qsTr("动作扩展名")
                                        anchors.fill: parent
                                        anchors.leftMargin: 8
                                        anchors.rightMargin: 8
                                        Synchronizer on text {
                                            sourceObject: actionRow
                                            sourceProperty: "editExtensions"
                                        }
                                        verticalAlignment: TextInput.AlignVCenter
                                        color: root.textColor
                                        selectionColor: root.accent
                                        selectedTextColor: Theme.inkOnAccent
                                        font.pixelSize: Theme.typeCaption
                                        font.family: Theme.monoFamily
                                        selectByMouse: true
                                        clip: true
                                    }
                                }

                                FieldFrame {
                                    width: Math.max(120, (parent.width - 8) / 2)
                                    height: Theme.controlMd

                                    Text {
                                        anchors.fill: parent
                                        anchors.leftMargin: 8
                                        anchors.rightMargin: 8
                                        verticalAlignment: Text.AlignVCenter
                                        text: qsTr("类别（如 image,archive）")
                                        color: root.faintColor
                                        font.pixelSize: Theme.typeCaption
                                        elide: Text.ElideRight
                                        visible: actionCatInput.displayText === ""
                                    }

                                    TextInput {
                                        id: actionCatInput
                                        Accessible.role: Accessible.EditableText
                                        Accessible.name: qsTr("动作类别")
                                        anchors.fill: parent
                                        anchors.leftMargin: 8
                                        anchors.rightMargin: 8
                                        Synchronizer on text {
                                            sourceObject: actionRow
                                            sourceProperty: "editCategories"
                                        }
                                        verticalAlignment: TextInput.AlignVCenter
                                        color: root.textColor
                                        selectionColor: root.accent
                                        selectedTextColor: Theme.inkOnAccent
                                        font.pixelSize: Theme.typeCaption
                                        font.family: Theme.monoFamily
                                        selectByMouse: true
                                        clip: true
                                    }
                                }
                            }

                            Flow {
                                width: parent.width
                                spacing: 6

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

                                ChoiceChip {
                                    label: qsTr("终端运行")
                                    selected: actionRow.editTerminal
                                    onClicked: actionRow.editTerminal = !actionRow.editTerminal
                                }
                            }

                            Row {
                                spacing: 10

                                Text {
                                    id: saveAction
                                    text: qsTr("保存")
                                    color: saveActionMouse.containsMouse
                                        ? root.accent : root.textColor
                                    font.pixelSize: Theme.typeCaption

                                    MouseArea {
                                        id: saveActionMouse
                                        Accessible.role: Accessible.Button
                                        Accessible.name: qsTr("保存动作")
                                        anchors.fill: parent
                                        anchors.margins: -4
                                        hoverEnabled: true
                                        onClicked: {
                                            Workspace.saveCustomAction(actionRow.modelData.id,
                                                actionRow.editName, actionRow.editCommand,
                                                actionRow.editArgs, actionRow.editSelection,
                                                actionRow.editExtensions, actionRow.editCategories,
                                                actionRow.editPlacement, actionRow.editTerminal)
                                            root.refreshActions()
                                        }
                                    }
                                }

                                Text {
                                    text: qsTr("删除")
                                    color: deleteActionMouse.containsMouse
                                        ? Theme.danger : root.faintColor
                                    font.pixelSize: Theme.typeCaption

                                    MouseArea {
                                        id: deleteActionMouse
                                        Accessible.role: Accessible.Button
                                        Accessible.name: qsTr("删除动作")
                                        anchors.fill: parent
                                        anchors.margins: -4
                                        hoverEnabled: true
                                        onClicked: {
                                            Workspace.removeCustomAction(actionRow.modelData.id)
                                            root.refreshActions()
                                        }
                                    }
                                }
                            }
                        }
                    }

                    Rectangle {
                        width: parent.width
                        height: Theme.ruleWidth(Screen.devicePixelRatio)
                        color: root.hairline
                    }

                    Text {
                        text: qsTr("新增动作")
                        color: root.textColor
                        font.pixelSize: Theme.typeCaption
                        font.weight: Font.Medium
                    }

                    SettingsCard {
                        contentSpacing: 10

                    Flow {
                        width: parent.width
                        spacing: 6

                        Repeater {
                            model: [
                                {
                                    label: qsTr("预设：VS Code 打开目录"),
                                    name: "VS Code 打开",
                                    command: "code",
                                    args: "%d",
                                    selection: "directory",
                                    placement: "top",
                                    terminal: false
                                },
                                {
                                    label: qsTr("预设：用文本编辑器打开文件"),
                                    name: "用 Code 编辑",
                                    command: "code",
                                    args: "%f",
                                    selection: "file",
                                    placement: "submenu",
                                    terminal: false
                                },
                                {
                                    label: qsTr("预设：Git 状态检查"),
                                    name: "查看 Git 状态",
                                    command: "git",
                                    args: "-C\n%d\nstatus",
                                    selection: "any",
                                    placement: "submenu",
                                    terminal: true
                                }
                            ]

                            delegate: SecondaryButton {
                                required property var modelData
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

                    Text {
                        text: qsTr("名称 · 程序 · 参数（每行一个）")
                        color: root.faintColor
                        font.pixelSize: Theme.typeCaption
                    }

                    Row {
                        spacing: 8

                        FieldFrame {
                            width: 160
                            height: Theme.controlMd
                        }
                        TextInput {
                            Accessible.role: Accessible.EditableText
                            Accessible.name: qsTr("新动作名称")
                            anchors.verticalCenter: parent.verticalCenter
                            width: 152
                            height: Theme.controlMd
                            Synchronizer on text {
                                sourceObject: root
                                sourceProperty: "newActionName"
                            }
                            verticalAlignment: TextInput.AlignVCenter
                            color: root.textColor
                            selectionColor: root.accent
                            selectedTextColor: Theme.inkOnAccent
                            font.pixelSize: Theme.typeCaption
                            selectByMouse: true
                            clip: true
                        }

                        FieldFrame {
                            width: 180
                            height: Theme.controlMd
                        }
                        TextInput {
                            Accessible.role: Accessible.EditableText
                            Accessible.name: qsTr("新动作命令")
                            anchors.verticalCenter: parent.verticalCenter
                            width: 172
                            height: Theme.controlMd
                            Synchronizer on text {
                                sourceObject: root
                                sourceProperty: "newActionCommand"
                            }
                            verticalAlignment: TextInput.AlignVCenter
                            color: root.textColor
                            selectionColor: root.accent
                            selectedTextColor: Theme.inkOnAccent
                            font.pixelSize: Theme.typeCaption
                            font.family: Theme.monoFamily
                            selectByMouse: true
                            clip: true
                        }
                    }

                    Row {
                        spacing: 6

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

                    FieldFrame {
                        width: parent.width
                        height: 46

                        TextInput {
                            Accessible.role: Accessible.EditableText
                            Accessible.name: qsTr("新动作参数")
                            anchors.fill: parent
                            anchors.leftMargin: 8
                            anchors.rightMargin: 8
                            anchors.topMargin: 6
                            anchors.bottomMargin: 6
                            Synchronizer on text {
                                sourceObject: root
                                sourceProperty: "newActionArgs"
                            }
                            color: root.textColor
                            selectionColor: root.accent
                            selectedTextColor: Theme.inkOnAccent
                            font.pixelSize: Theme.typeCaption
                            font.family: Theme.monoFamily
                            selectByMouse: true
                            clip: true
                            wrapMode: TextInput.WrapAnywhere
                        }
                    }

                    Row {
                        width: parent.width
                        spacing: 8

                        FieldFrame {
                            width: Math.max(120, (parent.width - 8) / 2)
                            height: Theme.controlMd

                            Text {
                                anchors.fill: parent
                                anchors.leftMargin: 8
                                anchors.rightMargin: 8
                                verticalAlignment: Text.AlignVCenter
                                text: qsTr("扩展名（如 jpg,png）")
                                color: root.faintColor
                                font.pixelSize: Theme.typeCaption
                                elide: Text.ElideRight
                                visible: newActionExtInput.displayText === ""
                            }

                            TextInput {
                                id: newActionExtInput
                                Accessible.role: Accessible.EditableText
                                Accessible.name: qsTr("新动作扩展名")
                                anchors.fill: parent
                                anchors.leftMargin: 8
                                anchors.rightMargin: 8
                                Synchronizer on text {
                                    sourceObject: root
                                    sourceProperty: "newActionExtensions"
                                }
                                verticalAlignment: TextInput.AlignVCenter
                                color: root.textColor
                                selectionColor: root.accent
                                selectedTextColor: Theme.inkOnAccent
                                font.pixelSize: Theme.typeCaption
                                font.family: Theme.monoFamily
                                selectByMouse: true
                                clip: true
                            }
                        }

                        FieldFrame {
                            width: Math.max(120, (parent.width - 8) / 2)
                            height: Theme.controlMd

                            Text {
                                anchors.fill: parent
                                anchors.leftMargin: 8
                                anchors.rightMargin: 8
                                verticalAlignment: Text.AlignVCenter
                                text: qsTr("类别（如 image,archive）")
                                color: root.faintColor
                                font.pixelSize: Theme.typeCaption
                                elide: Text.ElideRight
                                visible: newActionCatInput.displayText === ""
                            }

                            TextInput {
                                id: newActionCatInput
                                Accessible.role: Accessible.EditableText
                                Accessible.name: qsTr("新动作类别")
                                anchors.fill: parent
                                anchors.leftMargin: 8
                                anchors.rightMargin: 8
                                Synchronizer on text {
                                    sourceObject: root
                                    sourceProperty: "newActionCategories"
                                }
                                verticalAlignment: TextInput.AlignVCenter
                                color: root.textColor
                                selectionColor: root.accent
                                selectedTextColor: Theme.inkOnAccent
                                font.pixelSize: Theme.typeCaption
                                font.family: Theme.monoFamily
                                selectByMouse: true
                                clip: true
                            }
                        }
                    }

                    Flow {
                        width: parent.width
                        spacing: 6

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

                        ChoiceChip {
                            label: qsTr("终端运行")
                            selected: root.newActionTerminal
                            onClicked: root.newActionTerminal = !root.newActionTerminal
                        }
                    }

                    Row {
                        spacing: 10

                        Text {
                            text: qsTr("添加")
                            color: addActionMouse.containsMouse
                                ? root.accent : root.textColor
                            font.pixelSize: Theme.typeCaption

                            MouseArea {
                                id: addActionMouse
                                Accessible.role: Accessible.Button
                                Accessible.name: qsTr("添加动作")
                                anchors.fill: parent
                                anchors.margins: -4
                                hoverEnabled: true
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
                        }

                        Text {
                            text: qsTr("恢复内置动作")
                            color: resetActionsMouse.containsMouse
                                ? root.accent : root.faintColor
                            font.pixelSize: Theme.typeCaption

                            MouseArea {
                                id: resetActionsMouse
                                Accessible.role: Accessible.Button
                                Accessible.name: qsTr("恢复内置动作")
                                anchors.fill: parent
                                anchors.margins: -4
                                hoverEnabled: true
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
            Item {
                anchors.fill: parent
                visible: root.page === "terminal"

                Text {
                    x: 24; y: 20
                    text: qsTr("终端")
                    color: root.textColor
                    font.pixelSize: Theme.typeHeading
                    font.weight: Font.Medium
                }
                Text {
                    x: 24; y: 52
                    width: Math.min(content.width - 48, 620)
                    text: qsTr("终端配置保存在 settings.toml 中，修改字号、行高与选中即复制会立即生效。")
                    color: root.mutedColor
                    font.pixelSize: Theme.typeCaption
                    wrapMode: Text.WordWrap
                }

                Rectangle {
                    x: 8
                    y: 74
                    width: Math.min(content.width - 16, 896)
                    height: 348
                    radius: Theme.radiusLg
                    color: Theme.raised
                    border.width: Theme.ruleWidth(Screen.devicePixelRatio)
                    border.color: root.hairline
                }

                Text {
                    x: 24; y: 90
                    text: qsTr("字号")
                    color: root.textColor
                    font.pixelSize: Theme.typeRow
                }
                FieldFrame {
                    id: sizeFrame
                    x: 130; y: 84
                    width: 90; height: Theme.controlLg
                }
                TextInput {
                    id: sizeInput
                    anchors.fill: sizeFrame
                    anchors.leftMargin: 10
                    anchors.rightMargin: 10
                    verticalAlignment: TextInput.AlignVCenter
                    inputMethodHints: Qt.ImhDigitsOnly
                    color: root.textColor
                    selectionColor: root.accent
                    selectedTextColor: Theme.inkOnAccent
                    font.pixelSize: Theme.typeRow
                    selectByMouse: true
                    clip: true
                    onAccepted: root.saveTerminal()
                }
                Text {
                    x: 234
                    anchors.verticalCenter: sizeFrame.verticalCenter
                    text: qsTr("8 – 24")
                    color: root.faintColor
                    font.pixelSize: Theme.typeCaption
                }

                Text {
                    x: 24; y: 138
                    text: qsTr("行高")
                    color: root.textColor
                    font.pixelSize: Theme.typeRow
                }
                FieldFrame {
                    id: heightFrame
                    x: 130; y: 132
                    width: 90; height: Theme.controlLg
                }
                TextInput {
                    id: heightInput
                    anchors.fill: heightFrame
                    anchors.leftMargin: 10
                    anchors.rightMargin: 10
                    verticalAlignment: TextInput.AlignVCenter
                    color: root.textColor
                    selectionColor: root.accent
                    selectedTextColor: Theme.inkOnAccent
                    font.pixelSize: Theme.typeRow
                    selectByMouse: true
                    clip: true
                    onAccepted: root.saveTerminal()
                }
                Text {
                    x: 234
                    anchors.verticalCenter: heightFrame.verticalCenter
                    text: qsTr("0.80 – 3.00")
                    color: root.faintColor
                    font.pixelSize: Theme.typeCaption
                }

                Text {
                    x: 24; y: 186
                    text: qsTr("字体")
                    color: root.textColor
                    font.pixelSize: Theme.typeRow
                }
                FieldFrame {
                    id: familyFrame
                    x: 130; y: 180
                    width: Math.min(420, content.width - 178)
                    height: Theme.controlLg
                }
                TextInput {
                    id: familyInput
                    anchors.fill: familyFrame
                    anchors.leftMargin: 10
                    anchors.rightMargin: 10
                    verticalAlignment: TextInput.AlignVCenter
                    color: root.textColor
                    selectionColor: root.accent
                    selectedTextColor: Theme.inkOnAccent
                    font.pixelSize: Theme.typeRow
                    selectByMouse: true
                    clip: true
                    onAccepted: root.saveTerminal()
                }
                Text {
                    x: 130; y: 216
                    width: Math.min(420, content.width - 178)
                    text: qsTr("终端字体覆盖；留空使用「外观与字体」页的全局等宽字体")
                    color: root.faintColor
                    font.pixelSize: Theme.typeCaption
                    elide: Text.ElideRight
                }

                Text {
                    x: 24; y: 250
                    text: qsTr("Shell")
                    color: root.textColor
                    font.pixelSize: Theme.typeRow
                }
                FieldFrame {
                    id: shellFrame
                    x: 130; y: 244
                    width: Math.max(120, Math.min(300, content.width - 300))
                    height: Theme.controlLg
                }
                TextInput {
                    id: shellInput
                    anchors.fill: shellFrame
                    anchors.leftMargin: 10
                    anchors.rightMargin: 10
                    verticalAlignment: TextInput.AlignVCenter
                    color: root.textColor
                    selectionColor: root.accent
                    selectedTextColor: Theme.inkOnAccent
                    font.pixelSize: Theme.typeRow
                    selectByMouse: true
                    clip: true
                    onAccepted: root.saveTerminal()
                    /// A hand-typed command is the custom path; picking a
                    /// profile from the menu is the other one.
                    onTextEdited: ExplorerPrefs.setString("terminalProfile", "")
                }
                SecondaryButton {
                    id: shellPickerButton
                    x: shellFrame.x + shellFrame.width + 8
                    anchors.verticalCenter: shellFrame.verticalCenter
                    label: qsTr("已安装的 Shell…")
                    onClicked: root.openShellMenu(shellPickerButton)
                }
                Text {
                    x: 130; y: 280
                    width: Math.min(560, content.width - 178)
                    text: qsTr("留空自动选择（Windows: PowerShell 7 / Windows PowerShell / cmd）；从菜单选中的 Shell 优先")
                    color: root.faintColor
                    font.pixelSize: Theme.typeCaption
                    wrapMode: Text.WordWrap
                }

                Text {
                    x: 24; y: 324
                    text: qsTr("Shell 集成")
                    color: root.textColor
                    font.pixelSize: Theme.typeRow
                }
                Row {
                    x: 130; y: 316
                    spacing: 8

                    SecondaryButton {
                        label: qsTr("安装到 PowerShell $PROFILE")
                        visible: Qt.platform.os === "windows"
                        onClicked: root.installShellIntegration()
                    }
                    Text {
                        anchors.verticalCenter: parent.verticalCenter
                        width: Math.min(360, content.width - 380)
                        text: qsTr("写入前备份，可重复执行")
                        color: root.faintColor
                        font.pixelSize: Theme.typeCaption
                        elide: Text.ElideRight
                    }
                }

                Text {
                    x: 24; y: 366
                    text: qsTr("选中即复制")
                    color: root.textColor
                    font.pixelSize: Theme.typeRow
                }

                Row {
                    x: 130; y: 357
                    spacing: 8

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

                Text {
                    x: 24; y: 402
                    text: qsTr("字号与行高立即应用；Shell 在下次启动终端时生效。")
                    color: root.faintColor
                    font.pixelSize: Theme.typeCaption
                }

                Text {
                    id: terminalErrorText
                    x: 24; y: 432
                    width: Math.min(content.width - 48, 620)
                    visible: text !== ""
                    text: root.terminalError
                    color: Theme.danger
                    font.pixelSize: Theme.typeCaption
                    wrapMode: Text.WordWrap
                }

                Row {
                    x: 24
                    y: 460
                    spacing: 12

                    PrimaryButton {
                        label: qsTr("保存终端设置")
                        onClicked: root.saveTerminal()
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

            // ------------------------------------------------------------ tags
            // Definitions only: which files carry a tag is edited in the
            // listing, and the storage boundary (a stream on NTFS/APFS/ext4,
            // an index elsewhere) is stated once, here, rather than in every
            // row that writes a tag.
            Item {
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

                Text {
                    x: 24; y: 20
                    text: qsTr("标签")
                    color: root.textColor
                    font.pixelSize: Theme.typeHeading
                    font.weight: Font.Medium
                }
                Text {
                    x: 24; y: 52
                    width: Math.min(content.width - 48, 620)
                    text: qsTr("标签会写进文件本身（NTFS 数据流、xattr）；网络位置、压缩包以及不支持的文件系统改为保存在 dae 的索引里，不会随文件移动。")
                    color: root.mutedColor
                    font.pixelSize: Theme.typeCaption
                    wrapMode: Text.WordWrap
                    lineHeight: Theme.leadingBody
                }

                Row {
                    x: 24; y: 108
                    height: Theme.controlLg
                    spacing: 10

                    Rectangle {
                        width: 180
                        height: parent.height
                        radius: Theme.radiusSm
                        color: Theme.field
                        border.width: 1
                        border.color: draftName.activeFocus ? Theme.accent : Theme.line

                        TextInput {
                            id: draftName
                            anchors.fill: parent
                            anchors.leftMargin: 10
                            anchors.rightMargin: 10
                            verticalAlignment: TextInput.AlignVCenter
                            color: Theme.ink
                            font.pixelSize: Theme.typeBody
                            selectByMouse: true
                            activeFocusOnTab: true
                            Accessible.name: qsTr("新标签名称")
                            onAccepted: root.createTag(draftName.text,
                                Theme.tagPaletteLight[root.draftTagIndex])
                        }
                    }

                    Row {
                        height: parent.height
                        spacing: 3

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

                Text {
                    x: 24; y: 148
                    width: Math.min(content.width - 48, 620)
                    visible: root.tagError !== ""
                    text: root.tagError
                    color: Theme.danger
                    font.pixelSize: Theme.typeCaption
                    wrapMode: Text.Wrap
                }

                /// The list is empty until the first tag exists; a bare blank
                /// column reads as a failed load rather than as a fresh store.
                Text {
                    x: 24; y: 152
                    width: Math.min(content.width - 48, 480)
                    visible: parent.tags.length === 0 && root.tagError === ""
                    text: qsTr("还没有标签。输入名称、挑一个颜色，然后点「添加」——之后就能在文件列表和检查器里给文件打标签。")
                    color: root.faintColor
                    font.pixelSize: Theme.typeCaption
                    wrapMode: Text.WordWrap
                    lineHeight: Theme.leadingBody
                }

                Rectangle {
                    x: 24; y: 172
                    width: Math.min(880, content.width - 48)
                    height: content.height - 256
                    radius: Theme.radiusLg
                    color: Theme.raised
                    border.width: Theme.ruleWidth(Screen.devicePixelRatio)
                    border.color: root.hairline
                }

                ListView {
                    x: 40; y: 172
                    width: Math.min(880, content.width - 48) - 32
                    height: content.height - 256
                    clip: true
                    reuseItems: true
                    cacheBuffer: 320
                    model: parent.tags
                    spacing: 2

                    delegate: Rectangle {
                        id: tagRow
                        required property var modelData

                        width: ListView.view.width
                        height: Theme.controlLg
                        radius: Theme.radiusSm
                        color: "transparent"

                        ListView.onPooled: {
                            if (nameInput.activeFocus)
                                nameInput.focus = false
                        }
                        ListView.onReused: nameInput.text = tagRow.modelData.name

                        Rectangle {
                            x: 0
                            width: 8
                            height: 8
                            radius: 4
                            anchors.verticalCenter: parent.verticalCenter
                            color: Theme.tagColorFor(tagRow.modelData.color)
                        }

                        Rectangle {
                            id: nameField
                            x: 20
                            width: 200
                            height: Theme.controlMd
                            anchors.verticalCenter: parent.verticalCenter
                            radius: Theme.radiusSm
                            color: Theme.field
                            border.width: nameInput.activeFocus ? 2 : 1
                            border.color: nameInput.activeFocus ? Theme.accent : Theme.outlineVariant

                            TextInput {
                                id: nameInput
                                Accessible.role: Accessible.EditableText
                                Accessible.name: qsTr("标签名称")
                                anchors.fill: parent
                                anchors.leftMargin: 8
                                anchors.rightMargin: 8
                                verticalAlignment: TextInput.AlignVCenter
                                color: Theme.ink
                                font.pixelSize: Theme.typeBody
                                selectByMouse: true
                                activeFocusOnTab: true
                                Component.onCompleted: text = tagRow.modelData.name
                            }
                        }

                        Row {
                            x: nameField.x + nameField.width + 8
                            height: parent.height
                            anchors.verticalCenter: parent.verticalCenter
                            spacing: 3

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

                        Text {
                            x: nameField.x + nameField.width + 8 + 8 * 14 + 7 * 3 + 12
                            anchors.verticalCenter: parent.verticalCenter
                            text: qsTr("%1 项").arg(tagRow.modelData.count)
                            color: Theme.inkTertiary
                            font.pixelSize: Theme.typeCaption
                        }

                        Row {
                            anchors.right: parent.right
                            anchors.verticalCenter: parent.verticalCenter
                            spacing: 14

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

                Text {
                    x: 24
                    y: content.height - 82
                    width: content.width - 48
                    height: 34
                    visible: root.tagTaskStatus !== ""
                    text: root.tagTaskStatus
                    color: root.tagTaskFailed ? Theme.danger : root.mutedColor
                    font.pixelSize: Theme.typeCaption
                    wrapMode: Text.Wrap
                    maximumLineCount: 2
                    elide: Text.ElideRight
                }

                Row {
                    x: 24
                    y: content.height - 42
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

            // ------------------------------------------------------------ logs
            Item {
                anchors.fill: parent
                visible: root.page === "logs"

                Text {
                    x: 24; y: 20
                    text: qsTr("日志")
                    color: root.textColor
                    font.pixelSize: Theme.typeHeading
                    font.weight: Font.Medium
                }
                Text {
                    x: 24; y: 52
                    width: Math.min(content.width - 48, 620)
                    text: qsTr("运行日志保存在以下本地目录，便于排查启动或操作异常。日志可能包含文件路径，分享前请先检查内容。")
                    color: root.mutedColor
                    font.pixelSize: Theme.typeCaption
                    wrapMode: Text.WordWrap
                    lineHeight: Theme.leadingBody
                }

                Rectangle {
                    x: 8
                    y: 84
                    width: Math.min(content.width - 16, 896)
                    height: 278
                    radius: Theme.radiusLg
                    color: Theme.raised
                    border.width: Theme.ruleWidth(Screen.devicePixelRatio)
                    border.color: root.hairline
                }

                Text {
                    x: 24; y: 96
                    text: qsTr("日志目录")
                    color: root.textColor
                    font.pixelSize: Theme.typeRow
                    font.weight: Font.Medium
                }

                Rectangle {
                    x: 24; y: 120
                    width: Math.min(560, content.width - 48)
                    height: Theme.controlLg
                    radius: Theme.radiusSm
                    color: root.fieldColor
                    border.width: 1
                    border.color: Theme.outlineVariant

                    Text {
                        anchors.fill: parent
                        anchors.leftMargin: 10
                        anchors.rightMargin: 10
                        verticalAlignment: Text.AlignVCenter
                        text: Workspace.logDirectory
                        color: root.textColor
                        font.pixelSize: Theme.typeRow
                        font.family: Theme.monoFamily
                        elide: Text.ElideMiddle
                    }
                }

                Row {
                    x: 24; y: 166
                    spacing: 8

                    PrimaryButton {
                        label: qsTr("打开日志目录")
                        onClicked: Workspace.openLogDirectory()
                    }
                }

                Text {
                    x: 24; y: 202
                    width: content.width - 48
                    text: qsTr("日志页只负责定位文件，不会上传或汇总任何内容。")
                    color: root.faintColor
                    font.pixelSize: Theme.typeCaption
                    wrapMode: Text.WordWrap
                }

                Text {
                    x: 24; y: 244
                    text: qsTr("崩溃转储")
                    color: root.textColor
                    font.pixelSize: Theme.typeRow
                    font.weight: Font.Medium
                }

                Rectangle {
                    x: 24; y: 268
                    width: Math.min(560, content.width - 48)
                    height: Theme.controlLg
                    radius: Theme.radiusSm
                    color: root.fieldColor
                    border.width: 1
                    border.color: Theme.outlineVariant

                    Text {
                        anchors.fill: parent
                        anchors.leftMargin: 10
                        anchors.rightMargin: 10
                        verticalAlignment: Text.AlignVCenter
                        text: Workspace.crashDumpDirectory
                        color: root.textColor
                        font.pixelSize: Theme.typeRow
                        font.family: Theme.monoFamily
                        elide: Text.ElideMiddle
                    }
                }

                Row {
                    x: 24; y: 314
                    spacing: 8

                    PrimaryButton {
                        label: qsTr("打开崩溃转储目录")
                        onClicked: Workspace.openCrashDumpDirectory()
                    }
                }

                Text {
                    x: 24; y: 350
                    width: content.width - 48
                    text: qsTr("程序异常退出或发生未处理的异常时会在这里留下 .dmp 文件；反馈问题时请连同最近的 dae.log 一起附上。")
                    color: root.faintColor
                    font.pixelSize: Theme.typeCaption
                    wrapMode: Text.WordWrap
                }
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

        // ------------------------------------------------------------ capture
        ModalOverlay {
            id: captureOverlay
            anchors.fill: parent
            active: root.captureId !== ""
            dark: root.dark
            accessibleTitle: qsTr("设置快捷键")
            panelWidth: Math.min(420, root.width - 64)
            panelHeight: 164
            radius: Theme.radiusXl
            closeOnScrim: false
            interceptKeys: false

            FocusScope {
                id: captureLayer
                anchors.fill: parent
                focus: true

                Keys.onPressed: function (event) {
                    root.handleCaptureKey(event)
                }

                Text {
                    x: 22; y: 20
                    width: parent.width - 44
                    text: qsTr("为“%1”录制快捷键").arg(root.captureLabel)
                    color: root.textColor
                    font.pixelSize: Theme.typeBody
                    font.weight: Font.Medium
                    elide: Text.ElideRight
                }

                Rectangle {
                    x: 22; y: 54
                    width: parent.width - 44
                    height: 46
                    radius: Theme.radiusSm
                    color: root.fieldColor
                    border.width: 2
                    border.color: root.accent

                    Text {
                        anchors.centerIn: parent
                        text: qsTr("按下新的组合键…")
                        color: root.mutedColor
                        font.pixelSize: Theme.typeCaption
                    }
                }

                Text {
                    x: 22; y: 114
                    width: parent.width - 44
                    text: qsTr("Backspace 清除绑定 · Esc 取消")
                    color: root.faintColor
                    font.pixelSize: Theme.typeCaption
                }
            }
        }
    }

    // ------------------------------------------------------------ components
    component NavItem: Rectangle {
        id: nav
        property string label: ""
        property string value: ""
        property string glyph: ""

        width: parent.width
        height: 40
        radius: 20
        color: root.page === nav.value
            ? root.selectedFill
            : (navMouse.containsMouse ? root.hoverFill : "transparent")

        Behavior on color {
            enabled: Theme.motion
            ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
        }

        /// The settings pages are a tab list: the label is the name and the
        /// current page is the selection.
        Accessible.role: Accessible.PageTab
        Accessible.name: nav.label
        Accessible.selectable: true
        Accessible.selected: root.page === nav.value
        Accessible.onPressAction: root.goToPage(nav.value)

        Glyph {
            x: 16
            anchors.verticalCenter: parent.verticalCenter
            width: 18
            height: 18
            kind: nav.glyph
            tint: root.page === nav.value ? Theme.selectionInk : root.mutedColor
        }

        Text {
            anchors.left: parent.left
            anchors.leftMargin: 44
            anchors.verticalCenter: parent.verticalCenter
            text: nav.label
            color: root.page === nav.value ? Theme.selectionInk : root.mutedColor
            font.pixelSize: Theme.typeBody
            font.weight: root.page === nav.value
                ? Theme.weightEmphasis : Font.Normal
            elide: Text.ElideRight
        }

        MouseArea {
            id: navMouse
            anchors.fill: parent
            hoverEnabled: true
            cursorShape: Qt.PointingHandCursor
            onClicked: root.goToPage(nav.value)
        }
    }

    component ChoiceChip: Rectangle {
        id: chip
        property string label: ""
        property bool selected: false
        property color swatch: "transparent"
        signal clicked()

        // 24px for the swatch and 16px right padding, plus 2px of slack so the
        // last glyph never lands under the elide threshold.
        width: chipText.implicitWidth + (chip.swatch.a > 0 ? 45 : 32)
        height: Theme.controlLg
        radius: Theme.radiusSm
        color: chip.selected
            ? Theme.selection
            : (chipMouse.containsMouse ? root.hoverFill : "transparent")
        border.width: chip.selected ? 0 : 1
        border.color: Theme.outlineVariant

        /// A chip is one choice in a mutually exclusive set, which is a radio
        /// button however it is drawn.
        Accessible.role: Accessible.RadioButton
        Accessible.name: chip.label
        Accessible.checkable: true
        Accessible.checked: chip.selected
        Accessible.onPressAction: chip.clicked()

        Rectangle {
            visible: chip.swatch.a > 0
            x: 9
            anchors.verticalCenter: parent.verticalCenter
            width: 11
            height: 11
            radius: width / 2
            color: chip.swatch
            border.width: 1
            border.color: chip.selected ? Theme.selectionInk : Theme.outlineVariant
        }

        Text {
            id: chipText
            anchors.left: parent.left
            anchors.leftMargin: chip.swatch.a > 0 ? 28 : 16
            anchors.right: parent.right
            anchors.rightMargin: 16
            anchors.verticalCenter: parent.verticalCenter
            text: chip.label
            color: chip.selected ? Theme.selectionInk : root.mutedColor
            font.pixelSize: Theme.typeCaption
            font.weight: chip.selected ? Theme.weightStrong : Font.Normal
            elide: Text.ElideRight
        }

        MouseArea {
            id: chipMouse
            anchors.fill: parent
            hoverEnabled: true
            onClicked: chip.clicked()
        }
    }

    component PrimaryButton: Rectangle {
        id: button
        property string label: ""
        signal clicked()

        width: buttonText.implicitWidth + 32
        height: Theme.controlLg
        radius: Theme.radiusSm
        opacity: button.enabled ? 1 : 0.45
        color: button.enabled && buttonMouse.containsMouse
            ? Theme.accentHover : Theme.accent

        Accessible.role: Accessible.Button
        Accessible.name: button.label
        Accessible.onPressAction: {
            if (button.enabled)
                button.clicked()
        }

        Text {
            id: buttonText
            anchors.centerIn: parent
            text: button.label
            color: Theme.inkOnAccent
            font.pixelSize: Theme.typeCaption
            font.weight: Theme.weightStrong
        }

        MouseArea {
            id: buttonMouse
            anchors.fill: parent
            hoverEnabled: true
            onClicked: button.clicked()
        }
    }

    component SecondaryButton: Rectangle {
        id: button
        property string label: ""
        signal clicked()

        width: buttonText.implicitWidth + 32
        height: Theme.controlLg
        radius: Theme.radiusSm
        opacity: button.enabled ? 1 : 0.45
        color: button.enabled && buttonMouse.containsMouse
            ? Qt.rgba(Theme.accent.r, Theme.accent.g, Theme.accent.b, 0.08)
            : "transparent"
        border.width: 1
        border.color: Theme.outline

        Accessible.role: Accessible.Button
        Accessible.name: button.label
        Accessible.onPressAction: {
            if (button.enabled)
                button.clicked()
        }

        Text {
            id: buttonText
            anchors.centerIn: parent
            text: button.label
            color: Theme.accent
            font.pixelSize: Theme.typeCaption
            font.weight: Theme.weightStrong
        }

        MouseArea {
            id: buttonMouse
            anchors.fill: parent
            hoverEnabled: true
            onClicked: button.clicked()
        }
    }

    component SmallButton: Rectangle {
        id: button
        property string label: ""
        signal clicked()

        width: smallText.implicitWidth + 24
        height: Theme.controlMd
        radius: Theme.radiusSm
        color: smallMouse.containsMouse
            ? Qt.rgba(Theme.accent.r, Theme.accent.g, Theme.accent.b, 0.08)
            : "transparent"

        Text {
            id: smallText
            anchors.centerIn: parent
            text: button.label
            color: Theme.accent
            font.pixelSize: Theme.typeCaption
            font.weight: Theme.weightStrong
        }

        MouseArea {
            id: smallMouse
            anchors.fill: parent
            hoverEnabled: true
            onClicked: button.clicked()
        }
    }

    component TagSwatch: Rectangle {
        id: swatch

        property int option: 0
        property bool selected: false

        signal clicked()

        width: 14
        height: 14
        radius: width / 2
        color: Theme.tagColor(option)
        border.width: selected ? 2 : 1
        border.color: selected ? Theme.ink : Theme.hairline

        Accessible.role: Accessible.RadioButton
        Accessible.name: qsTr("标签颜色 %1").arg(swatch.option + 1)
        Accessible.checkable: true
        Accessible.checked: swatch.selected
        Accessible.onPressAction: swatch.clicked()

        MouseArea {
            anchors.fill: parent
            cursorShape: Qt.PointingHandCursor
            onClicked: swatch.clicked()
        }
    }

    component FieldFrame: Rectangle {
        radius: Theme.radiusSm
        color: root.fieldColor
        border.width: 1
        border.color: Theme.outlineVariant
    }

    /// The dialog hands back a URL; the preference stores a native path so the
    /// INI stays readable and `Image.source` can rebuild the URL.
    function localPath(url: var): string {
        let text = String(url)
        if (text.startsWith("file:///"))
            text = text.substring(8)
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
