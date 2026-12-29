//! Unified canonical command registry shared by shortcuts, command palette,
//! toolbar overflow, and menus.
//!
//! Inspired by Files v4's `CommandManager`: every command has one canonical ID
//! (matching `settings::default_shortcuts()` when rebindable), optional legacy
//! aliases (palette/menu IDs), scope metadata, and localization source text
//! matching existing `qml/i18n/dae_*.ts` entries verbatim.

use serde::Serialize;

/// Execution scope gating when a command is available.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CommandScope {
    Global,
    Folder,
    LocalFolder,
    Split,
    Selection,
    SingleSelection,
    TwoSelection,
}

impl CommandScope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Folder => "folder",
            Self::LocalFolder => "localFolder",
            Self::Split => "split",
            Self::Selection => "selection",
            Self::SingleSelection => "singleSelection",
            Self::TwoSelection => "twoSelection",
        }
    }
}

/// Static descriptor for one shell command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandDescriptor {
    pub id: &'static str,
    pub aliases: &'static [&'static str],
    pub palette_id: &'static str,
    pub shortcut_id: Option<&'static str>,
    pub fallback_shortcut: &'static str,
    pub label: &'static str,
    pub i18n_context: &'static str,
    pub group: &'static str,
    pub glyph: &'static str,
    pub scope: CommandScope,
    pub in_palette: bool,
    pub local_only: bool,
}

const fn cmd(
    id: &'static str,
    aliases: &'static [&'static str],
    palette_id: &'static str,
    shortcut_id: Option<&'static str>,
    fallback_shortcut: &'static str,
    label: &'static str,
    i18n_context: &'static str,
    group: &'static str,
    glyph: &'static str,
    scope: CommandScope,
    in_palette: bool,
    local_only: bool,
) -> CommandDescriptor {
    CommandDescriptor {
        id,
        aliases,
        palette_id,
        shortcut_id,
        fallback_shortcut,
        label,
        i18n_context,
        group,
        glyph,
        scope,
        in_palette,
        local_only,
    }
}

static COMMANDS: &[CommandDescriptor] = &[
    // Navigation & tabs (always available in palette).
    cmd("app.overview", &["overview"], "overview", None, "", "概览", "CommandPalette", "导航", "home", CommandScope::Global, true, false),
    cmd("app.trash", &["trash"], "trash", None, "", "回收站", "CommandPalette", "导航", "trash", CommandScope::Global, true, false),
    cmd("app.newTab", &["new-tab"], "new-tab", Some("app.newTab"), "Mod+T", "新建标签页", "CommandPalette", "导航", "plus", CommandScope::Global, true, false),
    cmd("app.newWindow", &["new-window"], "new-window", Some("app.newWindow"), "Ctrl+N", "新建窗口", "CommandPalette", "导航", "window", CommandScope::Global, true, false),
    cmd("app.closeTab", &["close-tab"], "close-tab", Some("app.closeTab"), "Mod+W", "关闭标签页", "CommandPalette", "导航", "close", CommandScope::Global, true, false),
    cmd("app.reopenTab", &[], "", Some("app.reopenTab"), "Mod+Shift+T", "重新打开标签页", "ShellWindow", "标签页", "undo", CommandScope::Global, false, false),
    cmd("app.nextTab", &[], "", Some("app.nextTab"), "Ctrl+Tab", "下一个标签页", "ShellWindow", "标签页", "arrowRight", CommandScope::Global, false, false),
    cmd("app.previousTab", &[], "", Some("app.previousTab"), "Ctrl+Shift+Tab", "上一个标签页", "ShellWindow", "标签页", "arrowLeft", CommandScope::Global, false, false),
    cmd("explorer.manageWorkspaces", &["manage-workspaces", "manageWorkspaces"], "manage-workspaces", Some("explorer.manageWorkspaces"), "", "命名工作区…", "CommandPalette", "标签页", "window", CommandScope::Global, true, false),
    cmd("app.openSettings", &["settings"], "settings", Some("app.openSettings"), "Ctrl+,", "设置", "CommandPalette", "导航", "gear", CommandScope::Global, true, false),
    cmd("app.commandBar", &[], "", Some("app.commandBar"), "Mod+K", "命令面板", "ShellWindow", "导航", "search", CommandScope::Global, false, false),
    cmd("app.pathJump", &["path-jump"], "path-jump", Some("app.pathJump"), "Ctrl+L", "跳到路径…", "CommandPalette", "导航", "chevron", CommandScope::Folder, true, false),
    cmd("explorer.toggleTabLock", &["toggle-tab-lock"], "toggle-tab-lock", Some("explorer.toggleTabLock"), "", "锁定/解锁标签页根目录", "CommandPalette", "标签页", "star", CommandScope::Folder, true, false),
    cmd("app.toggleTerminal", &[], "", Some("app.toggleTerminal"), "Control+`", "切换终端", "ShellWindow", "视图", "terminal", CommandScope::LocalFolder, false, true),
    cmd("app.toggleSidebar", &["toggle-sidebar", "toggleSidebar"], "toggle-sidebar", Some("app.toggleSidebar"), "Mod+B", "切换侧栏", "CommandPalette", "文件", "panel", CommandScope::Folder, true, false),
    cmd("app.toggleInspector", &["toggle-inspector"], "toggle-inspector", Some("app.toggleInspector"), "Ctrl+I", "切换检查器", "CommandPalette", "文件", "panel", CommandScope::Folder, true, false),
    cmd("app.checkUpdates", &["checkUpdates"], "", None, "", "检查更新", "ShellWindow", "导航", "downloads", CommandScope::Global, false, false),

    // File & selection commands.
    cmd("explorer.newFolder", &["new-folder"], "new-folder", Some("explorer.newFolder"), "Mod+Shift+N", "新建文件夹", "CommandPalette", "文件", "folder", CommandScope::Folder, true, false),
    cmd("explorer.newFile", &["new-file"], "new-file", None, "", "新建文件", "CommandPalette", "文件", "file", CommandScope::Folder, true, false),
    cmd("explorer.rename", &["rename"], "rename", Some("explorer.rename"), "F2", "重命名", "CommandPalette", "文件", "", CommandScope::Folder, true, false),
    cmd("explorer.trash", &["trash-selection"], "trash-selection", Some("explorer.trash"), "Delete", "移到回收站", "CommandPalette", "文件", "trash", CommandScope::LocalFolder, true, true),
    cmd("explorer.deletePermanent", &[], "", Some("explorer.deletePermanent"), "Shift+Delete", "永久删除", "ShellWindow", "文件", "trash", CommandScope::Selection, false, false),
    cmd("explorer.copy", &["copy"], "copy", Some("explorer.copy"), "Ctrl+C", "复制", "CommandPalette", "文件", "", CommandScope::Folder, true, false),
    cmd("explorer.cut", &["cut"], "cut", Some("explorer.cut"), "Ctrl+X", "剪切", "CommandPalette", "文件", "", CommandScope::Folder, true, false),
    cmd("explorer.paste", &["paste"], "paste", Some("explorer.paste"), "Ctrl+V", "粘贴", "CommandPalette", "文件", "", CommandScope::Folder, true, false),
    cmd("explorer.copyPath", &["copy-path"], "copy-path", Some("explorer.copyPath"), "", "复制路径", "CommandPalette", "文件", "link", CommandScope::Folder, true, false),
    cmd("explorer.copyName", &[], "", Some("explorer.copyName"), "", "复制名称", "ShellWindow", "文件", "copy", CommandScope::Selection, false, false),
    cmd("explorer.selectAll", &["select-all"], "select-all", Some("explorer.selectAll"), "Ctrl+A", "全选", "CommandPalette", "文件", "check", CommandScope::Folder, true, false),
    cmd("explorer.clearSelection", &[], "", Some("explorer.clearSelection"), "Escape", "清除选择", "ShellWindow", "文件", "close", CommandScope::Folder, false, false),
    cmd("explorer.invertSelection", &["invert-selection"], "invert-selection", None, "", "反选", "CommandPalette", "文件", "check", CommandScope::Folder, true, false),
    cmd("explorer.selectByType", &["select-by-type"], "select-by-type", None, "", "按类型选择…", "CommandPalette", "文件", "file", CommandScope::Folder, true, false),
    cmd("explorer.selectPattern", &["select-pattern"], "select-pattern", Some("explorer.selectPattern"), "", "按通配符选中…", "CommandPalette", "文件", "check", CommandScope::Folder, true, false),
    cmd("explorer.selectSameExtension", &["select-same-extension"], "select-same-extension", Some("explorer.selectSameExtension"), "", "选中同扩展名", "CommandPalette", "文件", "file", CommandScope::Folder, true, false),
    cmd("explorer.selectFilesOnly", &["select-files-only"], "select-files-only", Some("explorer.selectFilesOnly"), "", "仅选中文件", "CommandPalette", "文件", "file", CommandScope::Folder, true, false),
    cmd("explorer.selectDirsOnly", &["select-dirs-only"], "select-dirs-only", Some("explorer.selectDirsOnly"), "", "仅选中文件夹", "CommandPalette", "文件", "folder", CommandScope::Folder, true, false),
    cmd("explorer.refresh", &["refresh"], "refresh", Some("explorer.refresh"), "F5", "刷新", "CommandPalette", "文件", "", CommandScope::Folder, true, false),
    cmd("explorer.goBack", &["go-back"], "go-back", Some("explorer.goBack"), "Alt+Left", "后退", "CommandPalette", "文件", "", CommandScope::Folder, true, false),
    cmd("explorer.goForward", &["go-forward"], "go-forward", Some("explorer.goForward"), "Alt+Right", "前进", "CommandPalette", "文件", "", CommandScope::Folder, true, false),
    cmd("explorer.goUp", &["go-up"], "go-up", None, "Alt+Up", "上一级", "CommandPalette", "文件", "", CommandScope::Folder, true, false),
    cmd("explorer.openSystemTerminal", &["open-terminal"], "open-terminal", Some("explorer.openSystemTerminal"), "Ctrl+`", "在终端中打开", "CommandPalette", "文件", "terminal", CommandScope::LocalFolder, true, true),
    cmd("explorer.terminalJumpFolder", &[], "", Some("explorer.terminalJumpFolder"), "", "终端跳转到当前目录", "ShellWindow", "文件", "terminal", CommandScope::LocalFolder, false, true),
    cmd("explorer.toggleFavorite", &["toggle-favorite"], "toggle-favorite", None, "", "固定到侧边栏", "CommandPalette", "文件", "star", CommandScope::Folder, true, false),
    cmd("explorer.toggleSplit", &["toggle-split", "toggleSplit"], "toggle-split", Some("explorer.toggleSplit"), "", "切换分栏", "CommandPalette", "文件", "column", CommandScope::Folder, true, false),
    cmd("explorer.toggleShelf", &["toggle-shelf"], "toggle-shelf", Some("explorer.toggleShelf"), "", "显示/隐藏暂存篮", "CommandPalette", "文件", "plus", CommandScope::Folder, true, false),
    cmd("explorer.findDuplicates", &["find-duplicates", "findDuplicates"], "find-duplicates", Some("explorer.findDuplicates"), "", "查找重复文件…", "CommandPalette", "文件", "copy", CommandScope::LocalFolder, true, true),
    cmd("explorer.analyzeSpace", &["analyze-space", "analyzeSpace"], "analyze-space", Some("explorer.analyzeSpace"), "", "空间占用分析…", "CommandPalette", "文件", "drive", CommandScope::LocalFolder, true, true),
    cmd("explorer.generateChecksums", &["generate-checksums"], "generate-checksums", None, "", "生成校验清单 (.sha256 / .md5)…", "CommandPalette", "文件", "check", CommandScope::LocalFolder, true, true),
    cmd("explorer.verifyChecksum", &["verify-checksum"], "verify-checksum", None, "", "校验当前清单 (.sha256 / .md5 / .sha1)", "CommandPalette", "文件", "check", CommandScope::LocalFolder, true, true),
    cmd("explorer.compareFiles", &["compare-files"], "compare-files", Some("explorer.compareFiles"), "", "对比选中文件 (Diff)", "CommandPalette", "文件", "split", CommandScope::Folder, true, false),
    cmd("explorer.touchEntries", &["touch-entries"], "touch-entries", None, "", "修改时间戳 (Touch)…", "CommandPalette", "文件", "clock", CommandScope::LocalFolder, true, true),
    cmd("explorer.createLink", &["create-link"], "create-link", None, "", "创建链接 (Symlink / Hardlink)…", "CommandPalette", "文件", "link", CommandScope::LocalFolder, true, true),
    cmd("explorer.compressAdvanced", &["compress-advanced"], "compress-advanced", None, "", "高级压缩选项…", "CommandPalette", "文件", "archive", CommandScope::LocalFolder, true, true),
    cmd("explorer.imageTools", &["image-tools"], "image-tools", None, "", "批量图片处理…", "CommandPalette", "文件", "image", CommandScope::LocalFolder, true, true),
    cmd("explorer.splitFile", &["split-file"], "split-file", None, "", "分割大文件…", "CommandPalette", "文件", "split", CommandScope::LocalFolder, true, true),
    cmd("explorer.clearTags", &["clear-tags"], "clear-tags", None, "", "清除所选标签", "CommandPalette", "文件", "star", CommandScope::Folder, true, false),

    // Extra shortcut-only explorer commands.
    cmd("explorer.preview", &[], "", Some("explorer.preview"), "Space", "快速预览", "ShellWindow", "文件", "eye", CommandScope::SingleSelection, false, false),
    cmd("explorer.undo", &[], "", Some("explorer.undo"), "Mod+Z", "撤销", "ShellWindow", "文件", "undo", CommandScope::Global, false, false),
    cmd("explorer.redo", &[], "", Some("explorer.redo"), "Mod+Shift+Z", "重做", "ShellWindow", "文件", "redo", CommandScope::Global, false, false),
    cmd("explorer.redoAlt", &[], "", Some("explorer.redoAlt"), "Mod+Y", "重做", "ShellWindow", "文件", "redo", CommandScope::Global, false, false),
    cmd("explorer.focusSearch", &[], "", Some("explorer.focusSearch"), "Mod+F", "搜索", "ShellWindow", "导航", "search", CommandScope::LocalFolder, false, true),
    cmd("explorer.switchPane", &[], "", Some("explorer.switchPane"), "F6", "切换焦点区域", "ShellWindow", "导航", "split", CommandScope::Global, false, false),
    cmd("explorer.properties", &[], "", Some("explorer.properties"), "Alt+Return", "属性", "ShellWindow", "文件", "info", CommandScope::Folder, false, false),
    cmd("explorer.displayOptions", &[], "", Some("explorer.displayOptions"), "Mod+Alt+V", "显示选项", "ShellWindow", "视图", "sliders", CommandScope::Global, false, false),
    cmd("explorer.filters", &["filters"], "", Some("explorer.filters"), "Mod+Alt+F", "筛选…", "ShellWindow", "视图", "filter", CommandScope::Global, false, false),
    cmd("explorer.openWith", &[], "", Some("explorer.openWith"), "", "打开方式", "ShellWindow", "文件", "external", CommandScope::SingleSelection, false, false),
    cmd("explorer.compressZip", &[], "", Some("explorer.compressZip"), "", "压缩为 ZIP", "ShellWindow", "文件", "archive", CommandScope::Selection, false, false),
    cmd("explorer.extractHere", &[], "", Some("explorer.extractHere"), "", "解压到当前目录", "ShellWindow", "文件", "archive", CommandScope::SingleSelection, false, false),
    cmd("explorer.measureSize", &[], "", Some("explorer.measureSize"), "Mod+Shift+S", "计算文件夹大小", "ShellWindow", "文件", "drive", CommandScope::Selection, false, false),
    cmd("explorer.compareHashes", &[], "", Some("explorer.compareHashes"), "", "比较哈希", "ShellWindow", "文件", "check", CommandScope::TwoSelection, false, false),
    cmd("explorer.duplicate", &[], "", Some("explorer.duplicate"), "", "创建副本", "ShellWindow", "文件", "copy", CommandScope::Selection, false, false),
    cmd("explorer.createShortcut", &[], "", Some("explorer.createShortcut"), "", "创建快捷方式", "ShellWindow", "文件", "link", CommandScope::Selection, false, false),
    cmd("explorer.moveTo", &["moveTo"], "", Some("explorer.moveTo"), "", "移动到…", "ShellWindow", "文件", "folder", CommandScope::Selection, false, false),
    cmd("explorer.bulkRename", &[], "", Some("explorer.bulkRename"), "", "批量重命名", "ShellWindow", "文件", "pencil", CommandScope::Selection, false, false),
    cmd("explorer.cycleView", &[], "", Some("explorer.cycleView"), "", "切换视图模式", "ShellWindow", "视图", "list", CommandScope::Global, false, false),
    cmd("explorer.toggleSizeUnits", &[], "", Some("explorer.toggleSizeUnits"), "", "切换大小单位", "ShellWindow", "视图", "sliders", CommandScope::Global, false, false),

    // View, sort, group, column & filter commands.
    cmd("explorer.viewList", &["view-list"], "view-list", Some("explorer.viewList"), "Ctrl+1", "列表视图", "CommandPalette", "视图", "list", CommandScope::Folder, true, false),
    cmd("explorer.viewGrid", &["view-grid"], "view-grid", Some("explorer.viewGrid"), "Ctrl+2", "网格视图", "CommandPalette", "视图", "grid", CommandScope::Folder, true, false),
    cmd("explorer.viewColumn", &["view-column"], "view-column", Some("explorer.viewColumn"), "Ctrl+3", "分栏视图", "CommandPalette", "视图", "column", CommandScope::Folder, true, false),
    cmd("explorer.zoomIn", &["zoom-in"], "zoom-in", Some("explorer.zoomIn"), "Ctrl+=", "放大图标", "CommandPalette", "视图", "zoomIn", CommandScope::Folder, true, false),
    cmd("explorer.zoomOut", &["zoom-out"], "zoom-out", Some("explorer.zoomOut"), "Ctrl+-", "缩小图标", "CommandPalette", "视图", "zoomOut", CommandScope::Folder, true, false),
    cmd("explorer.sortName", &["sort-name", "sort:name"], "sort-name", None, "", "按名称排序", "CommandPalette", "视图", "", CommandScope::Folder, true, false),
    cmd("explorer.sortModified", &["sort-modified", "sort:modified"], "sort-modified", None, "", "按修改时间排序", "CommandPalette", "视图", "", CommandScope::Folder, true, false),
    cmd("explorer.sortType", &["sort-type", "sort:type"], "sort-type", None, "", "按类型排序", "CommandPalette", "视图", "", CommandScope::Folder, true, false),
    cmd("explorer.sortSize", &["sort-size", "sort:size"], "sort-size", None, "", "按大小排序", "CommandPalette", "视图", "", CommandScope::Folder, true, false),
    cmd("explorer.sortCreated", &["sort-created", "sort:created"], "sort-created", None, "", "按创建时间排序", "CommandPalette", "视图", "", CommandScope::Folder, true, false),
    cmd("explorer.sortPath", &["sort-path", "sort:path"], "sort-path", None, "", "按路径排序", "CommandPalette", "视图", "", CommandScope::Folder, true, false),
    cmd("explorer.sortTag", &["sort-tag", "sort:tag"], "sort-tag", None, "", "按标签排序", "CommandPalette", "视图", "", CommandScope::Folder, true, false),
    cmd("explorer.sortOrder", &["sort-order"], "sort-order", None, "", "切换升降序", "CommandPalette", "视图", "", CommandScope::Folder, true, false),
    cmd("explorer.foldersFirst", &["folders-first"], "folders-first", None, "", "文件夹优先", "CommandPalette", "视图", "folder", CommandScope::Folder, true, false),
    cmd("explorer.groupOff", &["group-off", "group:"], "group-off", None, "", "不分组", "CommandPalette", "视图", "", CommandScope::Folder, true, false),
    cmd("explorer.groupName", &["group-name", "group:name"], "group-name", None, "", "按名称分组", "CommandPalette", "视图", "", CommandScope::Folder, true, false),
    cmd("explorer.groupModified", &["group-modified", "group:modified"], "group-modified", None, "", "按修改时间分组", "CommandPalette", "视图", "", CommandScope::Folder, true, false),
    cmd("explorer.groupCreated", &["group-created", "group:created"], "group-created", None, "", "按创建时间分组", "CommandPalette", "视图", "", CommandScope::Folder, true, false),
    cmd("explorer.groupSize", &["group-size", "group:size"], "group-size", None, "", "按大小分组", "CommandPalette", "视图", "", CommandScope::Folder, true, false),
    cmd("explorer.groupType", &["group-type", "group:type"], "group-type", None, "", "按类型分组", "CommandPalette", "视图", "", CommandScope::Folder, true, false),
    cmd("explorer.groupTag", &["group-tag", "group:tag"], "group-tag", None, "", "按标签分组", "CommandPalette", "视图", "", CommandScope::Folder, true, false),
    cmd("explorer.groupDateDay", &["group-date-day", "groupDate:day"], "group-date-day", None, "", "日期分组：按日", "CommandPalette", "视图", "", CommandScope::Folder, true, false),
    cmd("explorer.columnType", &["columns-type"], "columns-type", None, "", "显示/隐藏类型列", "CommandPalette", "视图", "", CommandScope::Folder, true, false),
    cmd("explorer.columnSize", &["columns-size"], "columns-size", None, "", "显示/隐藏大小列", "CommandPalette", "视图", "", CommandScope::Folder, true, false),
    cmd("explorer.columnModified", &["columns-modified"], "columns-modified", None, "", "显示/隐藏修改时间列", "CommandPalette", "视图", "", CommandScope::Folder, true, false),
    cmd("explorer.columnCreated", &["columns-created"], "columns-created", None, "", "显示/隐藏创建时间列", "CommandPalette", "视图", "", CommandScope::Folder, true, false),
    cmd("explorer.columnTags", &["columns-tags"], "columns-tags", None, "", "显示/隐藏标签列", "CommandPalette", "视图", "", CommandScope::Folder, true, false),
    cmd("explorer.toggleExtensions", &["extensions-toggle"], "extensions-toggle", None, "", "显示/隐藏扩展名", "CommandPalette", "视图", "", CommandScope::Folder, true, false),
    cmd("explorer.toggleHidden", &["hidden-files", "toggleHidden"], "hidden-files", Some("explorer.toggleHidden"), "Ctrl+H", "显示隐藏文件", "CommandPalette", "视图", "", CommandScope::Folder, true, false),
    cmd("explorer.toggleFlatten", &["toggle-flatten"], "toggle-flatten", Some("explorer.toggleFlatten"), "Ctrl+Shift+B", "压平视图（展开子目录）", "CommandPalette", "视图", "branch", CommandScope::Folder, true, false),
    cmd("explorer.toggleTreeInList", &["toggle-tree-in-list", "toggleTreeInList"], "toggle-tree-in-list", Some("explorer.toggleTreeInList"), "", "列表树形折叠展开", "CommandPalette", "视图", "branch", CommandScope::Folder, true, false),
    cmd("explorer.toggleSyncBrowsing", &["toggle-sync-browsing", "toggleSyncBrowsing"], "toggle-sync-browsing", Some("explorer.toggleSyncBrowsing"), "", "双栏同步浏览", "CommandPalette", "视图", "link", CommandScope::Folder, true, false),
    cmd("explorer.compareDirectories", &["compare-directories", "compareDirectories"], "compare-directories", Some("explorer.compareDirectories"), "", "对比左右目录差异", "CommandPalette", "视图", "check", CommandScope::Folder, true, false),
    cmd("explorer.filtersReset", &["filters-reset"], "filters-reset", None, "", "清除过滤", "CommandPalette", "视图", "close", CommandScope::Folder, true, false),
];

/// Returns all registered canonical commands.
pub fn all_commands() -> &'static [CommandDescriptor] {
    COMMANDS
}

/// Finds a command by canonical ID or any legacy alias.
pub fn find_command(id_or_alias: &str) -> Option<&'static CommandDescriptor> {
    COMMANDS.iter().find(|entry| {
        entry.id == id_or_alias
            || (!entry.palette_id.is_empty() && entry.palette_id == id_or_alias)
            || entry.aliases.contains(&id_or_alias)
    })
}

/// Resolves an ID or alias to its canonical command ID.
pub fn resolve_canonical_id(id_or_alias: &str) -> Option<&'static str> {
    find_command(id_or_alias).map(|entry| entry.id)
}

/// Returns commands eligible for the Command Palette given the current surface.
pub fn palette_commands(
    folder_active: bool,
    remote_location: bool,
) -> Vec<&'static CommandDescriptor> {
    COMMANDS
        .iter()
        .filter(|entry| {
            if !entry.in_palette {
                return false;
            }
            if !folder_active && entry.scope != CommandScope::Global {
                return false;
            }
            if remote_location && entry.local_only {
                return false;
            }
            true
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn every_default_shortcut_is_backed_by_a_command() {
        let shortcuts = crate::settings::default_shortcuts();
        let covered: HashSet<&str> = all_commands()
            .iter()
            .filter_map(|entry| entry.shortcut_id)
            .collect();
        for shortcut_id in shortcuts.keys() {
            assert!(
                covered.contains(shortcut_id.as_str()),
                "shortcut id '{shortcut_id}' missing from commands registry"
            );
        }
    }

    #[test]
    fn command_ids_and_aliases_are_unique() {
        let mut ids = HashSet::new();
        let mut names: HashSet<&str> = HashSet::new();
        for entry in all_commands() {
            assert!(ids.insert(entry.id), "duplicate command id '{}'", entry.id);
            assert!(names.insert(entry.id), "collision on id '{}'", entry.id);
        }
        for entry in all_commands() {
            for alias in entry.aliases {
                assert!(
                    names.insert(alias),
                    "alias '{alias}' on '{}' collides with another id or alias",
                    entry.id
                );
            }
        }
    }

    #[test]
    fn palette_filtering_respects_folder_and_remote_state() {
        let global_only = palette_commands(false, false);
        assert!(global_only.iter().any(|c| c.palette_id == "overview"));
        assert!(!global_only.iter().any(|c| c.palette_id == "new-folder"));
        assert!(!global_only.iter().any(|c| c.palette_id == "view-list"));

        let remote_folder = palette_commands(true, true);
        assert!(remote_folder.iter().any(|c| c.palette_id == "new-folder"));
        assert!(!remote_folder.iter().any(|c| c.palette_id == "trash-selection"));
        assert!(!remote_folder.iter().any(|c| c.palette_id == "open-terminal"));
        assert!(!remote_folder.iter().any(|c| c.palette_id == "find-duplicates"));

        let local_folder = palette_commands(true, false);
        assert!(local_folder.iter().any(|c| c.palette_id == "trash-selection"));
        assert!(local_folder.iter().any(|c| c.palette_id == "clear-tags"));
    }

    #[test]
    fn alias_resolution_maps_legacy_ids_to_canonical_ids() {
        assert_eq!(resolve_canonical_id("new-tab"), Some("app.newTab"));
        assert_eq!(resolve_canonical_id("toggleHidden"), Some("explorer.toggleHidden"));
        assert_eq!(resolve_canonical_id("hidden-files"), Some("explorer.toggleHidden"));
        assert_eq!(resolve_canonical_id("sort:size"), Some("explorer.sortSize"));
        assert_eq!(resolve_canonical_id("explorer.toggleSplit"), Some("explorer.toggleSplit"));
        assert_eq!(resolve_canonical_id("nonexistent.cmd"), None);
    }
}
