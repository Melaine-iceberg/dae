//! Row representation, tag decoration, classification, and icon/thumbnail keys.

use std::collections::BTreeMap;
use std::sync::Arc;

use dae_core::fs::entry_codec::ListingRow;
use dae_core::types::{DirectoryEntry, EntryKind};

use super::sorting::{Folded, SortFields};
use crate::selection::SelectableRow;

/// Shared tag decoration for one row. Rows tagged from the same cache entry
/// clone two `Arc` handles; no id strings or joined sort key are rebuilt per
/// row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct TagAssignment {
    pub(super) ids: Option<Arc<[String]>>,
    pub(super) sort: Option<Arc<str>>,
}

impl TagAssignment {
    pub(super) fn new(ids: Vec<String>, definitions: &[dae_core::fs::tags::TagDefinition]) -> Self {
        if ids.is_empty() {
            return Self::default();
        }
        let sort = sorted_tag_names(&ids, definitions);
        Self {
            ids: Some(Arc::from(ids)),
            sort,
        }
    }

    pub(super) fn with_definitions(&self, definitions: &[dae_core::fs::tags::TagDefinition]) -> Self {
        Self {
            ids: self.ids.clone(),
            sort: sorted_tag_names(self.ids(), definitions),
        }
    }

    pub(super) fn ids(&self) -> &[String] {
        self.ids.as_deref().unwrap_or(&[])
    }

    pub(super) fn sort(&self) -> &str {
        self.sort.as_deref().unwrap_or("")
    }

    pub(super) fn is_empty(&self) -> bool {
        self.ids().is_empty()
    }
}

pub(super) fn sorted_tag_names(
    ids: &[String],
    definitions: &[dae_core::fs::tags::TagDefinition],
) -> Option<Arc<str>> {
    let mut sort = String::new();
    for definition in definitions {
        if ids.iter().any(|id| id == &definition.id) {
            if !sort.is_empty() {
                sort.push_str(", ");
            }
            sort.push_str(&definition.name);
        }
    }
    (!sort.is_empty()).then(|| Arc::from(sort))
}

/// `PartialEq` is what lets a refresh keep the rows it already has: the diff
/// compares old and new entries field by field, so an unchanged row costs no
/// model signal at all. `selected` is deliberately outside that comparison —
/// it is view state, and a click must not make the diff treat the whole
/// directory as changed.
#[derive(Clone)]
pub(super) struct StoredRow {
    pub(super) name: String,
    /// Kept only for the rare row that is not under the listing base. Rows that
    /// are (the local reader's normal shape) rebuild their path from the base,
    /// which is what keeps a 120k-row model cheap.
    pub(super) path: Option<String>,
    pub(super) kind: EntryKind,
    pub(super) size: Option<u64>,
    pub(super) modified_at: Option<u64>,
    pub(super) created_at: Option<u64>,
    /// `created_at` is the ctime fallback, so the column can say so.
    pub(super) created_fallback: bool,
    /// False while a lazy Linux listing's background `statx` fill is still on
    /// its way; the row already paints from name and kind.
    pub(super) metadata_loaded: bool,
    /// The listing's opaque token for the delayed fill; zero on eager rows.
    pub(super) metadata_token: u32,
    pub(super) hidden: bool,
    pub(super) read_only: bool,
    pub(super) executable: bool,
    /// A symbolic link whose target no longer resolves. Filled by a background
    /// check after the listing lands: the pipeline must not pay a `stat` per
    /// symlink while rows are still being inserted, and a dead network mount
    /// made that synchronous check stall the whole listing.
    pub(super) broken_link: bool,
    /// Raw Windows `FILE_ATTRIBUTE_*` bits the enumeration already carried.
    pub(super) attributes: u32,
    pub(super) selected: bool,
    /// The group this row falls into under the current grouping, computed once
    /// per grouping change so the comparator and the section header agree.
    /// Empty when grouping is off.
    pub(super) group_label: String,
    pub(super) group_rank: i64,
    /// Tag ids and the definition-ordered sort key, shared with the tag cache
    /// entry that produced them. Empty until the tag index answers.
    pub(super) tags: TagAssignment,
    /// Nesting level in Tree-in-List mode (`0` for root children).
    pub(super) tree_depth: i32,
    /// Parent directory path for nested Tree-in-List rows (`""` when `tree_depth == 0`).
    pub(super) tree_parent_path: String,
    pub(super) tree_expanded: bool,
    pub(super) tree_loading: bool,
}

/// What one pass over a finished listing yields: how many of each kind, and how
/// recently the newest row changed. Symlinks and other special entries are
/// neither folder nor file — counting them as files would make the heading
/// disagree with the rows that can be opened.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct RowSummary {
    pub(super) folders: i32,
    pub(super) files: i32,
    pub(super) images: i32,
    /// File rows per family id. Filled by the same pass as the counts above,
    /// so the inspector can print a distribution without a second walk.
    pub(super) families: BTreeMap<&'static str, i32>,
    /// Rows per active section label. Empty when grouping is off.
    pub(super) groups: BTreeMap<String, i32>,
    /// Milliseconds since the epoch; zero when no row carried a stamp.
    pub(super) newest: u64,
}

pub(super) fn summarize(rows: &[StoredRow]) -> RowSummary {
    let mut summary = RowSummary::default();
    for row in rows {
        match row.kind {
            EntryKind::Directory => summary.folders += 1,
            EntryKind::File => {
                summary.files += 1;
                let family = category_of(row.kind, &row.name);
                if family == "image" {
                    summary.images += 1;
                }
                *summary.families.entry(family).or_insert(0) += 1;
            }
            _ => {}
        }
        if !row.group_label.is_empty() {
            *summary.groups.entry(row.group_label.clone()).or_insert(0) += 1;
        } else {
            // Tag grouping leaves untagged rows with no label; the header
            // prints them as "无标签" and still needs a count. When grouping is
            // off every row lands here and the lone empty key is dropped below.
            *summary.groups.entry(String::new()).or_insert(0) += 1;
        }
        summary.newest = summary.newest.max(row.modified_at.unwrap_or(0));
    }
    if summary.groups.len() == 1 && summary.groups.contains_key("") {
        summary.groups.clear();
    }
    summary
}

/// The JSON shape both the property and the invokable publish: most frequent
/// family first, ties by id so two listings of the same directory agree.
pub(super) fn families_json(families: &BTreeMap<&'static str, i32>) -> String {
    let mut entries: Vec<(&str, i32)> = families.iter().map(|(id, count)| (*id, *count)).collect();
    entries.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    let mut out = String::from("[");
    for (index, (id, count)) in entries.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str(&format!("{{\"id\":\"{id}\",\"count\":{count}}}"));
    }
    out.push(']');
    out
}

/// The section counts a header prints. Sorted by label, which is also the
/// order `BTreeMap` has already put them in, so two listings of the same
/// directory agree.
pub(super) fn groups_json(groups: &BTreeMap<String, i32>) -> String {
    let mut out = String::from("[");
    for (index, (label, count)) in groups.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        let label = serde_json::to_string(label).unwrap_or_else(|_| "\"\"".to_owned());
        out.push_str(&format!("{{\"label\":{label},\"count\":{count}}}"));
    }
    out.push(']');
    out
}

impl PartialEq for StoredRow {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.path == other.path
            && self.kind == other.kind
            && self.size == other.size
            && self.modified_at == other.modified_at
            && self.created_at == other.created_at
            && self.created_fallback == other.created_fallback
            && self.metadata_loaded == other.metadata_loaded
            && self.metadata_token == other.metadata_token
            && self.hidden == other.hidden
            && self.read_only == other.read_only
            && self.executable == other.executable
            && self.broken_link == other.broken_link
            && self.attributes == other.attributes
            && self.tree_depth == other.tree_depth
            && self.tree_parent_path == other.tree_parent_path
    }
}

impl SelectableRow for StoredRow {
    fn is_selected(&self) -> bool {
        self.selected
    }

    fn set_selected(&mut self, selected: bool) {
        self.selected = selected;
    }

    fn selection_key(&self) -> &str {
        // The same identity `row_for_path` compares: rows under the base are
        // addressed by name, rows that spell their own path by that path.
        match &self.path {
            Some(path) => path.as_str(),
            None => self.name.as_str(),
        }
    }
}

impl StoredRow {
    pub(super) fn from_entry(entry: &DirectoryEntry, base: &str) -> Self {
        let path = if entry.path.starts_with(base) {
            None
        } else {
            Some(entry.path.clone())
        };
        Self {
            name: entry.name.clone(),
            path,
            kind: entry.kind,
            size: entry.size,
            modified_at: entry.modified_at,
            created_at: entry.created_at,
            created_fallback: entry.created_fallback,
            metadata_loaded: true,
            metadata_token: 0,
            hidden: entry.hidden,
            read_only: entry.read_only,
            executable: false,
            // Unchecked rows enter as healthy and are corrected by the
            // background verifier; see `schedule_link_checks`.
            broken_link: entry.broken_link.unwrap_or(false),
            attributes: entry.attributes,
            selected: false,
            group_label: String::new(),
            group_rank: 0,
            tags: TagAssignment::default(),
            tree_depth: 0,
            tree_parent_path: String::new(),
            tree_expanded: false,
            tree_loading: false,
        }
    }

    pub(super) fn from_listing(row: ListingRow) -> Self {
        // Unchecked links enter as healthy; `schedule_link_checks` verifies them
        // off-thread once the batch is inserted. The synchronous `stat` this
        // used to run here sat on the row-build thread for every symlink, which
        // a directory of links on a dead mount turned into a frozen listing.
        let broken_link = row.broken_link.unwrap_or(false);
        Self {
            name: row.name,
            path: row.path,
            kind: row.kind,
            size: row.size,
            modified_at: row.modified_at,
            created_at: row.created_at,
            created_fallback: row.created_fallback,
            metadata_loaded: row.metadata_loaded,
            metadata_token: row.metadata_token,
            hidden: row.hidden,
            read_only: row.read_only,
            executable: row.executable,
            broken_link,
            attributes: row.attributes,
            selected: false,
            group_label: String::new(),
            group_rank: 0,
            tags: TagAssignment::default(),
            tree_depth: 0,
            tree_parent_path: String::new(),
            tree_expanded: false,
            tree_loading: false,
        }
    }

    pub(super) fn full_path(&self, base: &str) -> String {
        match &self.path {
            Some(path) => path.clone(),
            None => format!("{base}{}", self.name),
        }
    }
}

/// The selected files' byte total, as the action bar prints it. Directories
/// are skipped on purpose: their size is the on-demand measurement, and a
/// selection summary must not start a directory walk. Walk the selected
/// indices rather than every row: a single click in a 120,000-row listing
/// must not read the whole row table.
pub(super) fn selected_size_text(rows: &[StoredRow], indices: &[usize]) -> String {
    let mut total: u64 = 0;
    let mut counted = false;
    for &index in indices {
        let Some(row) = rows.get(index) else {
            continue;
        };
        if row.kind != EntryKind::File {
            continue;
        }
        if let Some(size) = row.size {
            total = total.saturating_add(size);
            counted = true;
        }
    }
    if counted {
        crate::format::size(total)
    } else {
        String::new()
    }
}

impl SortFields for StoredRow {
    fn sort_kind(&self) -> EntryKind {
        self.kind
    }

    fn sort_name(&self) -> &str {
        &self.name
    }

    fn sort_size(&self) -> Option<u64> {
        self.size
    }

    fn sort_modified_at(&self) -> Option<u64> {
        self.modified_at
    }

    fn sort_created_at(&self) -> Option<u64> {
        self.created_at
    }

    fn sort_path(&self) -> &str {
        self.path.as_deref().unwrap_or(&self.name)
    }

    fn sort_tag(&self) -> &str {
        self.tags.sort()
    }

    fn sort_group(&self) -> (i64, &str) {
        (self.group_rank, &self.group_label)
    }
}

pub(crate) fn extension_of(name: &str) -> &str {
    name.rsplit_once('.')
        .map(|(_, extension)| extension)
        .filter(|extension| !extension.is_empty())
        .unwrap_or("")
}

/// The coarse kind the built-in glyph set paints.
pub(crate) fn category_of(kind: EntryKind, name: &str) -> &'static str {
    dae_core::types::category_of(kind, name)
}

pub(super) fn category_for_extension(extension: &str) -> &'static str {
    dae_core::types::category_for_extension(extension)
}

/// The type column's human label (§7.1.6).
///
/// The extension table is the first half of the same decision `category_of`
/// makes; `FileList.qml` only prints the answer through `Localize.typeName()`,
/// so a new extension is one line here and one translation key, not a QML
/// branch. Unknown extensions fall back to their family, and a file without one
/// is simply "File".
pub(crate) fn type_label(kind: EntryKind, name: &str) -> &'static str {
    if kind != EntryKind::File {
        return match kind {
            EntryKind::Directory => "Folder",
            EntryKind::Symlink => "Link",
            _ => "Other",
        };
    }
    let extension = extension_of(name);
    if extension.is_empty() {
        return "File";
    }
    match extension.to_ascii_lowercase().as_str() {
        "qml" => "QML source",
        "rs" => "Rust source",
        "ts" => "TypeScript source",
        "tsx" => "TSX source",
        "js" => "JavaScript source",
        "jsx" => "JSX source",
        "py" => "Python source",
        "go" => "Go source",
        "c" => "C source",
        "h" => "C header",
        "cpp" | "cc" => "C++ source",
        "hpp" => "C++ header",
        "cs" => "C# source",
        "java" => "Java source",
        "kt" | "kts" => "Kotlin source",
        "swift" => "Swift source",
        "rb" => "Ruby source",
        "php" => "PHP source",
        "lua" => "Lua source",
        "sh" | "bash" | "zsh" => "Shell script",
        "ps1" => "PowerShell script",
        "bat" | "cmd" => "Batch file",
        "sql" => "SQL script",
        "html" | "htm" => "HTML",
        "css" | "scss" | "less" => "Stylesheet",
        "json" => "JSON",
        "toml" => "TOML",
        "yaml" | "yml" => "YAML",
        "xml" => "XML",
        "txt" => "Plain text",
        "md" | "markdown" => "Markdown",
        "log" => "Log",
        "ini" | "conf" | "cfg" => "Config",
        "doc" | "docx" => "Word document",
        "rtf" => "Rich text",
        "odt" | "pages" => "Document",
        "xls" | "xlsx" | "xlsm" => "Excel workbook",
        "ods" | "numbers" => "Spreadsheet",
        "csv" => "CSV",
        "tsv" => "TSV",
        "ppt" | "pptx" | "pps" | "ppsx" => "PowerPoint",
        "odp" | "key" => "Presentation",
        "pdf" => "PDF document",
        "epub" => "EPUB book",
        "exe" | "msi" | "appref-ms" => "Application",
        _ => family_label(category_for_extension(&extension)),
    }
}

pub(super) fn family_label(family: &str) -> &'static str {
    match family {
        "image" => "Image",
        "video" => "Video",
        "audio" => "Audio",
        "archive" => "Archive",
        "code" => "Source code",
        "text" => "Text",
        "document" => "Document",
        "spreadsheet" => "Spreadsheet",
        "presentation" => "Presentation",
        "pdf" => "PDF document",
        "font" => "Font",
        "executable" => "Application",
        _ => "File",
    }
}

pub(super) fn category_rank(category: &str) -> u8 {
    match category {
        "folder" => 0,
        "link" => 1,
        "image" => 2,
        "video" => 3,
        "audio" => 4,
        "document" => 5,
        "spreadsheet" => 6,
        "presentation" => 7,
        "pdf" => 8,
        "text" => 9,
        "code" => 10,
        "archive" => 11,
        "font" => 12,
        "executable" => 13,
        "other" => 15,
        _ => 14,
    }
}

/// The lowercase spelling of `name`, matching [`Folded`] character for
/// character.
pub(super) fn folded_name(name: &str) -> String {
    let mut folded = String::with_capacity(name.len());
    folded_into(name, &mut folded);
    folded
}

/// Writes [`folded_name`] into a reused buffer, for scanning many row names
/// without allocating each one. ASCII takes a byte-wise fast path.
pub(super) fn folded_into(name: &str, out: &mut String) {
    out.clear();
    if name.is_ascii() {
        out.push_str(name);
        out.make_ascii_lowercase();
    } else {
        out.extend(name.chars().flat_map(char::to_lowercase));
    }
}

/// Whether `name`, folded, begins with `needle` — which must already be folded
/// (`"istanbul"`, not `"Istanbul"`). The row name is folded as it is compared,
/// so a scan over a listing builds no lowercased copies.
pub(super) fn folded_starts_with(name: &str, needle: &str) -> bool {
    let mut name = Folded::new(name);
    for expected in needle.chars() {
        match name.next() {
            Some(actual) if actual == expected => {}
            _ => return false,
        }
    }
    true
}

/// The listing's `mtime-size`, used to version a per-file icon URL. Type icons
/// are shared and deliberately not versioned.
pub(super) fn icon_version(row: &StoredRow) -> String {
    format!("{}-{}", row.modified_at.unwrap_or(0), row.size.unwrap_or(0))
}

/// The same stamp built from loose values, for a model whose rows are not
/// `StoredRow` (search results keep their own struct).
pub(crate) fn icon_version_of(modified_at: Option<u64>, size: Option<u64>) -> String {
    format!("{}-{}", modified_at.unwrap_or(0), size.unwrap_or(0))
}

/// The thumbnail URL for a local file, or empty when the desktop cannot draw
/// one. Directories and files without an extension have no first frame.
pub(crate) fn thumbnail_for(path: &str, name: &str, kind: EntryKind, version: &str) -> String {
    if kind != EntryKind::File {
        return String::new();
    }
    if !(dae_core::fs::preview::is_thumbnail_path(path)
        || dae_core::fs::thumbnails::is_supported_path(path))
    {
        return String::new();
    }
    if extension_of(name).is_empty() {
        return String::new();
    }
    crate::icons::thumbnail_source(path, version)
}

/// The thumbnail URL for a row, or empty when nothing can draw one.
///
/// Directories have no first frame. Locally the extension check is the same
/// one the preview pane uses, desktop-produced types included. Over a
/// network backend only the formats Qt decodes in process are worth the
/// wire — a remote PDF would download megabytes no local producer can read.
pub(super) fn thumbnail_url(remote: bool, path: &str, name: &str, row: &StoredRow) -> String {
    if remote && !dae_core::fs::preview::is_thumbnail_path(path) {
        return String::new();
    }
    thumbnail_for(path, name, row.kind, &icon_version(row))
}
