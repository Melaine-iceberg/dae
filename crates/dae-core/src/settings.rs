//! User settings persisted as a human-editable `settings.toml` in the app
//! config directory.
//!
//! All user settings live here: keyboard shortcuts, integrated-terminal
//! appearance, shell appearance and language, explorer display/behaviour
//! preferences, transfer options, fonts, templates, custom actions, and the
//! cached "default file manager" state.
//!
//! The module follows the same registry pattern as
//! [`crate::fs::cloud::accounts`]: a process-wide `LazyLock<Mutex<_>>`
//! initialized once from app setup, with atomic writes so a crash mid-save
//! never leaves a partial document. Every field is `#[serde(default)]`, so a
//! hand-edited or older/partial file still loads and unknown keys are ignored.

use crate::error::FileSystemError;
use crate::fs::atomic::write_atomic;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

const SETTINGS_FILE_NAME: &str = "settings.toml";

/// Bounds applied when normalizing terminal typography so a hand-edited file
/// cannot produce an unusable surface. The frontend Select offers 10..=20.
const MIN_FONT_SIZE: u8 = 8;
const MAX_FONT_SIZE: u8 = 24;
const MIN_LINE_HEIGHT: f32 = 0.8;
const MAX_LINE_HEIGHT: f32 = 3.0;
/// A complete xterm ANSI palette is exactly 16 entries (8 normal + 8 bright).
const ANSI_PALETTE_LEN: usize = 16;

/// Language tags the settings document accepts. `Appearance` validates against
/// this list, so a hand-edited `settings.toml` cannot leave the UI in a state
/// the panel does not offer; the panel's own option list mirrors it.
pub const LANGUAGES: &[&str] = &[
    "system", "zh-CN", "zh-TW", "en", "ja", "ko", "fr", "de", "es", "ru",
];

/// The full settings document, as persisted and exposed to the frontend.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppSettings {
    /// Action id -> binding string (e.g. `"Mod+K"`, `"Shift+Delete"`, `""` for
    /// unbound). On load this is overlaid onto [`default_shortcuts`] so newly
    /// added actions appear with their defaults and stale ids are dropped.
    pub shortcuts: HashMap<String, String>,
    pub terminal: TerminalSettings,
    pub theme: String,
    pub accent: String,
    /// The user's custom seed colour as `#rrggbb`; empty means none. Read only
    /// when `accent` is `custom`, so switching back to system/brand keeps the
    /// picked colour for later.
    pub custom_accent: String,
    pub language: String,
    /// Whether the window may composite a backdrop (Mica/Acrylic on Windows,
    /// a Wayland background effect on Linux). When off the shell paints the
    /// solid chrome colour instead.
    pub blur: bool,
    /// Whether floating surfaces (menus, dialogs, the palette, sheets) frost
    /// the scene behind them. Off paints them solid and skips the grab/blur
    /// passes entirely, for machines whose GPU cannot afford them.
    pub frosted_glass: bool,
    /// The Windows backdrop the user asked for: `mica`, `acrylic` or `none`.
    /// Other platforms ignore it; they either have one effect or none.
    pub window_material: String,
    /// On Linux, let the desktop window manager draw the system title bar,
    /// borders, and window buttons (SSD) instead of the frameless client-side
    /// tab strip buttons (CSD). Defaults to `false` (custom-drawn); ignored on
    /// Windows and macOS.
    pub system_titlebar: bool,
    pub default_file_manager: DefaultFileManagerState,
    /// User-defined external actions, plus the built-in "open in IDE" entry.
    /// A document written by an older build has no table and gets the default
    /// list; an explicit empty list is honoured as "no external actions".
    #[serde(default = "default_actions")]
    pub actions: Vec<CustomAction>,
    /// Present a text-free window while the QML tree is still being built, so
    /// the first pixels do not wait for the one-time font cost
    /// (`docs/qml-aot.md` §16). Qt shell only: the WebView shell has nothing to
    /// defer, so it drops the key on its next save — read-only there, which is
    /// why the default lives here rather than in the panel.
    pub shell_first: bool,
    /// Copy and move behaviour that outlives a launch.
    pub transfer: TransferSettings,
    /// User-chosen families for the shell's two faces. `None` keeps the
    /// bundled Google Sans Flex / Google Sans Code pair.
    pub fonts: FontSettings,
    /// Where "new from template" reads its templates. An absent directory
    /// means the app-owned `templates` folder under the config directory.
    pub templates: TemplateSettings,
    /// Explorer listing, layout, filter, toolbar and behaviour preferences.
    pub explorer: ExplorerSettings,
}

/// Queries kept in the search field's history.
pub const SEARCH_HISTORY_LIMIT: usize = 20;
/// Recent extensions kept for the New File dialog quick chips.
pub const RECENT_EXTENSIONS_LIMIT: usize = 8;
/// Named searches kept on disk.
pub const SAVED_SEARCH_LIMIT: usize = 40;
/// Column ids the list view knows.
pub const COLUMN_IDS: &[&str] = &["type", "size", "modified", "created", "tags"];
pub const VIEW_MODES: &[&str] = &["list", "grid", "column"];
pub const MOTION_SCHEMES: &[&str] = &["expressive", "standard"];
pub const DENSITIES: &[&str] = &["compact", "comfortable", "spacious"];
pub const SORT_KEYS: &[&str] = &["name", "modified", "created", "type", "size", "path", "tag"];
pub const FOLDER_ORDERS: &[&str] = &["foldersFirst", "filesFirst", "mixed"];
pub const GROUP_KEYS: &[&str] = &["", "name", "modified", "created", "size", "type", "tag"];
pub const GROUP_DATES: &[&str] = &["year", "month", "day"];
pub const SORT_ORDERS: &[&str] = &["asc", "desc"];
pub const ICON_STYLES: &[&str] = &["themed", "system"];
pub const KIND_FILTERS: &[&str] = &["all", "folders", "files", "images"];
pub const MODIFIED_FILTERS: &[&str] = &["any", "today", "week", "month"];
pub const SIZE_FILTERS: &[&str] = &["any", "small", "medium", "large"];
pub const SIZE_UNITS: &[&str] = &["binary", "decimal"];
pub const GRID_THUMBS: &[&str] = &["portrait", "square"];
pub const TIMESTAMP_FORMATS: &[&str] = &["relative", "absolute"];
pub const NEW_TAB_TARGETS: &[&str] = &["current", "home", "overview"];
pub const TYPING_ACTIONS: &[&str] = &["jump", "filter"];
pub const TOOLBAR_EXTRA_IDS: &[&str] = &["newFolder", "split", "terminal", "copyPath", "hidden"];

/// One named search persisted inside `[explorer]` in `settings.toml`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SavedSearch {
    pub id: String,
    pub name: String,
    pub query: String,
    /// `name` or `content`.
    pub mode: String,
    /// `current`, `favorites`, `recent` or `volumes`.
    pub scope: String,
    /// The content-search type chip (`all`, `doc`, …).
    pub type_id: String,
    /// The listing's kind/modified/size buckets, which the name search reuses.
    pub kind: String,
    pub modified: String,
    pub size: String,
    pub regex: bool,
    pub case_sensitive: bool,
    /// The content-search glob list.
    pub filter: String,
}

/// Explorer listing, layout, filter, toolbar and behaviour preferences.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ExplorerSettings {
    pub view_mode: String,
    pub density: String,
    pub sort_key: String,
    pub sort_order: String,
    pub folder_order: String,
    pub group_key: String,
    pub group_date: String,
    pub icon_style: String,
    pub icon_size: i32,
    pub row_thumbnails: bool,
    pub show_extensions: bool,
    pub columns: String,
    pub column_widths: String,
    pub show_hidden_files: bool,
    pub kind_filter: String,
    pub modified_filter: String,
    pub size_filter: String,
    pub name_filter: String,
    pub size_units: String,
    pub grid_thumb: String,
    pub restore_session: bool,
    pub hidden_home_sections: String,
    pub folded_sidebar_sections: String,
    pub split_enabled: bool,
    pub tree_in_list: bool,
    pub sync_browsing: bool,
    pub reduce_motion: bool,
    pub motion_scheme: String,
    pub sync_layout: bool,
    pub adaptive_layout: bool,
    pub preview_width: i32,
    pub sidebar_width: i32,
    pub terminal_height: i32,
    pub terminal_shell: String,
    pub terminal_profile: String,
    pub copy_on_select: bool,
    pub toolbar_leading: String,
    pub toolbar_trailing: String,
    pub toolbar_extras: String,
    pub background_image: String,
    pub background_dim: i32,
    pub single_click_open: bool,
    pub native_properties: bool,
    pub confirm_trash: bool,
    pub confirm_delete: bool,
    pub timestamp_format: String,
    pub new_tab_target: String,
    pub typing_action: String,
    pub search_history: Vec<String>,
    pub saved_searches: Vec<SavedSearch>,
    pub recent_file_extensions: Vec<String>,
    pub vulkan_rhi: bool,
    pub lazy_metadata: bool,
    pub gpu_row_layer: bool,
}

impl Default for ExplorerSettings {
    fn default() -> Self {
        Self {
            view_mode: "list".to_owned(),
            density: "comfortable".to_owned(),
            sort_key: "name".to_owned(),
            sort_order: "asc".to_owned(),
            folder_order: "foldersFirst".to_owned(),
            group_key: String::new(),
            group_date: "month".to_owned(),
            icon_style: "themed".to_owned(),
            icon_size: 38,
            row_thumbnails: false,
            show_extensions: true,
            columns: "type,size,modified".to_owned(),
            column_widths: "144,88,150,150,120".to_owned(),
            show_hidden_files: true,
            kind_filter: "all".to_owned(),
            modified_filter: "any".to_owned(),
            size_filter: "any".to_owned(),
            name_filter: String::new(),
            size_units: "binary".to_owned(),
            grid_thumb: "portrait".to_owned(),
            restore_session: false,
            hidden_home_sections: String::new(),
            folded_sidebar_sections: String::new(),
            split_enabled: false,
            tree_in_list: false,
            sync_browsing: false,
            reduce_motion: false,
            motion_scheme: "expressive".to_owned(),
            sync_layout: true,
            adaptive_layout: false,
            preview_width: 300,
            sidebar_width: 240,
            terminal_height: 240,
            terminal_shell: String::new(),
            terminal_profile: String::new(),
            copy_on_select: false,
            toolbar_leading: "back,forward,up,refresh".to_owned(),
            toolbar_trailing: "search,trash,view,more".to_owned(),
            toolbar_extras: String::new(),
            background_image: String::new(),
            background_dim: 70,
            single_click_open: false,
            native_properties: false,
            confirm_trash: false,
            confirm_delete: true,
            timestamp_format: "relative".to_owned(),
            new_tab_target: "current".to_owned(),
            typing_action: "jump".to_owned(),
            search_history: Vec::new(),
            saved_searches: Vec::new(),
            recent_file_extensions: Vec::new(),
            vulkan_rhi: false,
            lazy_metadata: false,
            gpu_row_layer: false,
        }
    }
}

/// Keeps built-in column ids in canonical order, followed by up to 16 valid
/// custom WDX column ids (`ext:<ext_id>.<col_id>`) in user order.
pub fn sanitize_columns(value: &str) -> String {
    const MAX_CUSTOM_COLUMNS: usize = 16;
    let tokens: Vec<&str> = value.split(',').map(str::trim).collect();
    let mut out: Vec<&str> = COLUMN_IDS
        .iter()
        .filter(|id| tokens.contains(id))
        .copied()
        .collect();
    let mut custom_count = 0usize;
    for token in tokens {
        if custom_count >= MAX_CUSTOM_COLUMNS {
            break;
        }
        if crate::extensions::is_valid_custom_column_id(token) && !out.contains(&token) {
            out.push(token);
            custom_count += 1;
        }
    }
    out.join(",")
}

/// Keeps only known optional toolbar action ids in requested order, deduplicated.
pub fn sanitize_toolbar_extras(value: &str) -> String {
    let mut kept: Vec<&str> = Vec::new();
    for id in value.split(',').map(str::trim) {
        if TOOLBAR_EXTRA_IDS.contains(&id) && !kept.contains(&id) {
            kept.push(id);
        }
    }
    kept.join(",")
}

/// Keeps one clamped width per known column, padding a short list with the
/// defaults.
pub fn sanitize_column_widths(value: &str) -> String {
    const DEFAULTS: [i32; 5] = [104, 88, 150, 150, 120];
    let mut widths: Vec<String> = value
        .split(',')
        .map(|part| part.trim())
        .filter_map(|part| part.parse::<i32>().ok())
        .map(|width| width.clamp(60, 420).to_string())
        .collect();
    for default in DEFAULTS.iter().skip(widths.len()) {
        widths.push(default.to_string());
    }
    widths.truncate(DEFAULTS.len());
    widths.join(",")
}

/// Trims the name filter and caps it at 128 characters.
pub fn sanitize_name_filter(value: &str) -> String {
    value.trim().chars().take(128).collect()
}

/// Custom font families. A missing or blank value means "use the bundled
/// face", which is why both fields are optional rather than defaulted to a
/// family name: a later build can change the bundled face without rewriting a
/// user's file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct FontSettings {
    /// The application/UI family. Applied before the first QML document, so a
    /// change takes effect on the next launch.
    pub ui_family: Option<String>,
    /// Fixed-pitch family for the terminal, sizes, rates and code previews.
    /// QML binds this live, so a change applies immediately.
    pub mono_family: Option<String>,
}

/// Template collection for "new from template".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct TemplateSettings {
    /// Absolute directory holding one file or folder per template. `None`
    /// uses `config_dir()/templates`; a hand-edited blank string is normalized
    /// back to `None` rather than naming the process's working directory.
    pub directory: Option<String>,
}

/// How the transfer engine behaves by default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TransferSettings {
    /// KiB per second, applied to every transfer in the process; `0` is
    /// unlimited. KiB rather than MB so the value stays exact in the document,
    /// and KiB rather than bits so it names bytes on the wire — the opposite
    /// convention ("50 Mbps") is a link speed, not a file throughput.
    pub speed_limit_kib: u64,
    /// Preserve Linux permissions, user xattrs, POSIX ACLs and nanosecond
    /// timestamps on local copies and cross-device moves. Off keeps the basic
    /// mode copy but skips the extra metadata syscalls for faster small files.
    pub preserve_metadata: bool,
    /// Compute SHA-256 of source and destination after copying to guard
    /// against silent corruption on USB sticks or NAS shares.
    pub verify_after_copy: bool,
    /// Scheduler concurrency mode: `"parallel"`, `"same_drive_serial"`, or `"serial"`.
    pub queue_mode: String,
}

impl Default for TransferSettings {
    fn default() -> Self {
        Self {
            speed_limit_kib: 0,
            preserve_metadata: true,
            verify_after_copy: false,
            queue_mode: "parallel".to_owned(),
        }
    }
}

/// Integrated-terminal appearance. `None` fields fall back to the frontend's
/// built-in defaults (font stack, curated theme-aware ANSI palette).
/// One user-defined command in the context menu.
///
/// Arguments travel as an array and are handed to the process directly — there
/// is no shell to quote for and no string to split, which is what keeps a file
/// named `a & rm -rf ~` a file name. Placeholders are expanded per argument:
///
/// * `%f` — the first selected path (the current directory when nothing is
///   selected), `%F` — every selected path as its own argument, `%d` — the
///   directory the menu was opened in, `%u` — the first selection as a `file:`
///   URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CustomAction {
    pub id: String,
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    /// `windows`, `linux`, `macos`; empty means every platform.
    pub platforms: Vec<String>,
    /// `any`, `file`, `directory` or `multiple` — when the row is offered.
    pub selection: String,
    /// Extensions without the dot; empty means every extension.
    pub extensions: Vec<String>,
    /// File family names (`image`, `video`, `audio`, `archive`, `code`, `text`,
    /// `document`, `spreadsheet`, `presentation`, `pdf`, `font`, `executable`,
    /// `folder`, `link`); empty means every family.
    pub categories: Vec<String>,
    /// `"submenu"` (default), `"inline"` (first page after Open With), or
    /// `"top"` (first page primary section).
    pub placement: String,
    /// Optional Glyph name for first-page menu items.
    pub glyph: String,
    /// When true, run the command in a visible console/terminal window.
    pub terminal: bool,
}

impl Default for CustomAction {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            command: String::new(),
            args: Vec::new(),
            platforms: Vec::new(),
            selection: "any".to_owned(),
            extensions: Vec::new(),
            categories: Vec::new(),
            placement: "submenu".to_owned(),
            glyph: String::new(),
            terminal: false,
        }
    }
}

/// The action the shell ships with. It is offered only when `code` is found on
/// `PATH`, so a machine without VS Code does not get a menu row that fails.
pub fn default_actions() -> Vec<CustomAction> {
    vec![CustomAction {
        id: "open-in-ide".to_owned(),
        name: "Open in IDE".to_owned(),
        command: "code".to_owned(),
        args: vec!["%d".to_owned()],
        platforms: Vec::new(),
        selection: "directory".to_owned(),
        extensions: Vec::new(),
        ..Default::default()
    }]
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TerminalSettings {
    pub font_size: u8,
    pub line_height: f32,
    /// CSS font-family override; `None` keeps the app's monospace stack.
    pub font_family: Option<String>,
    /// Optional 16-entry hex palette override (black..white, brightBlack..
    /// brightWhite). `None` derives colors from the active light/dark theme.
    pub ansi_colors: Option<Vec<String>>,
}

/// Cached "is dae the OS default file manager" flag. The authoritative state
/// is always re-queried from the OS by `default_manager`; this is only a hint
/// for the first paint before that query resolves.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct DefaultFileManagerState {
    pub is_default: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            shortcuts: default_shortcuts(),
            terminal: TerminalSettings::default(),
            theme: "system".to_string(),
            accent: "brand".to_string(),
            custom_accent: String::new(),
            language: "system".to_string(),
            // Decision 1 of the Graphite proposal: the shell starts opaque.
            // Window material is a capability the user turns on, not the
            // default, so a fresh document asks for neither a backdrop nor
            // the blur that would expose it.
            blur: false,
            // The in-app frost is cheap on any modern GPU and is the shell's
            // default look; weak machines turn it off in settings.
            frosted_glass: true,
            window_material: "none".to_string(),
            system_titlebar: false,
            default_file_manager: DefaultFileManagerState::default(),
            actions: default_actions(),
            shell_first: true,
            transfer: TransferSettings::default(),
            fonts: FontSettings::default(),
            templates: TemplateSettings::default(),
            explorer: ExplorerSettings::default(),
        }
    }
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self {
            font_size: default_font_size(),
            line_height: default_line_height(),
            font_family: None,
            ansi_colors: None,
        }
    }
}

fn default_font_size() -> u8 {
    // 13 px matches the editor-grade default Zed's terminal ships with; 12
    // read as a caption next to it.
    13
}

fn default_line_height() -> f32 {
    // 1.2 stacks rows at the density Zed's terminal shows; the airy 1.75
    // read as a blank band between every line.
    1.2
}

/// The single source of truth for default key bindings.
///
/// These ids and bindings are mirrored exactly by
/// `src/features/settings/shortcut-registry.ts` on the frontend; a Rust test
/// below asserts the id set so the two cannot silently drift. Binding strings
/// use TanStack Hotkeys' canonical form (`Mod` = Cmd on macOS, Ctrl elsewhere).
pub fn default_shortcuts() -> HashMap<String, String> {
    // History takes the platform's own gesture rather than one Mod-based pair:
    // Alt+Left is what every Windows and Linux file manager does, and on macOS
    // it is Cmd+[ that Finder and every browser trained people to use.
    let (go_back, go_forward) = if cfg!(target_os = "macos") {
        ("Mod+[", "Mod+]")
    } else {
        ("Alt+Left", "Alt+Right")
    };
    let entries: [(&str, &str); 69] = [
        // Global (App.tsx)
        ("app.commandBar", "Mod+K"),
        ("app.pathJump", "Mod+L"),
        ("app.toggleTerminal", "Control+`"),
        ("app.openSettings", "Mod+,"),
        // Window and tab management. These were fixed chords in the shell
        // until P1; keeping them out of the table meant the settings panel
        // could not show them and a user could not unassign one.
        ("app.newWindow", "Mod+N"),
        ("app.newTab", "Mod+T"),
        ("app.closeTab", "Mod+W"),
        ("app.reopenTab", "Mod+Shift+T"),
        ("app.nextTab", "Ctrl+Tab"),
        ("app.previousTab", "Ctrl+Shift+Tab"),
        ("app.toggleSidebar", "Mod+B"),
        // The inspector replaced the always-on preview pane; until P3 it had
        // only a status-bar button and no chord.
        ("app.toggleInspector", "Mod+I"),
        // Explorer file operations (file-list.tsx)
        ("explorer.clearSelection", "Escape"),
        ("explorer.copy", "Mod+C"),
        ("explorer.cut", "Mod+X"),
        ("explorer.paste", "Mod+V"),
        ("explorer.selectAll", "Mod+A"),
        ("explorer.toggleHidden", "Mod+H"),
        ("explorer.rename", "F2"),
        ("explorer.preview", "Space"),
        ("explorer.undo", "Mod+Z"),
        ("explorer.redo", "Mod+Shift+Z"),
        ("explorer.redoAlt", "Mod+Y"),
        ("explorer.trash", "Delete"),
        ("explorer.deletePermanent", "Shift+Delete"),
        ("explorer.openSystemTerminal", "Mod+`"),
        // View / navigation
        ("explorer.goBack", go_back),
        ("explorer.goForward", go_forward),
        ("explorer.focusSearch", "Mod+F"),
        ("explorer.switchPane", "F6"),
        // View and listing commands that had a menu row but no binding.
        ("explorer.newFolder", "Mod+Shift+N"),
        ("explorer.properties", "Alt+Return"),
        ("explorer.refresh", "F5"),
        ("explorer.toggleSplit", "Mod+\\"),
        ("explorer.displayOptions", "Mod+Alt+V"),
        ("explorer.filters", "Mod+Alt+F"),
        // The three view modes are a rebindable trio now: the shell used to
        // test Ctrl+1/2/3 itself, which kept them out of settings and left the
        // command palette with an empty hint.
        ("explorer.viewList", "Mod+1"),
        ("explorer.viewGrid", "Mod+2"),
        ("explorer.viewColumn", "Mod+3"),
        // §6.2: the grid's zoom has four inputs — Ctrl + wheel, a pinch, these
        // two chords and the −/+ buttons beside the scroll field. They are
        // actions rather than fixed keys so a user can move them like every
        // other binding, and an empty value still means "unbound".
        ("explorer.zoomIn", "Mod+="),
        ("explorer.zoomOut", "Mod+-"),
        // Rows that used to be menu-only. Only "copy path" gets a chord of its
        // own (the one Windows Explorer trained people to use); the rest are
        // bindable from settings, and an empty string means "unbound".
        ("explorer.copyPath", "Mod+Shift+C"),
        ("explorer.copyName", ""),
        ("explorer.openWith", ""),
        ("explorer.compressZip", ""),
        ("explorer.extractHere", ""),
        ("explorer.measureSize", "Mod+Shift+S"),
        ("explorer.compareHashes", ""),
        ("explorer.duplicate", ""),
        ("explorer.createShortcut", ""),
        ("explorer.moveTo", ""),
        ("explorer.bulkRename", ""),
        ("explorer.cycleView", ""),
        ("explorer.toggleSizeUnits", ""),
        ("explorer.toggleFlatten", "Mod+Shift+B"),
        ("explorer.toggleShelf", ""),
        ("explorer.findDuplicates", ""),
        // G-9: an explicit one-shot `cd` into the active tab's folder, sent
        // to the embedded terminal as keyboard input. Unbound by default —
        // the user decides when the panel's button deserves a chord.
        ("explorer.terminalJumpFolder", ""),
        ("explorer.analyzeSpace", ""),
        ("explorer.compareDirectories", ""),
        ("explorer.compareFiles", ""),
        ("explorer.toggleSyncBrowsing", ""),
        ("explorer.toggleTreeInList", ""),
        ("explorer.toggleTabLock", ""),
        ("explorer.manageWorkspaces", ""),
        ("explorer.selectPattern", ""),
        ("explorer.selectSameExtension", ""),
        ("explorer.selectFilesOnly", ""),
        ("explorer.selectDirsOnly", ""),
    ];
    entries
        .into_iter()
        .map(|(id, binding)| (id.to_owned(), binding.to_owned()))
        .collect()
}

#[derive(Default)]
struct RegistryInner {
    config_dir: Option<PathBuf>,
    settings: AppSettings,
}

static REGISTRY: LazyLock<Mutex<RegistryInner>> =
    LazyLock::new(|| Mutex::new(RegistryInner::default()));

/// Loads persisted settings. Called once from app setup; safe to call again.
/// A missing file yields defaults; a corrupt file is reported but still falls
/// back to defaults so a bad hand-edit cannot brick startup.
pub fn init() -> Result<(), FileSystemError> {
    let config_dir = crate::paths::config_dir()?;

    let mut registry = REGISTRY.lock().expect("settings registry poisoned");
    registry.config_dir = Some(config_dir.clone());
    registry.settings = read_settings_file(&settings_path(&config_dir)).unwrap_or_default();
    Ok(())
}

/// Returns the in-memory settings (normalized on load).
pub fn load_settings() -> Result<AppSettings, FileSystemError> {
    let registry = REGISTRY.lock().expect("settings registry poisoned");
    Ok(registry.settings.clone())
}

/// Normalizes, stores, and persists the given settings, returning the
/// normalized document so the frontend converges on exactly what is on disk.
pub fn save_settings(settings: AppSettings) -> Result<AppSettings, FileSystemError> {
    let normalized = normalize(settings);
    let mut registry = REGISTRY.lock().expect("settings registry poisoned");
    registry.settings = normalized.clone();
    persist_locked(&mut registry)?;
    Ok(normalized)
}

/// Updates only the cached default-file-manager flag (used by the shell after a
/// successful set/unset) and persists it.
pub fn set_default_file_manager_cache(is_default: bool) -> Result<(), FileSystemError> {
    let mut registry = REGISTRY.lock().expect("settings registry poisoned");
    registry.settings.default_file_manager.is_default = is_default;
    persist_locked(&mut registry)
}

fn persist_locked(registry: &mut RegistryInner) -> Result<(), FileSystemError> {
    let Some(config_dir) = registry.config_dir.clone() else {
        return Err(FileSystemError::Internal(
            "settings.not_initialized".to_string(),
        ));
    };

    fs::create_dir_all(&config_dir)?;
    let contents = toml_to_string(&registry.settings)?;
    write_atomic(&settings_path(&config_dir), contents.as_bytes())
}

fn toml_to_string(settings: &AppSettings) -> Result<String, FileSystemError> {
    toml::to_string_pretty(settings)
        .map_err(|error| FileSystemError::Internal(format!("settings.save_failed: {error}")))
}

fn settings_path(config_dir: &Path) -> PathBuf {
    config_dir.join(SETTINGS_FILE_NAME)
}

/// The settings document's path, for a shell that wants to show it.
pub fn settings_file() -> Result<PathBuf, FileSystemError> {
    Ok(settings_path(&crate::paths::config_dir()?))
}

/// Reads `settings.toml` directly from disk without requiring `init()`.
/// Used by startup checks that run before `QGuiApplication` exists.
pub fn load_settings_from_disk() -> Result<AppSettings, FileSystemError> {
    read_settings_file(&settings_file()?)
}

fn read_settings_file(path: &Path) -> Result<AppSettings, FileSystemError> {
    match fs::read_to_string(path) {
        Ok(contents) => {
            let parsed: AppSettings = toml::from_str(&contents).map_err(|error| {
                FileSystemError::Internal(format!("settings.parse_failed: {error}"))
            })?;
            Ok(normalize(parsed))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(AppSettings::default()),
        Err(error) => Err(error.into()),
    }
}

/// Fills defaults for absent shortcut ids, drops unknown ids, and clamps
/// terminal typography into usable ranges.
fn normalize(mut settings: AppSettings) -> AppSettings {
    settings.shortcuts = normalize_shortcuts(settings.shortcuts);
    settings.terminal = normalize_terminal(settings.terminal);
    settings.fonts = normalize_fonts(settings.fonts);
    settings.actions = normalize_actions(settings.actions);
    settings.templates = normalize_templates(settings.templates);
    settings.explorer = normalize_explorer(settings.explorer);
    if !["parallel", "same_drive_serial", "serial"].contains(&settings.transfer.queue_mode.as_str())
    {
        settings.transfer.queue_mode = "parallel".to_owned();
    }
    if !["system", "light", "dark"].contains(&settings.theme.as_str()) {
        settings.theme = "system".to_string();
    }
    if !["system", "brand", "custom"].contains(&settings.accent.as_str()) {
        settings.accent = "brand".to_string();
    }
    if !LANGUAGES.contains(&settings.language.as_str()) {
        settings.language = "system".to_string();
    }
    if !["mica", "mica-alt", "acrylic", "none"].contains(&settings.window_material.as_str()) {
        settings.window_material = "none".to_string();
    }
    settings
}

/// Keeps only usable actions: an id, a name and a command, one entry per id,
/// a known selection mode, and extensions stored without their dot.
fn normalize_actions(raw: Vec<CustomAction>) -> Vec<CustomAction> {
    let mut seen = std::collections::HashSet::new();
    let mut normalized = Vec::with_capacity(raw.len());
    for action in raw {
        let id = action.id.trim().to_owned();
        let name = action.name.trim().to_owned();
        let command = action.command.trim().to_owned();
        if id.is_empty() || name.is_empty() || command.is_empty() || !seen.insert(id.clone()) {
            continue;
        }
        let selection = match action.selection.trim() {
            "file" => "file",
            "directory" => "directory",
            "multiple" => "multiple",
            _ => "any",
        };
        let extensions = action
            .extensions
            .iter()
            .map(|extension| {
                extension
                    .trim()
                    .trim_start_matches('.')
                    .to_ascii_lowercase()
            })
            .filter(|extension| !extension.is_empty())
            .collect();
        let categories = action
            .categories
            .iter()
            .map(|category| category.trim().to_ascii_lowercase())
            .filter(|category| {
                [
                    "image",
                    "video",
                    "audio",
                    "archive",
                    "code",
                    "text",
                    "document",
                    "spreadsheet",
                    "presentation",
                    "pdf",
                    "font",
                    "executable",
                    "folder",
                    "link",
                    "file",
                ]
                .contains(&category.as_str())
            })
            .collect();
        let placement = match action.placement.trim().to_ascii_lowercase().as_str() {
            "top" => "top",
            "inline" => "inline",
            _ => "submenu",
        };
        normalized.push(CustomAction {
            id,
            name,
            command,
            args: action
                .args
                .into_iter()
                .filter(|argument| !argument.trim().is_empty())
                .collect(),
            platforms: action
                .platforms
                .into_iter()
                .map(|platform| platform.trim().to_ascii_lowercase())
                .filter(|platform| ["windows", "linux", "macos"].contains(&platform.as_str()))
                .collect(),
            selection: selection.to_owned(),
            extensions,
            categories,
            placement: placement.to_owned(),
            glyph: action.glyph.trim().to_owned(),
            terminal: action.terminal,
        });
    }
    normalized
}

fn normalize_shortcuts(raw: HashMap<String, String>) -> HashMap<String, String> {
    let mut normalized = default_shortcuts();
    for (id, binding) in raw {
        // Only known action ids are honored; an empty string is a valid
        // "unbound" value and is preserved as-is.
        if normalized.contains_key(&id) {
            normalized.insert(id, binding);
        }
    }
    normalized
}

fn normalize_terminal(terminal: TerminalSettings) -> TerminalSettings {
    let font_size = terminal.font_size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
    let line_height = terminal.line_height.clamp(MIN_LINE_HEIGHT, MAX_LINE_HEIGHT);
    // A partial palette would mis-color the terminal; drop it unless complete.
    let ansi_colors = terminal
        .ansi_colors
        .and_then(|colors| (colors.len() == ANSI_PALETTE_LEN).then_some(colors));
    TerminalSettings {
        font_size,
        line_height,
        font_family: terminal.font_family,
        ansi_colors,
    }
}

/// Trims both family names and turns an empty string into `None`, so a file
/// written by hand cannot ask for a family called " ". The length cap keeps a
/// pathological document from putting a paragraph in the chrome.
fn normalize_fonts(fonts: FontSettings) -> FontSettings {
    let clean = |family: Option<String>| {
        family
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty() && name.chars().count() <= 128)
    };
    FontSettings {
        ui_family: clean(fonts.ui_family),
        mono_family: clean(fonts.mono_family),
    }
}

/// A blank template directory means the default, not the current directory.
fn normalize_templates(templates: TemplateSettings) -> TemplateSettings {
    TemplateSettings {
        directory: templates
            .directory
            .map(|directory| directory.trim().to_owned())
            .filter(|directory| !directory.is_empty()),
    }
}

fn normalize_explorer(mut explorer: ExplorerSettings) -> ExplorerSettings {
    let check = |value: &mut String, allowed: &[&str], default: &str| {
        if !allowed.contains(&value.as_str()) {
            *value = default.to_owned();
        }
    };
    check(&mut explorer.view_mode, VIEW_MODES, "list");
    check(&mut explorer.density, DENSITIES, "comfortable");
    check(&mut explorer.sort_key, SORT_KEYS, "name");
    check(&mut explorer.sort_order, SORT_ORDERS, "asc");
    check(&mut explorer.folder_order, FOLDER_ORDERS, "foldersFirst");
    check(&mut explorer.group_key, GROUP_KEYS, "");
    check(&mut explorer.group_date, GROUP_DATES, "month");
    check(&mut explorer.icon_style, ICON_STYLES, "themed");
    check(&mut explorer.kind_filter, KIND_FILTERS, "all");
    check(&mut explorer.modified_filter, MODIFIED_FILTERS, "any");
    check(&mut explorer.size_filter, SIZE_FILTERS, "any");
    check(&mut explorer.size_units, SIZE_UNITS, "binary");
    check(&mut explorer.grid_thumb, GRID_THUMBS, "portrait");
    check(&mut explorer.motion_scheme, MOTION_SCHEMES, "expressive");
    check(&mut explorer.timestamp_format, TIMESTAMP_FORMATS, "relative");
    check(&mut explorer.new_tab_target, NEW_TAB_TARGETS, "current");
    check(&mut explorer.typing_action, TYPING_ACTIONS, "jump");

    explorer.columns = sanitize_columns(&explorer.columns);
    explorer.column_widths = sanitize_column_widths(&explorer.column_widths);
    explorer.name_filter = sanitize_name_filter(&explorer.name_filter);
    explorer.toolbar_extras = sanitize_toolbar_extras(&explorer.toolbar_extras);
    explorer.background_dim = explorer.background_dim.clamp(0, 90);
    explorer.search_history.truncate(SEARCH_HISTORY_LIMIT);
    explorer.recent_file_extensions.truncate(RECENT_EXTENSIONS_LIMIT);
    explorer
        .saved_searches
        .retain(|entry| !entry.query.trim().is_empty() && !entry.name.trim().is_empty());
    explorer.saved_searches.truncate(SAVED_SEARCH_LIMIT);
    explorer
}

/// Points the store at `config_dir` and reloads from disk, without an app
/// handle. Test-only.
#[cfg(test)]
pub(crate) fn use_config_dir_for_tests(config_dir: PathBuf) -> Result<(), FileSystemError> {
    let mut registry = REGISTRY.lock().expect("settings registry poisoned");
    registry.config_dir = Some(config_dir.clone());
    registry.settings = read_settings_file(&settings_path(&config_dir)).unwrap_or_default();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static TEST_COUNTER: AtomicU32 = AtomicU32::new(0);

    /// The registry is a process-wide static, so tests that point it at a temp
    /// dir and read/write the file must not overlap. Hold this guard for the
    /// whole body of any such test. Poisoning is recovered (a panicking test
    /// must not cascade into the others).
    static TEST_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

    fn lock() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn temp_config_dir() -> PathBuf {
        let unique = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("dae-settings-test-{}-{unique}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp config dir");
        dir
    }

    /// The default shortcut ids must match the frontend registry exactly.
    #[test]
    fn default_shortcut_ids_are_stable() {
        let ids = default_shortcuts();
        let expected = [
            "app.commandBar",
            "app.pathJump",
            "app.toggleTerminal",
            "app.openSettings",
            "explorer.clearSelection",
            "explorer.copy",
            "explorer.cut",
            "explorer.paste",
            "explorer.selectAll",
            "explorer.toggleHidden",
            "explorer.rename",
            "explorer.preview",
            "explorer.undo",
            "explorer.redo",
            "explorer.redoAlt",
            "explorer.trash",
            "explorer.deletePermanent",
            "explorer.openSystemTerminal",
            "explorer.goBack",
            "explorer.goForward",
            "explorer.focusSearch",
            "explorer.switchPane",
            "app.newWindow",
            "app.newTab",
            "app.closeTab",
            "app.reopenTab",
            "app.nextTab",
            "app.previousTab",
            "app.toggleSidebar",
            "app.toggleInspector",
            "explorer.newFolder",
            "explorer.properties",
            "explorer.refresh",
            "explorer.toggleSplit",
            "explorer.displayOptions",
            "explorer.filters",
            "explorer.viewList",
            "explorer.viewGrid",
            "explorer.viewColumn",
            "explorer.zoomIn",
            "explorer.zoomOut",
            "explorer.copyPath",
            "explorer.copyName",
            "explorer.openWith",
            "explorer.compressZip",
            "explorer.extractHere",
            "explorer.measureSize",
            "explorer.compareHashes",
            "explorer.duplicate",
            "explorer.createShortcut",
            "explorer.moveTo",
            "explorer.bulkRename",
            "explorer.cycleView",
            "explorer.toggleSizeUnits",
            "explorer.toggleFlatten",
            "explorer.toggleShelf",
            "explorer.findDuplicates",
            "explorer.terminalJumpFolder",
            "explorer.analyzeSpace",
            "explorer.compareDirectories",
            "explorer.compareFiles",
            "explorer.toggleSyncBrowsing",
            "explorer.toggleTreeInList",
            "explorer.toggleTabLock",
            "explorer.manageWorkspaces",
            "explorer.selectPattern",
            "explorer.selectSameExtension",
            "explorer.selectFilesOnly",
            "explorer.selectDirsOnly",
        ];
        assert_eq!(ids.len(), expected.len(), "shortcut count drifted");
        for id in expected {
            assert!(ids.contains_key(id), "missing shortcut id: {id}");
        }
    }

    #[test]
    fn sanitize_columns_preserves_builtins_and_valid_custom_ids() {
        let input = "modified,type,bogus,ext:alpha.lines,ext:BAD,ext:alpha.lines,ext:a..b,ext:beta.words,size";
        assert_eq!(
            sanitize_columns(input),
            "type,size,modified,ext:alpha.lines,ext:beta.words"
        );

        let mut many = String::from("size");
        for idx in 0..20 {
            many.push_str(&format!(",ext:p{idx}.col"));
        }
        let result = sanitize_columns(&many);
        let parts: Vec<&str> = result.split(',').collect();
        assert_eq!(parts[0], "size");
        assert_eq!(parts.len(), 17);
        assert_eq!(parts[16], "ext:p15.col");
    }

    #[test]
    fn round_trips_through_toml() {
        let _guard = lock();
        let dir = temp_config_dir();
        use_config_dir_for_tests(dir.clone()).expect("init");

        let mut settings = AppSettings::default();
        settings
            .shortcuts
            .insert("explorer.copy".to_string(), "Mod+Shift+C".to_string());
        settings.terminal.font_size = 16;
        settings.terminal.font_family = Some("JetBrains Mono".to_string());
        settings.theme = "dark".to_string();
        settings.accent = "brand".to_string();
        settings.language = "en".to_string();
        settings.blur = false;
        settings.window_material = "acrylic".to_string();
        settings.system_titlebar = true;
        settings.shell_first = false;
        settings.fonts.ui_family = Some("Google Sans Flex".to_string());
        settings.fonts.mono_family = Some("Google Sans Code".to_string());
        settings.transfer.preserve_metadata = false;

        let saved = save_settings(settings.clone()).expect("save");
        assert_eq!(saved.terminal.font_size, 16);
        assert_eq!(saved.theme, "dark");
        assert_eq!(saved.accent, "brand");
        assert_eq!(saved.language, "en");
        assert!(!saved.blur);
        assert_eq!(saved.window_material, "acrylic");
        assert!(saved.system_titlebar);
        assert!(!saved.shell_first);
        assert_eq!(saved.fonts.ui_family.as_deref(), Some("Google Sans Flex"));
        assert_eq!(saved.fonts.mono_family.as_deref(), Some("Google Sans Code"));
        assert!(!saved.transfer.preserve_metadata);
        assert!(settings_path(&dir).exists(), "settings.toml written");

        use_config_dir_for_tests(dir.clone()).expect("reload");
        let loaded = load_settings().expect("load");
        assert_eq!(loaded, saved);
        assert_eq!(loaded.shortcuts["explorer.copy"], "Mod+Shift+C");
        assert_eq!(
            loaded.terminal.font_family.as_deref(),
            Some("JetBrains Mono")
        );

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn partial_file_fills_defaults_and_drops_unknown_ids() {
        let _guard = lock();
        let dir = temp_config_dir();
        fs::write(
            settings_path(&dir),
            "[terminal]\nfontSize = 15\n\n[shortcuts]\n\"explorer.copy\" = \"\"\n\"bogus.id\" = \"Mod+Q\"\n",
        )
        .expect("write partial file");

        use_config_dir_for_tests(dir.clone()).expect("init");
        let loaded = load_settings().expect("load");

        assert_eq!(loaded.shortcuts["explorer.copy"], "");
        assert!(!loaded.shortcuts.contains_key("bogus.id"));
        assert_eq!(loaded.shortcuts["app.commandBar"], "Mod+K");
        assert_eq!(loaded.terminal.font_size, 15);
        assert_eq!(loaded.terminal.line_height, 1.2);
        assert_eq!(loaded.terminal.font_family, None);
        assert!(
            loaded.transfer.preserve_metadata,
            "older files keep full metadata"
        );
        assert_eq!(loaded.fonts.ui_family, None);
        assert_eq!(loaded.fonts.mono_family, None);
        assert_eq!(loaded.theme, "system");
        assert_eq!(loaded.accent, "brand");
        assert_eq!(loaded.language, "system");
        assert!(!loaded.blur);
        assert_eq!(loaded.window_material, "none");
        assert!(!loaded.system_titlebar);
        assert!(!loaded.explorer.restore_session);
        // Absent means the shell-first window is on: the setting was added on by
        // default, so an older document must not silently turn it off.
        assert!(loaded.shell_first);

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn invalid_appearance_values_fall_back_independently() {
        let _guard = lock();
        let dir = temp_config_dir();
        fs::write(
            settings_path(&dir),
            "theme = \"sepia\"\naccent = \"brand\"\nlanguage = \"tlh\"\nwindowMaterial = \"vibrancy\"\n",
        )
        .expect("write appearance settings");

        use_config_dir_for_tests(dir.clone()).expect("init");
        let loaded = load_settings().expect("load");
        assert_eq!(loaded.theme, "system");
        assert_eq!(loaded.accent, "brand");
        assert_eq!(loaded.language, "system");
        assert_eq!(loaded.window_material, "none");

        fs::remove_dir_all(&dir).ok();
    }

    /// Old configs may still contain removed keys such as `warmTabPool`; loading
    /// must ignore unknown fields without failing.
    #[test]
    fn ignores_legacy_warm_tab_pool_key() {
        let _guard = lock();
        let dir = temp_config_dir();

        fs::write(
            settings_path(&dir),
            "warmTabPool = false\n[terminal]\nfontSize = 12\n",
        )
        .expect("write legacy");
        use_config_dir_for_tests(dir.clone()).expect("init");
        let loaded = load_settings().expect("load");
        assert_eq!(loaded.terminal.font_size, 12);

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn blank_font_names_fall_back_to_the_bundled_faces() {
        let _guard = lock();
        let dir = temp_config_dir();
        use_config_dir_for_tests(dir.clone()).expect("init");

        let mut settings = AppSettings::default();
        settings.fonts.ui_family = Some("   ".to_string());
        settings.fonts.mono_family = Some("  Google Sans Code  ".to_string());

        let saved = save_settings(settings).expect("save");
        assert_eq!(saved.fonts.ui_family, None);
        assert_eq!(saved.fonts.mono_family.as_deref(), Some("Google Sans Code"));

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn clamps_out_of_range_terminal_values() {
        let _guard = lock();
        let dir = temp_config_dir();
        use_config_dir_for_tests(dir.clone()).expect("init");

        let mut settings = AppSettings::default();
        settings.terminal.font_size = 200;
        settings.terminal.line_height = 99.0;
        settings.terminal.ansi_colors = Some(vec!["#000000".to_string(); 3]);

        let saved = save_settings(settings).expect("save");
        assert_eq!(saved.terminal.font_size, MAX_FONT_SIZE);
        assert_eq!(saved.terminal.line_height, MAX_LINE_HEIGHT);
        assert_eq!(saved.terminal.ansi_colors, None);

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn normalizes_custom_action_categories_and_placement() {
        let _guard = lock();
        let dir = temp_config_dir();
        use_config_dir_for_tests(dir.clone()).expect("init");

        let mut settings = AppSettings::default();
        settings.actions = vec![CustomAction {
            id: "optimize-img".to_owned(),
            name: "Optimize Image".to_owned(),
            command: "optipng".to_owned(),
            args: vec!["%f".to_owned()],
            platforms: vec![],
            selection: "file".to_owned(),
            extensions: vec![".PNG".to_owned(), "jpg".to_owned()],
            categories: vec![" Image ".to_owned(), "bogus".to_owned()],
            placement: "TOP".to_owned(),
            glyph: " image ".to_owned(),
            terminal: true,
        }];

        let saved = save_settings(settings).expect("save");
        let loaded = load_settings().expect("load");
        assert_eq!(saved, loaded);
        assert_eq!(loaded.actions[0].extensions, vec!["png", "jpg"]);
        assert_eq!(loaded.actions[0].categories, vec!["image"]);
        assert_eq!(loaded.actions[0].placement, "top");
        assert_eq!(loaded.actions[0].glyph, "image");
        assert!(loaded.actions[0].terminal);

        fs::remove_dir_all(&dir).ok();
    }
}
