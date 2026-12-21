//! The explorer's display preferences: how a listing is arranged.
//!
//! The Tauri shell kept these in `localStorage` (see
//! `src/features/explorer/preferences.ts`); the Qt shell has no web storage, so
//! the same choices live in a small document next to the other dae profile
//! files. Only this shell reads it — the React shell's atoms stay its own —
//! which is why the file is named after the shell rather than the app.
//!
//! One process-wide singleton, because two windows must agree: sorting one
//! listing by size is a statement about the user's preference, not about that
//! window. `DirectoryListModel` owns the actual ordering and filtering; this
//! object is only the source of truth QML binds to and writes back.

use std::collections::BTreeMap;
use std::path::PathBuf;

use qtbridge::{QmlElement, qobject};

const FILE_NAME: &str = "explorer-qt.ini";
/// Per-directory layouts live beside the global document rather than in it:
/// the global file stays a readable list of defaults, and the map that grows
/// to the LRU cap is one TOML table of tables.
const VIEWS_FILE_NAME: &str = "views-qt.toml";
/// Entries kept before the oldest is evicted. 512 covers a year of daily
/// folders without an unbounded document.
const MAX_STORED_VIEWS: usize = 512;
/// Queries kept in the search field's history.
const SEARCH_HISTORY_LIMIT: usize = 20;
/// Named searches kept on disk. Well past what the sidebar section shows;
/// the list scrolls, and the cap only stops an unbounded document.
const SAVED_SEARCH_LIMIT: usize = 40;
/// Column ids the list view knows. A stored id outside this set is ignored,
/// so removing a column from a future build cannot leave a hole.
const COLUMN_IDS: &[&str] = &["type", "size", "modified", "created", "tags"];

const VIEW_MODES: &[&str] = &["list", "grid", "column"];
const MOTION_SCHEMES: &[&str] = &["expressive", "standard"];
const DENSITIES: &[&str] = &["compact", "comfortable", "spacious"];
const SORT_KEYS: &[&str] = &["name", "modified", "created", "type", "size", "path", "tag"];
const FOLDER_ORDERS: &[&str] = &["foldersFirst", "filesFirst", "mixed"];
const GROUP_KEYS: &[&str] = &["", "name", "modified", "created", "size", "type", "tag"];
const GROUP_DATES: &[&str] = &["year", "month", "day"];
const SORT_ORDERS: &[&str] = &["asc", "desc"];
const ICON_STYLES: &[&str] = &["themed", "system"];
const KIND_FILTERS: &[&str] = &["all", "folders", "files", "images"];
const MODIFIED_FILTERS: &[&str] = &["any", "today", "week", "month"];
const SIZE_FILTERS: &[&str] = &["any", "small", "medium", "large"];
/// `binary` prints KiB/MiB (the 1024 divisor); `decimal` prints KB/MB.
const SIZE_UNITS: &[&str] = &["binary", "decimal"];
/// Grid thumbnail box: 3:4 portrait (the default) or 1:1.
const GRID_THUMBS: &[&str] = &["portrait", "square"];
const TIMESTAMP_FORMATS: &[&str] = &["relative", "absolute"];
const NEW_TAB_TARGETS: &[&str] = &["current", "home", "overview"];
const TYPING_ACTIONS: &[&str] = &["jump", "filter"];
const TOOLBAR_EXTRA_IDS: &[&str] = &["newFolder", "split", "terminal", "copyPath", "hidden"];

/// One named search: the query and everything the bar needs to re-run it
/// exactly as it ran. Every field but `id`, `name` and `query` is optional in
/// the document, so a hand edit that drops one falls back to the default.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct SavedSearch {
    id: String,
    name: String,
    query: String,
    /// `name` or `content`.
    mode: String,
    /// `current`, `favorites`, `recent` or `volumes`.
    scope: String,
    /// The content-search type chip (`all`, `doc`, …).
    type_id: String,
    /// The listing's kind/modified/size buckets, which the name search reuses.
    kind: String,
    modified: String,
    size: String,
    regex: bool,
    case_sensitive: bool,
    /// The content-search glob list.
    filter: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct StoredPrefs {
    view_mode: String,
    density: String,
    sort_key: String,
    sort_order: String,
    folder_order: String,
    group_key: String,
    group_date: String,
    icon_style: String,
    icon_size: i32,
    row_thumbnails: bool,
    show_extensions: bool,
    columns: String,
    column_widths: String,
    show_hidden_files: bool,
    kind_filter: String,
    modified_filter: String,
    size_filter: String,
    name_filter: String,
    size_units: String,
    grid_thumb: String,
    restore_session: bool,
    hidden_home_sections: String,
    folded_sidebar_sections: String,
    split_enabled: bool,
    tree_in_list: bool,
    sync_browsing: bool,
    reduce_motion: bool,
    motion_scheme: String,
    sync_layout: bool,
    adaptive_layout: bool,
    preview_width: i32,
    sidebar_width: i32,
    terminal_height: i32,
    terminal_shell: String,
    terminal_profile: String,
    copy_on_select: bool,
    toolbar_leading: String,
    toolbar_trailing: String,
    toolbar_extras: String,
    background_image: String,
    background_dim: i32,
    single_click_open: bool,
    /// Use the OS property sheet instead of the in-app dialog when the user
    /// opens "Properties". Windows only; off by default so the built-in sheet
    /// (hashes, signature, ACL) stays the default path.
    native_properties: bool,
    confirm_trash: bool,
    confirm_delete: bool,
    timestamp_format: String,
    new_tab_target: String,
    typing_action: String,
    search_history: Vec<String>,
    saved_searches: Vec<SavedSearch>,
    /// Linux only: ask Qt Quick to use the Vulkan RHI backend
    /// (`QSG_RHI_BACKEND=vulkan`, set before `QGuiApplication` exists).
    /// Off by default; read once at startup, so toggling needs a restart.
    vulkan_rhi: bool,
    /// Linux only: list rows from `d_type` first and fill metadata in a
    /// background worker. Off by default (~20% more process CPU for only a
    /// small wall-clock gain); applies to directories loaded afterwards.
    lazy_metadata: bool,
    /// Paint selected list rows with one scene-graph vertex-colour layer
    /// instead of one QML `Rectangle` per recycled delegate (P6 optional GPU
    /// path). Off by default; the QML plate remains the fallback.
    gpu_row_layer: bool,
}

impl Default for StoredPrefs {
    fn default() -> Self {
        Self {
            view_mode: "list".to_owned(),
            density: "comfortable".to_owned(),
            sort_key: "name".to_owned(),
            sort_order: "asc".to_owned(),
            folder_order: "foldersFirst".to_owned(),
            group_key: String::new(),
            group_date: "month".to_owned(),
            // The shell draws as one object: arc, type and state all in the same
            // ink, with colour reserved for the signal and the git badges. A
            // column of full-colour shell icons broke that on the first screen.
            // The desktop's own icons stay one menu click away.
            icon_style: "themed".to_owned(),
            icon_size: 38,
            row_thumbnails: false,
            show_extensions: true,
            columns: "type,size,modified".to_owned(),
            column_widths: "104,88,150,150,120".to_owned(),
            // The app has always listed hidden entries; the toggle is for
            // people who want the classic hidden-by-default reading.
            show_hidden_files: true,
            kind_filter: "all".to_owned(),
            modified_filter: "any".to_owned(),
            size_filter: "any".to_owned(),
            name_filter: String::new(),
            size_units: "binary".to_owned(),
            grid_thumb: "portrait".to_owned(),
            restore_session: true,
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
            vulkan_rhi: false,
            lazy_metadata: false,
            gpu_row_layer: false,
        }
    }
}

impl StoredPrefs {
    fn read(path: &PathBuf) -> Self {
        let Ok(contents) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        let mut prefs = Self::default();
        prefs.apply_document(&contents);
        prefs
    }

    fn apply_document(&mut self, contents: &str) {
        let fields: BTreeMap<&str, &str> = contents
            .lines()
            .filter_map(|line| {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    return None;
                }
                line.split_once('=')
                    .map(|(key, value)| (key.trim(), value.trim()))
            })
            .collect();

        let string = |key: &str, allowed: &[&str], target: &mut String| {
            if let Some(value) = fields.get(key)
                && allowed.contains(value)
            {
                *target = (*value).to_owned();
            }
        };
        let number = |key: &str, target: &mut i32| {
            if let Some(value) = fields.get(key)
                && let Ok(parsed) = value.parse::<i32>()
            {
                *target = parsed;
            }
        };
        let boolean = |key: &str, target: &mut bool| match fields.get(key).copied() {
            Some("true") => *target = true,
            Some("false") => *target = false,
            _ => {}
        };

        string("viewMode", VIEW_MODES, &mut self.view_mode);
        string("density", DENSITIES, &mut self.density);
        string("sortKey", SORT_KEYS, &mut self.sort_key);
        string("sortOrder", SORT_ORDERS, &mut self.sort_order);
        string("folderOrder", FOLDER_ORDERS, &mut self.folder_order);
        string("groupKey", GROUP_KEYS, &mut self.group_key);
        string("groupDate", GROUP_DATES, &mut self.group_date);
        // migrated: the old boolean only carried "files first" as `false`,
        // and only when the enum key is absent (a first run after upgrading).
        if !fields.contains_key("folderOrder") && fields.get("foldersFirst") == Some(&"false") {
            self.folder_order = "mixed".to_owned();
        }
        string("iconStyle", ICON_STYLES, &mut self.icon_style);
        number("iconSize", &mut self.icon_size);
        boolean("rowThumbnails", &mut self.row_thumbnails);
        boolean("showExtensions", &mut self.show_extensions);
        if let Some(value) = fields.get("columns") {
            self.columns = sanitize_columns(value);
        }
        if let Some(value) = fields.get("columnWidths") {
            self.column_widths = sanitize_widths(value);
        }
        boolean("showHiddenFiles", &mut self.show_hidden_files);
        string("kindFilter", KIND_FILTERS, &mut self.kind_filter);
        string(
            "modifiedFilter",
            MODIFIED_FILTERS,
            &mut self.modified_filter,
        );
        string("sizeFilter", SIZE_FILTERS, &mut self.size_filter);
        // Free text: what the filter menu's name box typed. An empty value
        // means "no name filter"; the cap keeps a held key from writing a
        // paragraph into the document.
        if let Some(value) = fields.get("nameFilter") {
            self.name_filter = sanitize_name_filter(value);
        }
        string("sizeUnits", SIZE_UNITS, &mut self.size_units);
        string("gridThumb", GRID_THUMBS, &mut self.grid_thumb);
        boolean("restoreSession", &mut self.restore_session);
        boolean("vulkanRhi", &mut self.vulkan_rhi);
        boolean("lazyMetadata", &mut self.lazy_metadata);
        boolean("gpuRowLayer", &mut self.gpu_row_layer);
        if let Some(value) = fields.get("hiddenHomeSections") {
            self.hidden_home_sections = (*value).to_owned();
        }
        if let Some(value) = fields.get("foldedSidebarSections") {
            self.folded_sidebar_sections = (*value).to_owned();
        }
        boolean("splitEnabled", &mut self.split_enabled);
        boolean("treeInList", &mut self.tree_in_list);
        boolean("syncBrowsing", &mut self.sync_browsing);
        boolean("reduceMotion", &mut self.reduce_motion);
        string("motionScheme", MOTION_SCHEMES, &mut self.motion_scheme);
        boolean("syncLayout", &mut self.sync_layout);
        boolean("adaptiveLayout", &mut self.adaptive_layout);
        number("previewWidth", &mut self.preview_width);
        number("sidebarWidth", &mut self.sidebar_width);
        number("terminalHeight", &mut self.terminal_height);
        // Free text, unlike the enumerated preferences above: any executable
        // name or path is valid, and an empty value means "the platform guess".
        if let Some(value) = fields.get("terminalShell") {
            self.terminal_shell = (*value).to_owned();
        }
        if let Some(value) = fields.get("terminalProfile") {
            self.terminal_profile = (*value).to_owned();
        }
        boolean("copyOnSelect", &mut self.copy_on_select);
        // Free text: the shell's own model normalizes ids, and an image path
        // is whatever the file dialog handed over.
        if let Some(value) = fields.get("toolbarLeading") {
            self.toolbar_leading = (*value).to_owned();
        }
        if let Some(value) = fields.get("toolbarTrailing") {
            self.toolbar_trailing = (*value).to_owned();
        }
        if let Some(value) = fields.get("toolbarExtras") {
            self.toolbar_extras = sanitize_toolbar_extras(value);
        }
        if let Some(value) = fields.get("backgroundImage") {
            self.background_image = (*value).to_owned();
        }
        if let Some(value) = fields.get("backgroundDim")
            && let Ok(parsed) = value.parse::<i32>()
        {
            self.background_dim = parsed.clamp(0, 90);
        }
        boolean("singleClickOpen", &mut self.single_click_open);
        boolean("nativeProperties", &mut self.native_properties);
        boolean("confirmTrash", &mut self.confirm_trash);
        boolean("confirmDelete", &mut self.confirm_delete);
        string("timestampFormat", TIMESTAMP_FORMATS, &mut self.timestamp_format);
        string("newTabTarget", NEW_TAB_TARGETS, &mut self.new_tab_target);
        string("typingAction", TYPING_ACTIONS, &mut self.typing_action);
        if let Some(value) = fields.get("searchHistory") {
            self.search_history = serde_json::from_str(value).unwrap_or_default();
            self.search_history.truncate(SEARCH_HISTORY_LIMIT);
        }
        if let Some(value) = fields.get("savedSearches") {
            let mut saved: Vec<SavedSearch> = serde_json::from_str(value).unwrap_or_default();
            // An entry without a name or a query can never be shown or run, so
            // it is dropped on the way in instead of being filtered by every
            // reader.
            saved.retain(|entry| !entry.query.trim().is_empty() && !entry.name.trim().is_empty());
            saved.truncate(SAVED_SEARCH_LIMIT);
            self.saved_searches = saved;
        }
    }

    fn document(&self) -> String {
        let mut out = String::new();
        out.push_str("# dae Qt shell explorer preferences\n");
        let write = |out: &mut String, key: &str, value: &str| {
            out.push_str(key);
            out.push('=');
            out.push_str(value);
            out.push('\n');
        };
        write(&mut out, "viewMode", &self.view_mode);
        write(&mut out, "density", &self.density);
        write(&mut out, "sortKey", &self.sort_key);
        write(&mut out, "sortOrder", &self.sort_order);
        write(&mut out, "folderOrder", &self.folder_order);
        write(&mut out, "groupKey", &self.group_key);
        write(&mut out, "groupDate", &self.group_date);
        write(&mut out, "iconStyle", &self.icon_style);
        write(&mut out, "iconSize", &self.icon_size.to_string());
        write(&mut out, "rowThumbnails", bool_text(self.row_thumbnails));
        write(&mut out, "showExtensions", bool_text(self.show_extensions));
        write(&mut out, "columns", &self.columns);
        write(&mut out, "columnWidths", &self.column_widths);
        write(
            &mut out,
            "showHiddenFiles",
            bool_text(self.show_hidden_files),
        );
        write(&mut out, "kindFilter", &self.kind_filter);
        write(&mut out, "modifiedFilter", &self.modified_filter);
        write(&mut out, "sizeFilter", &self.size_filter);
        write(&mut out, "nameFilter", &self.name_filter);
        write(&mut out, "sizeUnits", &self.size_units);
        write(&mut out, "gridThumb", &self.grid_thumb);
        write(&mut out, "restoreSession", bool_text(self.restore_session));
        write(&mut out, "vulkanRhi", bool_text(self.vulkan_rhi));
        write(&mut out, "lazyMetadata", bool_text(self.lazy_metadata));
        write(&mut out, "gpuRowLayer", bool_text(self.gpu_row_layer));
        write(&mut out, "hiddenHomeSections", &self.hidden_home_sections);
        write(
            &mut out,
            "foldedSidebarSections",
            &self.folded_sidebar_sections,
        );
        write(&mut out, "splitEnabled", bool_text(self.split_enabled));
        write(&mut out, "treeInList", bool_text(self.tree_in_list));
        write(&mut out, "syncBrowsing", bool_text(self.sync_browsing));
        write(&mut out, "reduceMotion", bool_text(self.reduce_motion));
        write(&mut out, "motionScheme", &self.motion_scheme);
        write(&mut out, "syncLayout", bool_text(self.sync_layout));
        write(&mut out, "adaptiveLayout", bool_text(self.adaptive_layout));
        write(&mut out, "previewWidth", &self.preview_width.to_string());
        write(&mut out, "sidebarWidth", &self.sidebar_width.to_string());
        write(&mut out, "terminalHeight", &self.terminal_height.to_string());
        write(&mut out, "terminalShell", &self.terminal_shell);
        write(&mut out, "terminalProfile", &self.terminal_profile);
        write(&mut out, "copyOnSelect", bool_text(self.copy_on_select));
        write(&mut out, "toolbarLeading", &self.toolbar_leading);
        write(&mut out, "toolbarTrailing", &self.toolbar_trailing);
        write(&mut out, "toolbarExtras", &self.toolbar_extras);
        write(&mut out, "backgroundImage", &self.background_image);
        write(&mut out, "backgroundDim", &self.background_dim.to_string());
        write(
            &mut out,
            "singleClickOpen",
            bool_text(self.single_click_open),
        );
        write(
            &mut out,
            "nativeProperties",
            bool_text(self.native_properties),
        );
        write(&mut out, "confirmTrash", bool_text(self.confirm_trash));
        write(&mut out, "confirmDelete", bool_text(self.confirm_delete));
        write(&mut out, "timestampFormat", &self.timestamp_format);
        write(&mut out, "newTabTarget", &self.new_tab_target);
        write(&mut out, "typingAction", &self.typing_action);
        // One line of JSON: the INI reader is line-based, so a newline-
        // separated list would end the value at the first entry.
        if let Ok(encoded) = serde_json::to_string(&self.search_history) {
            write(&mut out, "searchHistory", &encoded);
        }
        if let Ok(encoded) = serde_json::to_string(&self.saved_searches) {
            write(&mut out, "savedSearches", &encoded);
        }
        out
    }

    /// Applies the directory layout in `view` over the defaults.
    fn apply_view(&mut self, view: &StoredView) {
        let apply_string = |value: &Option<String>, allowed: &[&str], target: &mut String| {
            if let Some(value) = value
                && allowed.contains(&value.as_str())
            {
                *target = value.clone();
            }
        };
        apply_string(&view.view_mode, VIEW_MODES, &mut self.view_mode);
        apply_string(&view.density, DENSITIES, &mut self.density);
        apply_string(&view.sort_key, SORT_KEYS, &mut self.sort_key);
        apply_string(&view.sort_order, SORT_ORDERS, &mut self.sort_order);
        apply_string(&view.folder_order, FOLDER_ORDERS, &mut self.folder_order);
        apply_string(&view.group_key, GROUP_KEYS, &mut self.group_key);
        apply_string(&view.group_date, GROUP_DATES, &mut self.group_date);
        if let Some(size) = view.icon_size {
            self.icon_size = size;
        }
        if let Some(show) = view.show_extensions {
            self.show_extensions = show;
        }
        if let Some(columns) = &view.columns {
            self.columns = sanitize_columns(columns);
        }
        if let Some(widths) = &view.column_widths {
            self.column_widths = sanitize_widths(widths);
        }
    }

    fn view(&self, last_used: u64) -> StoredView {
        StoredView {
            view_mode: Some(self.view_mode.clone()),
            density: Some(self.density.clone()),
            sort_key: Some(self.sort_key.clone()),
            sort_order: Some(self.sort_order.clone()),
            folder_order: Some(self.folder_order.clone()),
            group_key: Some(self.group_key.clone()),
            group_date: Some(self.group_date.clone()),
            icon_size: Some(self.icon_size),
            show_extensions: Some(self.show_extensions),
            columns: Some(self.columns.clone()),
            column_widths: Some(self.column_widths.clone()),
            last_used: Some(last_used),
        }
    }
}

/// One directory's layout. Every field is optional so an older document (or a
/// hand edit that drops a key) still loads and the missing field falls back to
/// the global default.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct StoredView {
    view_mode: Option<String>,
    density: Option<String>,
    sort_key: Option<String>,
    sort_order: Option<String>,
    folder_order: Option<String>,
    group_key: Option<String>,
    group_date: Option<String>,
    icon_size: Option<i32>,
    show_extensions: Option<bool>,
    columns: Option<String>,
    column_widths: Option<String>,
    last_used: Option<u64>,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct ViewsFile {
    #[serde(default)]
    views: BTreeMap<String, StoredView>,
}

/// The key a directory is stored under: trailing separators trimmed,
/// case-folded on the platforms whose file systems fold.
fn view_key(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    let trimmed = if trimmed.is_empty() { path } else { trimmed };
    if cfg!(any(windows, target_os = "macos")) {
        trimmed.to_lowercase()
    } else {
        trimmed.to_owned()
    }
}

fn views_path() -> Option<PathBuf> {
    dae_core::paths::config_dir()
        .ok()
        .map(|dir| dir.join(VIEWS_FILE_NAME))
}

fn read_views() -> ViewsFile {
    let Some(path) = views_path() else {
        return ViewsFile::default();
    };
    let Ok(contents) = std::fs::read_to_string(path) else {
        return ViewsFile::default();
    };
    toml::from_str(&contents).unwrap_or_else(|error| {
        log::warn!(target: "dae::preferences", "views-qt.toml is not readable: {error}");
        ViewsFile::default()
    })
}

fn write_views(views: &mut ViewsFile) {
    // LRU cap: the oldest `lastUsed` leaves first. A missing stamp is the
    // oldest thing in the document.
    if views.views.len() > MAX_STORED_VIEWS {
        let mut keys: Vec<(String, u64)> = views
            .views
            .iter()
            .map(|(key, view)| (key.clone(), view.last_used.unwrap_or(0)))
            .collect();
        keys.sort_unstable_by_key(|(_, stamp)| *stamp);
        let excess = views.views.len() - MAX_STORED_VIEWS;
        for (key, _) in keys.into_iter().take(excess) {
            views.views.remove(&key);
        }
    }
    let Some(path) = views_path() else {
        return;
    };
    if let Some(parent) = path.parent()
        && let Err(error) = std::fs::create_dir_all(parent)
    {
        log::warn!(target: "dae::preferences", "could not create the views directory: {error}");
        return;
    }
    let Ok(contents) = toml::to_string_pretty(views) else {
        return;
    };
    if let Err(error) = dae_core::fs::atomic::write_atomic(&path, contents.as_bytes()) {
        log::warn!(target: "dae::preferences", "could not save per-directory views: {error}");
    }
}

fn bool_text(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

/// Keeps only known column ids, in the canonical order, with no duplicates.
fn sanitize_columns(value: &str) -> String {
    let requested: Vec<&str> = value
        .split(',')
        .map(str::trim)
        .filter(|id| COLUMN_IDS.contains(id))
        .collect();
    COLUMN_IDS
        .iter()
        .filter(|id| requested.contains(id))
        .copied()
        .collect::<Vec<_>>()
        .join(",")
}

/// Keeps only known optional toolbar action ids in requested order, deduplicated.
fn sanitize_toolbar_extras(value: &str) -> String {
    let mut kept: Vec<&str> = Vec::new();
    for id in value.split(',').map(str::trim) {
        if TOOLBAR_EXTRA_IDS.contains(&id) && !kept.contains(&id) {
            kept.push(id);
        }
    }
    kept.join(",")
}

/// Keeps one clamped width per known column, padding a short list with the
/// defaults. The list is keyed by [`COLUMN_IDS`] order, not by which columns
/// are visible, so hiding a column does not shift the widths of the rest.
fn sanitize_widths(value: &str) -> String {
    /// §7.1.2: type 104, size 88, modified 150, created 150, tags 120. Keyed
    /// by [`COLUMN_IDS`] order.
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

fn size_units_of(value: &str) -> crate::format::SizeUnits {
    if value == "decimal" {
        crate::format::SizeUnits::Decimal
    } else {
        crate::format::SizeUnits::Binary
    }
}

/// Applies the display preferences other modules read directly. `format::size`
/// has no QML object to consult, and it runs on the first row of the first
/// listing — before the `ExplorerPrefs` singleton exists — so the value is read
/// from the document once during startup.
pub fn apply_process_wide_preferences() {
    let stored = preferences_path()
        .map(|path| StoredPrefs::read(&path))
        .unwrap_or_default();
    crate::format::set_size_units(size_units_of(&stored.size_units));
}

/// Whether the user asked for the Vulkan RHI backend (Linux settings row).
/// Read straight from the preferences document so `main` can set
/// `QSG_RHI_BACKEND=vulkan` before `QGuiApplication` exists — at that point
/// there is no `ExplorerPrefs` singleton yet, and the environment variable
/// is only honoured on its first read inside Qt.
#[cfg(target_os = "linux")]
pub fn vulkan_rhi_enabled() -> bool {
    preferences_path()
        .map(|path| StoredPrefs::read(&path).vulkan_rhi)
        .unwrap_or(false)
}

/// Whether the user opted into lazy Linux directory metadata. The model reads
/// this on each listing load, so changing the setting applies to directories
/// opened afterwards without restarting the app.
pub fn lazy_metadata_enabled() -> bool {
    preferences_path()
        .map(|path| StoredPrefs::read(&path).lazy_metadata)
        .unwrap_or(false)
}

fn preferences_path() -> Option<PathBuf> {
    dae_core::paths::config_dir()
        .ok()
        .map(|dir| dir.join(FILE_NAME))
}

fn save(prefs: &StoredPrefs) {
    let Some(path) = preferences_path() else {
        return;
    };
    if let Some(parent) = path.parent()
        && let Err(error) = std::fs::create_dir_all(parent)
    {
        log::warn!(target: "dae::preferences", "could not create the preferences directory: {error}");
        return;
    }
    if let Err(error) = std::fs::write(&path, prefs.document()) {
        log::warn!(target: "dae::preferences", "could not save explorer preferences: {error}");
    }
}

pub struct ExplorerPrefs {
    view_mode: String,
    density: String,
    sort_key: String,
    sort_order: String,
    folder_order: String,
    group_key: String,
    group_date: String,
    icon_style: String,
    icon_size: i32,
    row_thumbnails: bool,
    show_extensions: bool,
    columns: String,
    column_widths: String,
    show_hidden_files: bool,
    kind_filter: String,
    modified_filter: String,
    size_filter: String,
    name_filter: String,
    size_units: String,
    grid_thumb: String,
    restore_session: bool,
    vulkan_rhi: bool,
    lazy_metadata: bool,
    gpu_row_layer: bool,
    hidden_home_sections: String,
    folded_sidebar_sections: String,
    split_enabled: bool,
    tree_in_list: bool,
    sync_browsing: bool,
    reduce_motion: bool,
    motion_scheme: String,
    sync_layout: bool,
    adaptive_layout: bool,
    preview_width: i32,
    sidebar_width: i32,
    terminal_height: i32,
    terminal_shell: String,
    terminal_profile: String,
    copy_on_select: bool,
    toolbar_leading: String,
    toolbar_trailing: String,
    toolbar_extras: String,
    background_image: String,
    background_dim: i32,
    single_click_open: bool,
    native_properties: bool,
    confirm_trash: bool,
    confirm_delete: bool,
    timestamp_format: String,
    new_tab_target: String,
    typing_action: String,
    search_history: String,
    saved_searches: String,
    current_path: String,
}

impl Default for ExplorerPrefs {
    fn default() -> Self {
        let stored = preferences_path()
            .map(|path| StoredPrefs::read(&path))
            .unwrap_or_default();
        Self::from_stored(&stored)
    }
}

impl ExplorerPrefs {
    fn from_stored(prefs: &StoredPrefs) -> Self {
        Self {
            view_mode: String::from(prefs.view_mode.as_str()),
            density: String::from(prefs.density.as_str()),
            sort_key: String::from(prefs.sort_key.as_str()),
            sort_order: String::from(prefs.sort_order.as_str()),
            folder_order: String::from(prefs.folder_order.as_str()),
            group_key: String::from(prefs.group_key.as_str()),
            group_date: String::from(prefs.group_date.as_str()),
            icon_style: String::from(prefs.icon_style.as_str()),
            icon_size: prefs.icon_size,
            row_thumbnails: prefs.row_thumbnails,
            show_extensions: prefs.show_extensions,
            columns: String::from(prefs.columns.as_str()),
            column_widths: String::from(prefs.column_widths.as_str()),
            show_hidden_files: prefs.show_hidden_files,
            kind_filter: String::from(prefs.kind_filter.as_str()),
            modified_filter: String::from(prefs.modified_filter.as_str()),
            size_filter: String::from(prefs.size_filter.as_str()),
            name_filter: String::from(prefs.name_filter.as_str()),
            size_units: String::from(prefs.size_units.as_str()),
            grid_thumb: String::from(prefs.grid_thumb.as_str()),
            restore_session: prefs.restore_session,
            vulkan_rhi: prefs.vulkan_rhi,
            lazy_metadata: prefs.lazy_metadata,
            gpu_row_layer: prefs.gpu_row_layer,
            hidden_home_sections: String::from(prefs.hidden_home_sections.as_str()),
            folded_sidebar_sections: String::from(
                prefs.folded_sidebar_sections.as_str(),
            ),
            split_enabled: prefs.split_enabled,
            tree_in_list: prefs.tree_in_list,
            sync_browsing: prefs.sync_browsing,
            reduce_motion: prefs.reduce_motion,
            motion_scheme: String::from(prefs.motion_scheme.as_str()),
            sync_layout: prefs.sync_layout,
            adaptive_layout: prefs.adaptive_layout,
            preview_width: prefs.preview_width,
            sidebar_width: prefs.sidebar_width,
            terminal_height: prefs.terminal_height,
            terminal_shell: String::from(prefs.terminal_shell.as_str()),
            terminal_profile: String::from(prefs.terminal_profile.as_str()),
            copy_on_select: prefs.copy_on_select,
            toolbar_leading: String::from(prefs.toolbar_leading.as_str()),
            toolbar_trailing: String::from(prefs.toolbar_trailing.as_str()),
            toolbar_extras: String::from(prefs.toolbar_extras.as_str()),
            background_image: String::from(prefs.background_image.as_str()),
            background_dim: prefs.background_dim,
            single_click_open: prefs.single_click_open,
            native_properties: prefs.native_properties,
            confirm_trash: prefs.confirm_trash,
            confirm_delete: prefs.confirm_delete,
            timestamp_format: String::from(prefs.timestamp_format.as_str()),
            new_tab_target: String::from(prefs.new_tab_target.as_str()),
            typing_action: String::from(prefs.typing_action.as_str()),
            search_history: String::from(
                serde_json::to_string(&prefs.search_history)
                    .unwrap_or_else(|_| "[]".to_owned())
                    .as_str(),
            ),
            saved_searches: String::from(
                serde_json::to_string(&prefs.saved_searches)
                    .unwrap_or_else(|_| "[]".to_owned())
                    .as_str(),
            ),
            current_path: String::default(),
        }
    }

    fn stored(&self) -> StoredPrefs {
        StoredPrefs {
            view_mode: self.view_mode.clone(),
            density: self.density.clone(),
            sort_key: self.sort_key.clone(),
            sort_order: self.sort_order.clone(),
            folder_order: self.folder_order.clone(),
            group_key: self.group_key.clone(),
            group_date: self.group_date.clone(),
            icon_style: self.icon_style.clone(),
            icon_size: self.icon_size,
            row_thumbnails: self.row_thumbnails,
            show_extensions: self.show_extensions,
            columns: self.columns.clone(),
            column_widths: self.column_widths.clone(),
            show_hidden_files: self.show_hidden_files,
            kind_filter: self.kind_filter.clone(),
            modified_filter: self.modified_filter.clone(),
            size_filter: self.size_filter.clone(),
            name_filter: self.name_filter.clone(),
            size_units: self.size_units.clone(),
            grid_thumb: self.grid_thumb.clone(),
            restore_session: self.restore_session,
            vulkan_rhi: self.vulkan_rhi,
            lazy_metadata: self.lazy_metadata,
            gpu_row_layer: self.gpu_row_layer,
            hidden_home_sections: self.hidden_home_sections.clone(),
            folded_sidebar_sections: self.folded_sidebar_sections.clone(),
            split_enabled: self.split_enabled,
            tree_in_list: self.tree_in_list,
            sync_browsing: self.sync_browsing,
            reduce_motion: self.reduce_motion,
            motion_scheme: self.motion_scheme.clone(),
            sync_layout: self.sync_layout,
            adaptive_layout: self.adaptive_layout,
            preview_width: self.preview_width,
            sidebar_width: self.sidebar_width,
            terminal_height: self.terminal_height,
            terminal_shell: self.terminal_shell.clone(),
            terminal_profile: self.terminal_profile.clone(),
            copy_on_select: self.copy_on_select,
            toolbar_leading: self.toolbar_leading.clone(),
            toolbar_trailing: self.toolbar_trailing.clone(),
            toolbar_extras: self.toolbar_extras.clone(),
            background_image: self.background_image.clone(),
            background_dim: self.background_dim,
            single_click_open: self.single_click_open,
            native_properties: self.native_properties,
            confirm_trash: self.confirm_trash,
            confirm_delete: self.confirm_delete,
            timestamp_format: self.timestamp_format.clone(),
            new_tab_target: self.new_tab_target.clone(),
            typing_action: self.typing_action.clone(),
            search_history: serde_json::from_str(&self.search_history).unwrap_or_default(),
            saved_searches: serde_json::from_str(&self.saved_searches).unwrap_or_default(),
        }
    }

    /// Writes the current layout to the document it belongs to: the global
    /// preferences while `syncLayout` is on (or no directory is known), the
    /// current directory's entry otherwise.
    fn persist_layout(&self) {
        if self.sync_layout || self.current_path.is_empty() {
            save(&self.stored());
            return;
        }
        let key = view_key(&self.current_path);
        let mut views = read_views();
        views.views.insert(key, self.stored().view(now_millis()));
        write_views(&mut views);
    }
}

/// The adaptive rule, kept pure and boring: images dominate a folder of at
/// least eight files → grid; three levels deep → columns; otherwise a list.
/// Wrong guesses are one menu click away, which is why the rule does not try
/// to be clever.
fn suggest_view(images: i32, files: i32, depth: i32) -> &'static str {
    if files >= 8 && i64::from(images) * 5 >= i64::from(files) * 3 {
        "grid"
    } else if depth >= 3 {
        "column"
    } else {
        "list"
    }
}

fn decode_saved_searches(json: &str) -> Vec<SavedSearch> {
    let mut entries: Vec<SavedSearch> = serde_json::from_str(json).unwrap_or_default();
    entries.truncate(SAVED_SEARCH_LIMIT);
    entries
}

fn encode_saved_searches(entries: &[SavedSearch]) -> String {
    String::from(
        serde_json::to_string(entries)
            .unwrap_or_else(|_| "[]".to_owned())
            .as_str(),
    )
}

/// Ids are compared, never shown, so a timestamp plus a suffix for the
/// same-millisecond case is enough.
fn next_saved_search_id(entries: &[SavedSearch]) -> String {
    let base = format!("s{}", now_millis());
    let mut candidate = base.clone();
    let mut suffix = 2;
    while entries.iter().any(|entry| entry.id == candidate) {
        candidate = format!("{base}-{suffix}");
        suffix += 1;
    }
    candidate
}

/// The name filter is typed, not chosen: trim it and cap it at 128 characters
/// so the preferences document can never grow a paragraph from one box.
fn sanitize_name_filter(value: &str) -> String {
    value.trim().chars().take(128).collect()
}

fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// One setter per property: assign the field, then emit its notify signal.
///
/// Qt Bridge does not generate setters, and a field write that forgets the
/// emit leaves QML bound to a stale value with no compile error. Keeping the
/// pair in one place is what makes every write site correct by construction.
macro_rules! notifying_setters {
    ($($setter:ident($ty:ty) => $field:ident, $notify:ident;)*) => {
        $(
            fn $setter(&mut self, value: $ty) {
                self.$field = value;
                self.$notify();
            }
        )*
    };
}

impl ExplorerPrefs {
    fn restore_view(&mut self, path: &str) {
        if self.sync_layout {
            return;
        }
        let mut stored = preferences_path()
            .map(|path| StoredPrefs::read(&path))
            .unwrap_or_default();
        if let Some(view) = read_views().views.get(&view_key(path)) {
            stored.apply_view(view);
        }

        self.set_view_mode(stored.view_mode);
        self.set_density(stored.density);
        self.set_sort_key(stored.sort_key);
        self.set_sort_order(stored.sort_order);
        self.set_folder_order(stored.folder_order);
        self.set_group_key(stored.group_key);
        self.set_group_date(stored.group_date);
        self.set_icon_size(stored.icon_size);
        self.set_show_extensions(stored.show_extensions);
        self.set_columns(stored.columns);
        self.set_column_widths(stored.column_widths);
    }

    notifying_setters! {
        set_view_mode(String) => view_mode, view_mode_changed;
        set_density(String) => density, density_changed;
        set_sort_key(String) => sort_key, sort_key_changed;
        set_sort_order(String) => sort_order, sort_order_changed;
        set_folder_order(String) => folder_order, folder_order_changed;
        set_group_key(String) => group_key, group_key_changed;
        set_group_date(String) => group_date, group_date_changed;
        set_icon_size(i32) => icon_size, icon_size_changed;
        set_show_extensions(bool) => show_extensions, show_extensions_changed;
        set_columns(String) => columns, columns_changed;
        set_column_widths(String) => column_widths, column_widths_changed;
        set_sync_layout(bool) => sync_layout, sync_layout_changed;
        set_adaptive_layout(bool) => adaptive_layout, adaptive_layout_changed;
        set_search_history(String) => search_history, search_history_changed;
        set_saved_searches(String) => saved_searches, saved_searches_changed;
        set_current_path(String) => current_path, current_path_changed;
        set_icon_style(String) => icon_style, icon_style_changed;
        set_row_thumbnails(bool) => row_thumbnails, row_thumbnails_changed;
        set_show_hidden_files(bool) => show_hidden_files, show_hidden_files_changed;
        set_kind_filter(String) => kind_filter, kind_filter_changed;
        set_modified_filter(String) => modified_filter, modified_filter_changed;
        set_size_filter(String) => size_filter, size_filter_changed;
        set_name_filter(String) => name_filter, name_filter_changed;
        set_size_units(String) => size_units, size_units_changed;
        set_grid_thumb(String) => grid_thumb, grid_thumb_changed;
        set_restore_session(bool) => restore_session, restore_session_changed;
        set_vulkan_rhi(bool) => vulkan_rhi, vulkan_rhi_changed;
        set_lazy_metadata(bool) => lazy_metadata, lazy_metadata_changed;
        set_gpu_row_layer(bool) => gpu_row_layer, gpu_row_layer_changed;
        set_hidden_home_sections(String) => hidden_home_sections, hidden_home_sections_changed;
        set_folded_sidebar_sections(String) => folded_sidebar_sections, folded_sidebar_sections_changed;
        set_split_enabled(bool) => split_enabled, split_enabled_changed;
        set_tree_in_list(bool) => tree_in_list, tree_in_list_changed;
        set_sync_browsing(bool) => sync_browsing, sync_browsing_changed;
        set_reduce_motion(bool) => reduce_motion, reduce_motion_changed;
        set_motion_scheme(String) => motion_scheme, motion_scheme_changed;
        set_preview_width(i32) => preview_width, preview_width_changed;
        set_sidebar_width(i32) => sidebar_width, sidebar_width_changed;
        set_terminal_height(i32) => terminal_height, terminal_height_changed;
        set_terminal_shell(String) => terminal_shell, terminal_shell_changed;
        set_terminal_profile(String) => terminal_profile, terminal_profile_changed;
        set_copy_on_select(bool) => copy_on_select, copy_on_select_changed;
        set_toolbar_leading(String) => toolbar_leading, toolbar_leading_changed;
        set_toolbar_trailing(String) => toolbar_trailing, toolbar_trailing_changed;
        set_toolbar_extras(String) => toolbar_extras, toolbar_extras_changed;
        set_background_image(String) => background_image, background_image_changed;
        set_background_dim(i32) => background_dim, background_dim_changed;
        set_single_click_open(bool) => single_click_open, single_click_open_changed;
        set_native_properties(bool) => native_properties, native_properties_changed;
        set_confirm_trash(bool) => confirm_trash, confirm_trash_changed;
        set_confirm_delete(bool) => confirm_delete, confirm_delete_changed;
        set_timestamp_format(String) => timestamp_format, timestamp_format_changed;
        set_new_tab_target(String) => new_tab_target, new_tab_target_changed;
        set_typing_action(String) => typing_action, typing_action_changed;
    }
}

/// QML usage: read `ExplorerPrefs.sortKey`, call
/// `ExplorerPrefs.setString("sortKey", "size")`.
///
/// `setString`/`setBool` are keyed rather than one method per field so adding a
/// preference costs a match arm instead of a bridge method. Unknown keys and
/// unknown values are ignored: QML is the only caller and a typo must not
/// corrupt the document on disk. The property strings are the QML names, so
/// the rename to Qt Bridge left every binding untouched.
#[qobject(NoQmlElement, ConvertToCamelCase)]
impl ExplorerPrefs {
    qproperty!("viewMode", Member = view_mode, Notify = view_mode_changed);
    qproperty!("density", Member = density, Notify = density_changed);
    qproperty!("sortKey", Member = sort_key, Notify = sort_key_changed);
    qproperty!("sortOrder", Member = sort_order, Notify = sort_order_changed);
    qproperty!(
        "folderOrder",
        Member = folder_order,
        Notify = folder_order_changed
    );
    qproperty!("groupKey", Member = group_key, Notify = group_key_changed);
    qproperty!("groupDate", Member = group_date, Notify = group_date_changed);
    qproperty!("iconSize", Member = icon_size, Notify = icon_size_changed);
    qproperty!(
        "showExtensions",
        Member = show_extensions,
        Notify = show_extensions_changed
    );
    qproperty!("columns", Member = columns, Notify = columns_changed);
    qproperty!(
        "columnWidths",
        Member = column_widths,
        Notify = column_widths_changed
    );
    qproperty!("syncLayout", Member = sync_layout, Notify = sync_layout_changed);
    qproperty!(
        "adaptiveLayout",
        Member = adaptive_layout,
        Notify = adaptive_layout_changed
    );
    qproperty!(
        "searchHistory",
        Member = search_history,
        Notify = search_history_changed
    );
    qproperty!(
        "savedSearches",
        Member = saved_searches,
        Notify = saved_searches_changed
    );
    qproperty!(
        "currentPath",
        Member = current_path,
        Notify = current_path_changed
    );
    qproperty!("iconStyle", Member = icon_style, Notify = icon_style_changed);
    qproperty!(
        "rowThumbnails",
        Member = row_thumbnails,
        Notify = row_thumbnails_changed
    );
    qproperty!(
        "showHiddenFiles",
        Member = show_hidden_files,
        Notify = show_hidden_files_changed
    );
    qproperty!("kindFilter", Member = kind_filter, Notify = kind_filter_changed);
    qproperty!(
        "modifiedFilter",
        Member = modified_filter,
        Notify = modified_filter_changed
    );
    qproperty!("sizeFilter", Member = size_filter, Notify = size_filter_changed);
    qproperty!(
        "nameFilter",
        Member = name_filter,
        Notify = name_filter_changed
    );
    qproperty!("sizeUnits", Member = size_units, Notify = size_units_changed);
    qproperty!("gridThumb", Member = grid_thumb, Notify = grid_thumb_changed);
    qproperty!(
        "restoreSession",
        Member = restore_session,
        Notify = restore_session_changed
    );
    qproperty!(
        "vulkanRhi",
        Member = vulkan_rhi,
        Notify = vulkan_rhi_changed
    );
    qproperty!(
        "lazyMetadata",
        Member = lazy_metadata,
        Notify = lazy_metadata_changed
    );
    qproperty!(
        "gpuRowLayer",
        Member = gpu_row_layer,
        Notify = gpu_row_layer_changed
    );
    qproperty!(
        "hiddenHomeSections",
        Member = hidden_home_sections,
        Notify = hidden_home_sections_changed
    );
    qproperty!(
        "foldedSidebarSections",
        Member = folded_sidebar_sections,
        Notify = folded_sidebar_sections_changed
    );
    qproperty!(
        "splitEnabled",
        Member = split_enabled,
        Notify = split_enabled_changed
    );
    qproperty!(
        "treeInList",
        Member = tree_in_list,
        Notify = tree_in_list_changed
    );
    qproperty!(
        "syncBrowsing",
        Member = sync_browsing,
        Notify = sync_browsing_changed
    );
    qproperty!(
        "reduceMotion",
        Member = reduce_motion,
        Notify = reduce_motion_changed
    );
    qproperty!(
        "motionScheme",
        Member = motion_scheme,
        Notify = motion_scheme_changed
    );
    qproperty!(
        "previewWidth",
        Member = preview_width,
        Notify = preview_width_changed
    );
    qproperty!(
        "sidebarWidth",
        Member = sidebar_width,
        Notify = sidebar_width_changed
    );
    qproperty!(
        "terminalHeight",
        Member = terminal_height,
        Notify = terminal_height_changed
    );
    qproperty!(
        "terminalShell",
        Member = terminal_shell,
        Notify = terminal_shell_changed
    );
    qproperty!(
        "terminalProfile",
        Member = terminal_profile,
        Notify = terminal_profile_changed
    );
    qproperty!(
        "copyOnSelect",
        Member = copy_on_select,
        Notify = copy_on_select_changed
    );
    qproperty!(
        "toolbarLeading",
        Member = toolbar_leading,
        Notify = toolbar_leading_changed
    );
    qproperty!(
        "toolbarTrailing",
        Member = toolbar_trailing,
        Notify = toolbar_trailing_changed
    );
    qproperty!(
        "toolbarExtras",
        Member = toolbar_extras,
        Notify = toolbar_extras_changed
    );
    qproperty!(
        "backgroundImage",
        Member = background_image,
        Notify = background_image_changed
    );
    qproperty!(
        "backgroundDim",
        Member = background_dim,
        Notify = background_dim_changed
    );
    qproperty!(
        "singleClickOpen",
        Member = single_click_open,
        Notify = single_click_open_changed
    );
    qproperty!(
        "nativeProperties",
        Member = native_properties,
        Notify = native_properties_changed
    );
    qproperty!(
        "confirmTrash",
        Member = confirm_trash,
        Notify = confirm_trash_changed
    );
    qproperty!(
        "confirmDelete",
        Member = confirm_delete,
        Notify = confirm_delete_changed
    );
    qproperty!(
        "timestampFormat",
        Member = timestamp_format,
        Notify = timestamp_format_changed
    );
    qproperty!(
        "newTabTarget",
        Member = new_tab_target,
        Notify = new_tab_target_changed
    );
    qproperty!(
        "typingAction",
        Member = typing_action,
        Notify = typing_action_changed
    );

    #[qsignal]
    fn view_mode_changed(&mut self);
    #[qsignal]
    fn density_changed(&mut self);
    #[qsignal]
    fn sort_key_changed(&mut self);
    #[qsignal]
    fn sort_order_changed(&mut self);
    #[qsignal]
    fn folder_order_changed(&mut self);
    #[qsignal]
    fn group_key_changed(&mut self);
    #[qsignal]
    fn group_date_changed(&mut self);
    #[qsignal]
    fn icon_size_changed(&mut self);
    #[qsignal]
    fn show_extensions_changed(&mut self);
    #[qsignal]
    fn columns_changed(&mut self);
    #[qsignal]
    fn column_widths_changed(&mut self);
    #[qsignal]
    fn sync_layout_changed(&mut self);
    #[qsignal]
    fn adaptive_layout_changed(&mut self);
    #[qsignal]
    fn search_history_changed(&mut self);
    #[qsignal]
    fn saved_searches_changed(&mut self);
    #[qsignal]
    fn current_path_changed(&mut self);
    #[qsignal]
    fn icon_style_changed(&mut self);
    #[qsignal]
    fn row_thumbnails_changed(&mut self);
    #[qsignal]
    fn show_hidden_files_changed(&mut self);
    #[qsignal]
    fn kind_filter_changed(&mut self);
    #[qsignal]
    fn modified_filter_changed(&mut self);
    #[qsignal]
    fn size_filter_changed(&mut self);
    #[qsignal]
    fn name_filter_changed(&mut self);
    #[qsignal]
    fn size_units_changed(&mut self);
    #[qsignal]
    fn grid_thumb_changed(&mut self);
    #[qsignal]
    fn restore_session_changed(&mut self);
    #[qsignal]
    fn vulkan_rhi_changed(&mut self);
    #[qsignal]
    fn lazy_metadata_changed(&mut self);
    #[qsignal]
    fn gpu_row_layer_changed(&mut self);
    #[qsignal]
    fn hidden_home_sections_changed(&mut self);
    #[qsignal]
    fn folded_sidebar_sections_changed(&mut self);
    #[qsignal]
    fn split_enabled_changed(&mut self);
    #[qsignal]
    fn tree_in_list_changed(&mut self);
    #[qsignal]
    fn sync_browsing_changed(&mut self);
    #[qsignal]
    fn reduce_motion_changed(&mut self);
    #[qsignal]
    fn motion_scheme_changed(&mut self);
    #[qsignal]
    fn preview_width_changed(&mut self);
    #[qsignal]
    fn sidebar_width_changed(&mut self);
    #[qsignal]
    fn terminal_height_changed(&mut self);
    #[qsignal]
    fn terminal_shell_changed(&mut self);
    #[qsignal]
    fn terminal_profile_changed(&mut self);
    #[qsignal]
    fn copy_on_select_changed(&mut self);
    #[qsignal]
    fn toolbar_leading_changed(&mut self);
    #[qsignal]
    fn toolbar_trailing_changed(&mut self);
    #[qsignal]
    fn toolbar_extras_changed(&mut self);
    #[qsignal]
    fn background_image_changed(&mut self);
    #[qsignal]
    fn background_dim_changed(&mut self);
    #[qsignal]
    fn single_click_open_changed(&mut self);
    #[qsignal]
    fn native_properties_changed(&mut self);
    #[qsignal]
    fn confirm_trash_changed(&mut self);
    #[qsignal]
    fn confirm_delete_changed(&mut self);
    #[qsignal]
    fn timestamp_format_changed(&mut self);
    #[qsignal]
    fn new_tab_target_changed(&mut self);
    #[qsignal]
    fn typing_action_changed(&mut self);

    /// `grid`, `column` or `list` for a directory with no stored layout,
    /// from its contents.
    #[qslot]
    fn apply_adaptive_view(&mut self, path: String, images: i32, files: i32, depth: i32) {
        if self.sync_layout || !self.adaptive_layout || path.trim().is_empty() {
            return;
        }
        if read_views().views.contains_key(&view_key(&path)) {
            return;
        }
        let mode = suggest_view(images, files, depth);
        self.set_current_path(path);
        self.set_view_mode(String::from(mode));
        self.persist_layout();
    }

    /// Drops a directory's stored layout, returning it to the defaults.
    #[qslot]
    fn forget_view(&mut self, path: String) {
        let key = view_key(&path);
        let mut views = read_views();
        if views.views.remove(&key).is_some() {
            write_views(&mut views);
        }
        self.restore_view(&path);
    }

    #[qslot]
    fn set_string(&mut self, key: String, value: String) {
        // Free-text preferences: an executable name or path, and what the
        // filter menu's name box typed. Empty clears either one.
        if key == "terminalShell" {
            let next = String::from(value.trim());
            if self.terminal_shell != next {
                self.set_terminal_shell(next);
                save(&self.stored());
            }
            return;
        }

        // The picked shell profile (a probed id such as `pwsh` or
        // `wsl:Ubuntu`). Empty means "use `terminalShell` or the platform
        // guess"; the two are mutually exclusive in the settings page.
        if key == "terminalProfile" {
            let next = String::from(value.trim());
            if self.terminal_profile != next {
                self.set_terminal_profile(next);
                save(&self.stored());
            }
            return;
        }

        // The filter menu's name box. Trimmed and capped on the way in so
        // the listing predicate only ever sees a short, sane needle.
        if key == "nameFilter" {
            let next = sanitize_name_filter(&value);
            if self.name_filter != next {
                self.set_name_filter(next);
                save(&self.stored());
            }
            return;
        }

        // The directory whose layout is on screen. Writing it is how the shell
        // asks for that directory's stored layout; it is not persisted itself.
        if key == "currentPath" {
            let next = String::from(value.as_str());
            if self.current_path == next {
                return;
            }
            self.set_current_path(next);
            self.restore_view(&value);
            return;
        }

        if key == "hiddenHomeSections" {
            let next = String::from(value.trim());
            if self.hidden_home_sections != next {
                self.set_hidden_home_sections(next);
                save(&self.stored());
            }
            return;
        }

        if key == "foldedSidebarSections" {
            let next = String::from(value.trim());
            if self.folded_sidebar_sections != next {
                self.set_folded_sidebar_sections(next);
                save(&self.stored());
            }
            return;
        }

        if key == "toolbarExtras" {
            let next = String::from(sanitize_toolbar_extras(&value).as_str());
            if self.toolbar_extras != next {
                self.set_toolbar_extras(next);
                save(&self.stored());
            }
            return;
        }

        // Free text, like `terminalShell`: QML owns the toolbar id model and
        // the image path comes from a file dialog. An empty image clears it.
        if key == "toolbarLeading" || key == "toolbarTrailing" || key == "backgroundImage" {
            let next = String::from(value.trim());
            let changed = match key.as_str() {
                "toolbarLeading" => {
                    if self.toolbar_leading == next {
                        return;
                    }
                    self.set_toolbar_leading(next);
                    true
                }
                "toolbarTrailing" => {
                    if self.toolbar_trailing == next {
                        return;
                    }
                    self.set_toolbar_trailing(next);
                    true
                }
                _ => {
                    if self.background_image == next {
                        return;
                    }
                    self.set_background_image(next);
                    true
                }
            };
            if changed {
                save(&self.stored());
            }
            return;
        }

        if key == "columns" {
            let next = String::from(sanitize_columns(&value).as_str());
            if self.columns != next {
                self.set_columns(next);
                self.persist_layout();
            }
            return;
        }

        if key == "columnWidths" {
            let next = String::from(sanitize_widths(&value).as_str());
            if self.column_widths != next {
                self.set_column_widths(next);
                self.persist_layout();
            }
            return;
        }

        if key == "gridThumb" {
            if !GRID_THUMBS.contains(&value.as_str()) {
                return;
            }
            let next = String::from(value.as_str());
            if self.grid_thumb != next {
                self.set_grid_thumb(next);
                save(&self.stored());
            }
            return;
        }

        let allowed: &[&str] = match key.as_str() {
            "viewMode" => VIEW_MODES,
            "motionScheme" => MOTION_SCHEMES,
            "density" => DENSITIES,
            "sortKey" => SORT_KEYS,
            "sortOrder" => SORT_ORDERS,
            "folderOrder" => FOLDER_ORDERS,
            "groupKey" => GROUP_KEYS,
            "groupDate" => GROUP_DATES,
            "iconStyle" => ICON_STYLES,
            "kindFilter" => KIND_FILTERS,
            "modifiedFilter" => MODIFIED_FILTERS,
            "sizeFilter" => SIZE_FILTERS,
            "sizeUnits" => SIZE_UNITS,
            "timestampFormat" => TIMESTAMP_FORMATS,
            "newTabTarget" => NEW_TAB_TARGETS,
            "typingAction" => TYPING_ACTIONS,
            _ => return,
        };
        if !allowed.contains(&value.as_str()) {
            return;
        }

        let changed = match key.as_str() {
            "viewMode" => {
                let next = String::from(value.as_str());
                if self.view_mode == next {
                    return;
                }
                self.set_view_mode(next);
                true
            }
            "motionScheme" => {
                let next = String::from(value.as_str());
                if self.motion_scheme == next {
                    return;
                }
                self.set_motion_scheme(next);
                true
            }
            "density" => {
                let next = String::from(value.as_str());
                if self.density == next {
                    return;
                }
                self.set_density(next);
                true
            }
            "sortKey" => {
                let next = String::from(value.as_str());
                if self.sort_key == next {
                    return;
                }
                self.set_sort_key(next);
                true
            }
            "sortOrder" => {
                let next = String::from(value.as_str());
                if self.sort_order == next {
                    return;
                }
                self.set_sort_order(next);
                true
            }
            "folderOrder" => {
                let next = String::from(value.as_str());
                if self.folder_order == next {
                    return;
                }
                self.set_folder_order(next);
                true
            }
            "groupKey" => {
                let next = String::from(value.as_str());
                if self.group_key == next {
                    return;
                }
                self.set_group_key(next);
                true
            }
            "groupDate" => {
                let next = String::from(value.as_str());
                if self.group_date == next {
                    return;
                }
                self.set_group_date(next);
                true
            }
            "iconStyle" => {
                let next = String::from(value.as_str());
                if self.icon_style == next {
                    return;
                }
                self.set_icon_style(next);
                true
            }
            "kindFilter" => {
                let next = String::from(value.as_str());
                if self.kind_filter == next {
                    return;
                }
                self.set_kind_filter(next);
                true
            }
            "modifiedFilter" => {
                let next = String::from(value.as_str());
                if self.modified_filter == next {
                    return;
                }
                self.set_modified_filter(next);
                true
            }
            "sizeFilter" => {
                let next = String::from(value.as_str());
                if self.size_filter == next {
                    return;
                }
                self.set_size_filter(next);
                true
            }
            "sizeUnits" => {
                let next = String::from(value.as_str());
                if self.size_units == next {
                    return;
                }
                self.set_size_units(next);
                // Every subsequent `format::size` call follows the new unit.
                crate::format::set_size_units(size_units_of(&value));
                true
            }
            "timestampFormat" => {
                let next = String::from(value.as_str());
                if self.timestamp_format == next {
                    return;
                }
                self.set_timestamp_format(next);
                true
            }
            "newTabTarget" => {
                let next = String::from(value.as_str());
                if self.new_tab_target == next {
                    return;
                }
                self.set_new_tab_target(next);
                true
            }
            "typingAction" => {
                let next = String::from(value.as_str());
                if self.typing_action == next {
                    return;
                }
                self.set_typing_action(next);
                true
            }
            _ => false,
        };

        if changed {
            // Filters and the icon style are statements about the whole shell;
            // the layout keys follow the current directory when layouts are
            // per-directory.
            let layout_key = matches!(
                key.as_str(),
                "viewMode"
                    | "density"
                    | "sortKey"
                    | "sortOrder"
                    | "folderOrder"
                    | "groupKey"
                    | "groupDate"
            );
            if layout_key {
                self.persist_layout();
            } else {
                save(&self.stored());
            }
        }
    }

    /// Widths are clamped on the way in, not by the caller: a preference
    /// file edited by hand should not be able to make a panel invisible.
    #[qslot]
    fn set_number(&mut self, key: String, value: i32) {
        let changed = match key.as_str() {
            "previewWidth" => {
                // 260–720; the shell also caps against half the window width.
                let next = value.clamp(260, 720);
                if self.preview_width == next {
                    return;
                }
                self.set_preview_width(next);
                true
            }
            "sidebarWidth" => {
                let next = value.clamp(180, 300);
                if self.sidebar_width == next {
                    return;
                }
                self.set_sidebar_width(next);
                true
            }
            "terminalHeight" => {
                // The grip clamps to the window it lives in; the document
                // only needs a sane absolute range so a hand edit cannot
                // hide the panel or claim a taller-than-screen one.
                let next = value.clamp(120, 4096);
                if self.terminal_height == next {
                    return;
                }
                self.set_terminal_height(next);
                true
            }
            // The grid's slider and the list's thumbnails share one value.
            "iconSize" => {
                let next = value.clamp(24, 96);
                if self.icon_size == next {
                    return;
                }
                self.set_icon_size(next);
                self.persist_layout();
                return;
            }
            // The veil over the background image: 0 shows the picture, 90 is
            // nearly the plain canvas. Never 100, so "set" and "not set"
            // cannot look identical.
            "backgroundDim" => {
                let next = value.clamp(0, 90);
                if self.background_dim == next {
                    return;
                }
                self.set_background_dim(next);
                true
            }
            _ => false,
        };

        if changed {
            save(&self.stored());
        }
    }

    #[qslot]
    fn set_bool(&mut self, key: String, value: bool) {
        let changed = match key.as_str() {
            "rowThumbnails" => {
                if self.row_thumbnails == value {
                    return;
                }
                self.set_row_thumbnails(value);
                true
            }
            "copyOnSelect" => {
                if self.copy_on_select == value {
                    return;
                }
                self.set_copy_on_select(value);
                true
            }
            "showExtensions" => {
                if self.show_extensions == value {
                    return;
                }
                self.set_show_extensions(value);
                self.persist_layout();
                return;
            }
            "showHiddenFiles" => {
                if self.show_hidden_files == value {
                    return;
                }
                self.set_show_hidden_files(value);
                true
            }
            "reduceMotion" => {
                if self.reduce_motion == value {
                    return;
                }
                self.set_reduce_motion(value);
                true
            }
            "splitEnabled" => {
                if self.split_enabled == value {
                    return;
                }
                self.set_split_enabled(value);
                true
            }
            "treeInList" => {
                if self.tree_in_list == value {
                    return;
                }
                self.set_tree_in_list(value);
                true
            }
            "syncBrowsing" => {
                if self.sync_browsing == value {
                    return;
                }
                self.set_sync_browsing(value);
                true
            }
            "syncLayout" => {
                if self.sync_layout == value {
                    return;
                }
                self.set_sync_layout(value);
                // Turning sync on makes the global document the truth again;
                // turning it off starts the current directory from what is on
                // screen in the global defaults.
                if value {
                    save(&self.stored());
                } else if !self.current_path.is_empty() {
                    // Start the directory from the layout on screen, so the
                    // next folder does not inherit a per-directory edit from
                    // the moment before the switch.
                    self.persist_layout();
                }
                return;
            }
            "adaptiveLayout" => {
                if self.adaptive_layout == value {
                    return;
                }
                self.set_adaptive_layout(value);
                true
            }
            "restoreSession" => {
                if self.restore_session == value {
                    return;
                }
                self.set_restore_session(value);
                true
            }
            "vulkanRhi" => {
                if self.vulkan_rhi == value {
                    return;
                }
                self.set_vulkan_rhi(value);
                true
            }
            "lazyMetadata" => {
                if self.lazy_metadata == value {
                    return;
                }
                self.set_lazy_metadata(value);
                true
            }
            "gpuRowLayer" => {
                if self.gpu_row_layer == value {
                    return;
                }
                self.set_gpu_row_layer(value);
                true
            }
            "singleClickOpen" => {
                if self.single_click_open == value {
                    return;
                }
                self.set_single_click_open(value);
                true
            }
            "nativeProperties" => {
                if self.native_properties == value {
                    return;
                }
                self.set_native_properties(value);
                true
            }
            "confirmTrash" => {
                if self.confirm_trash == value {
                    return;
                }
                self.set_confirm_trash(value);
                true
            }
            "confirmDelete" => {
                if self.confirm_delete == value {
                    return;
                }
                self.set_confirm_delete(value);
                true
            }
            _ => false,
        };
        if changed {
            save(&self.stored());
        }
    }

    /// Records a query at the front of the history, de-duplicated and
    /// capped at 20.
    #[qslot]
    fn remember_search(&mut self, query: String) {
        let query = query.trim().to_owned();
        if query.is_empty() {
            return;
        }
        let mut entries: Vec<String> =
            serde_json::from_str(&self.search_history).unwrap_or_default();
        entries.retain(|entry| entry != &query);
        entries.insert(0, query);
        entries.truncate(SEARCH_HISTORY_LIMIT);
        self.set_search_history(
            serde_json::to_string(&entries).unwrap_or_else(|_| "[]".to_owned()),
        );
        save(&self.stored());
    }

    #[qslot]
    fn clear_search_history(&mut self) {
        if self.search_history == "[]" {
            return;
        }
        self.set_search_history("[]".to_owned());
        save(&self.stored());
    }

    /// Stores `spec` (a `SavedSearch` as JSON) under `name`. A name that
    /// already exists replaces that entry instead of adding a second one
    /// with the same label. False when the name or the query is empty, or
    /// when the spec is not valid JSON.
    #[qslot]
    fn save_search(&mut self, name: String, spec: String) -> bool {
        let name = name.trim().to_owned();
        if name.is_empty() {
            return false;
        }
        let Ok(mut draft) = serde_json::from_str::<SavedSearch>(&spec) else {
            return false;
        };
        if draft.query.trim().is_empty() {
            return false;
        }
        draft.query = draft.query.trim().to_owned();
        draft.name = name;

        let mut entries = decode_saved_searches(&self.saved_searches);
        match entries
            .iter()
            .position(|entry| entry.name.eq_ignore_ascii_case(&draft.name))
        {
            Some(index) => {
                // Keep the entry's identity: a sidebar row already drawn for
                // this name must keep pointing at the same search.
                if draft.id.is_empty() {
                    draft.id = entries[index].id.clone();
                }
                entries[index] = draft;
            }
            None => {
                if draft.id.is_empty() {
                    draft.id = next_saved_search_id(&entries);
                }
                entries.insert(0, draft);
                entries.truncate(SAVED_SEARCH_LIMIT);
            }
        }
        self.set_saved_searches(encode_saved_searches(&entries));
        save(&self.stored());
        true
    }

    #[qslot]
    fn delete_saved_search(&mut self, id: String) {
        if id.is_empty() {
            return;
        }
        let mut entries = decode_saved_searches(&self.saved_searches);
        let before = entries.len();
        entries.retain(|entry| entry.id != id);
        if entries.len() == before {
            return;
        }
        self.set_saved_searches(encode_saved_searches(&entries));
        save(&self.stored());
    }

    #[qslot]
    fn rename_saved_search(&mut self, id: String, name: String) -> bool {
        let name = name.trim().to_owned();
        if id.is_empty() || name.is_empty() {
            return false;
        }
        let mut entries = decode_saved_searches(&self.saved_searches);
        let Some(entry) = entries.iter_mut().find(|entry| entry.id == id) else {
            return false;
        };
        entry.name = name;
        self.set_saved_searches(encode_saved_searches(&entries));
        save(&self.stored());
        true
    }

    /// Kinds, modified-time buckets and size buckets back to "all/any/any".
    #[qslot]
    fn reset_filters(&mut self) {
        let mut changed = false;
        if self.kind_filter != "all" {
            self.set_kind_filter("all".to_owned());
            changed = true;
        }
        if self.modified_filter != "any" {
            self.set_modified_filter("any".to_owned());
            changed = true;
        }
        if self.size_filter != "any" {
            self.set_size_filter("any".to_owned());
            changed = true;
        }
        if !self.name_filter.is_empty() {
            self.set_name_filter(String::new());
            changed = true;
        }
        if changed {
            save(&self.stored());
        }
    }
}

impl QmlElement for ExplorerPrefs {
    const URI: &str = "dae";
    const ELEMENT_NAME: &str = "ExplorerPrefs";
    const MINOR_VERSION: u8 = 0;
    const MAJOR_VERSION: u8 = 1;
    const IS_SINGLETON: bool = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_absent_document_reads_the_defaults() {
        let prefs = StoredPrefs::read(&PathBuf::from("definitely/missing.ini"));
        assert_eq!(prefs, StoredPrefs::default());
        assert_eq!(prefs.view_mode, "list");
        assert_eq!(prefs.folder_order, "foldersFirst");
        assert!(prefs.show_hidden_files);
        assert!(prefs.show_extensions);
        assert!(prefs.sync_layout);
        assert_eq!(prefs.icon_size, 38);
        assert!(!prefs.vulkan_rhi, "Vulkan RHI is opt-in");
        assert!(!prefs.lazy_metadata, "lazy metadata is opt-in");
        assert!(!prefs.gpu_row_layer, "the GPU row layer is opt-in");
    }

    #[test]
    fn vulkan_rhi_round_trips_through_the_document() {
        let mut prefs = StoredPrefs::default();
        prefs.apply_document("vulkanRhi=true\n");
        assert!(prefs.vulkan_rhi);
        assert!(
            prefs.document().contains("vulkanRhi=true\n"),
            "the written document carries the choice"
        );
        let mut reparsed = StoredPrefs::default();
        reparsed.apply_document(&prefs.document());
        assert!(reparsed.vulkan_rhi);
        reparsed.apply_document("vulkanRhi=false\n");
        assert!(!reparsed.vulkan_rhi);
        reparsed.apply_document("vulkanRhi=yes\n");
        assert!(!reparsed.vulkan_rhi, "only true/false are accepted");
    }

    #[test]
    fn lazy_metadata_round_trips_through_the_document() {
        let mut prefs = StoredPrefs::default();
        prefs.apply_document("lazyMetadata=true\n");
        assert!(prefs.lazy_metadata);
        assert!(
            prefs.document().contains("lazyMetadata=true\n"),
            "the written document carries the choice"
        );
        let mut reparsed = StoredPrefs::default();
        reparsed.apply_document(&prefs.document());
        assert!(reparsed.lazy_metadata);
        reparsed.apply_document("lazyMetadata=false\n");
        assert!(!reparsed.lazy_metadata);
        reparsed.apply_document("lazyMetadata=yes\n");
        assert!(!reparsed.lazy_metadata, "only true/false are accepted");
    }

    #[test]
    fn a_hand_edited_document_round_trips() {
        let mut prefs = StoredPrefs::default();
        prefs.apply_document(
            "viewMode=grid\nsortKey=size\nsortOrder=desc\nfolderOrder=mixed\n\
             groupKey=modified\ngroupDate=day\niconSize=40\nshowExtensions=false\n\
             showHiddenFiles=false\nkindFilter=images\nsizeFilter=small\n\
             columns=modified,tags\ncolumnWidths=140,200\n",
        );
        assert_eq!(prefs.view_mode, "grid");
        assert_eq!(prefs.sort_key, "size");
        assert_eq!(prefs.sort_order, "desc");
        assert_eq!(prefs.folder_order, "mixed");
        assert_eq!(prefs.group_key, "modified");
        assert_eq!(prefs.group_date, "day");
        assert_eq!(prefs.icon_size, 40);
        assert!(!prefs.show_extensions);
        assert!(!prefs.show_hidden_files);
        assert_eq!(prefs.kind_filter, "images");
        assert_eq!(prefs.size_filter, "small");
        assert_eq!(prefs.columns, "modified,tags", "canonical order");
        assert_eq!(prefs.column_widths, "140,200,150,150,120");

        let reparsed = {
            let mut next = StoredPrefs::default();
            next.apply_document(&prefs.document());
            next
        };
        assert_eq!(reparsed, prefs);
    }

    #[test]
    fn the_old_folder_boolean_migrates_to_the_enum() {
        let mut prefs = StoredPrefs::default();
        prefs.apply_document("foldersFirst=false\n");
        assert_eq!(prefs.folder_order, "mixed");

        // An explicit enum key wins over the stale boolean beside it.
        let mut prefs = StoredPrefs::default();
        prefs.apply_document("folderOrder=filesFirst\nfoldersFirst=false\n");
        assert_eq!(prefs.folder_order, "filesFirst");
    }

    #[test]
    fn the_configured_shell_round_trips() {
        let mut prefs = StoredPrefs::default();
        assert_eq!(prefs.terminal_shell, "", "empty means the platform default");

        prefs.apply_document("terminalShell=C:\\Program Files\\PowerShell\\7\\pwsh.exe\n");
        assert_eq!(
            prefs.terminal_shell,
            "C:\\Program Files\\PowerShell\\7\\pwsh.exe"
        );

        let mut reparsed = StoredPrefs::default();
        reparsed.apply_document(&prefs.document());
        assert_eq!(reparsed.terminal_shell, prefs.terminal_shell);
    }

    #[test]
    fn unknown_keys_and_values_are_ignored() {
        let prefs = {
            let mut prefs = StoredPrefs::default();
            prefs.apply_document(
                "viewMode=carousel\nsortKey=colour\nfolderOrder=sideways\n\
                 groupKey=nonsense\niconSize=-5\nnonsense=1\nshowHiddenFiles=true\n",
            );
            prefs
        };
        assert_eq!(prefs.view_mode, "list", "an invalid enum keeps the default");
        assert_eq!(prefs.sort_key, "name");
        assert_eq!(prefs.folder_order, "foldersFirst");
        assert_eq!(prefs.group_key, "");
        assert_eq!(prefs.icon_size, -5, "normalisation clamps on the setters");
        assert!(prefs.show_hidden_files);
    }

    #[test]
    fn a_directory_view_overlays_only_its_own_keys() {
        let mut prefs = StoredPrefs::default();
        let view = StoredView {
            view_mode: Some("grid".to_owned()),
            sort_key: Some("created".to_owned()),
            group_key: Some("created".to_owned()),
            group_date: Some("year".to_owned()),
            icon_size: Some(48),
            show_extensions: Some(false),
            ..StoredView::default()
        };
        prefs.apply_view(&view);
        assert_eq!(prefs.view_mode, "grid");
        assert_eq!(prefs.sort_key, "created");
        assert_eq!(prefs.group_key, "created");
        assert_eq!(prefs.group_date, "year");
        assert_eq!(prefs.icon_size, 48);
        assert!(!prefs.show_extensions);
        assert_eq!(prefs.density, "comfortable", "absent keys keep the default");
        assert_eq!(prefs.sort_order, "asc");
    }

    #[test]
    fn a_stored_view_round_trips_through_toml() {
        let mut views = ViewsFile::default();
        views.views.insert(
            "c:/code/dae".to_owned(),
            StoredPrefs::default().view(1_700_000_000_000),
        );
        let document = toml::to_string_pretty(&views).expect("serialize");
        let parsed: ViewsFile = toml::from_str(&document).expect("parse");
        assert_eq!(parsed.views.len(), 1);
        let view = parsed.views.values().next().unwrap();
        assert_eq!(view.view_mode.as_deref(), Some("list"));
        assert_eq!(view.last_used, Some(1_700_000_000_000));
    }

    #[test]
    fn view_keys_fold_case_on_case_insensitive_platforms_and_trim_separators() {
        let key = view_key("C:/Code/Dae/");
        if cfg!(any(windows, target_os = "macos")) {
            assert_eq!(key, "c:/code/dae");
        } else {
            assert_eq!(key, "C:/Code/Dae");
        }
        assert_eq!(view_key("/a/b///"), "/a/b");
        assert_eq!(view_key("/"), "/");
    }

    #[test]
    fn column_lists_are_canonical_and_widths_are_clamped() {
        assert_eq!(sanitize_columns("tags,size,tags,bogus"), "size,tags");
        assert_eq!(sanitize_columns(""), "");
        assert_eq!(sanitize_widths("10,900,120"), "60,420,120,150,120");
        assert_eq!(sanitize_widths("nonsense"), "104,88,150,150,120");
    }

    #[test]
    fn the_adaptive_rule_is_explainable() {
        assert_eq!(suggest_view(10, 12, 1), "grid", "images dominate");
        assert_eq!(suggest_view(1, 12, 1), "list");
        assert_eq!(suggest_view(0, 2, 4), "column", "deep and sparse");
        assert_eq!(suggest_view(0, 2, 1), "list");
    }

    #[test]
    fn saved_searches_round_trip_through_the_document() {
        let mut prefs = StoredPrefs::default();
        prefs.apply_document(
            "savedSearches=[{\"id\":\"s1\",\"name\":\"Large videos\",\"query\":\"*.mp4\",\
             \"mode\":\"name\",\"scope\":\"volumes\",\"typeId\":\"media\",\"kind\":\"videos\",\
             \"modified\":\"month\",\"size\":\"large\",\"regex\":false,\
             \"caseSensitive\":false,\"filter\":\"*.mp4\"}]\n",
        );
        assert_eq!(prefs.saved_searches.len(), 1);
        assert_eq!(prefs.saved_searches[0].name, "Large videos");
        assert_eq!(prefs.saved_searches[0].type_id, "media");
        assert_eq!(prefs.saved_searches[0].scope, "volumes");

        let reparsed = {
            let mut next = StoredPrefs::default();
            next.apply_document(&prefs.document());
            next
        };
        assert_eq!(reparsed, prefs);
    }

    #[test]
    fn a_saved_search_without_a_query_or_name_is_dropped() {
        let mut prefs = StoredPrefs::default();
        prefs.apply_document(
            "savedSearches=[{\"id\":\"a\",\"name\":\"Empty\",\"query\":\"  \"},\
             {\"id\":\"b\",\"name\":\"\",\"query\":\"rs\"},\
             {\"id\":\"c\",\"name\":\"Kept\",\"query\":\"rs\"}]\n",
        );
        assert_eq!(prefs.saved_searches.len(), 1);
        assert_eq!(prefs.saved_searches[0].id, "c");
    }

    #[test]
    fn a_saved_search_spec_from_qml_defaults_the_missing_fields() {
        let search: SavedSearch = serde_json::from_str(
            "{\"query\":\"report\",\"mode\":\"content\",\"typeId\":\"doc\"}",
        )
        .expect("the spec is what the search bar can always send");
        assert_eq!(search.query, "report");
        assert_eq!(search.mode, "content");
        assert_eq!(search.type_id, "doc");
        assert!(search.scope.is_empty());
        assert!(!search.regex);
    }

    #[test]
    fn sanitize_toolbar_extras_drops_unknown_and_duplicates() {
        assert_eq!(
            sanitize_toolbar_extras("terminal,bogus,split,terminal,hidden"),
            "terminal,split,hidden"
        );
        assert_eq!(sanitize_toolbar_extras(" , "), "");
    }

    #[test]
    fn behavior_preferences_round_trip_and_validate() {
        let mut prefs = StoredPrefs::default();
        assert!(!prefs.single_click_open);
        assert!(!prefs.native_properties);
        assert!(!prefs.confirm_trash);
        assert!(prefs.confirm_delete);
        assert_eq!(prefs.timestamp_format, "relative");
        assert_eq!(prefs.new_tab_target, "current");
        assert_eq!(prefs.typing_action, "jump");
        assert_eq!(prefs.toolbar_extras, "");

        prefs.apply_document(
            "singleClickOpen=true\nnativeProperties=true\nconfirmTrash=true\nconfirmDelete=false\n\
             timestampFormat=absolute\nnewTabTarget=overview\ntypingAction=filter\n\
             toolbarExtras=split,bogus,terminal\n",
        );
        assert!(prefs.single_click_open);
        assert!(prefs.native_properties);
        assert!(prefs.confirm_trash);
        assert!(!prefs.confirm_delete);
        assert_eq!(prefs.timestamp_format, "absolute");
        assert_eq!(prefs.new_tab_target, "overview");
        assert_eq!(prefs.typing_action, "filter");
        assert_eq!(prefs.toolbar_extras, "split,terminal");

        let mut reparsed = StoredPrefs::default();
        reparsed.apply_document(&prefs.document());
        assert_eq!(reparsed, prefs);

        let mut invalid = StoredPrefs::default();
        invalid.apply_document("timestampFormat=bogus\nnewTabTarget=bogus\ntypingAction=bogus\n");
        assert_eq!(invalid.timestamp_format, "relative");
        assert_eq!(invalid.new_tab_target, "current");
        assert_eq!(invalid.typing_action, "jump");
    }
}
