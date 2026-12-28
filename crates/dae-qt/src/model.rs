//! The directory listing model, productised from gate 1.
//!
//! `DirectoryListModel` is a real `QAbstractListModel` over the rows that
//! `dae_core::fs::listing` emits. The reader thread calls the core's
//! [`BatchTarget`] seam; this module is the shell half that queues each batch
//! onto the Qt thread and turns it into `beginInsertRows`.
//!
//! The spike had no navigation, so it also had no stale-batch problem. Here a
//! new `load()` bumps a generation and cancels the previous stream: a batch
//! from the old directory that was already queued is dropped instead of being
//! appended to the new one (which would show the wrong files under the right
//! path).
//!
//! The core also arms a watcher for the displayed directory, so a change made
//! outside the shell (Explorer, a terminal, another app) reaches this model as
//! a reload instead of waiting for F5.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use qtbridge::qtbridge_type_lib::{
    QByteArray, QHash_i32_QByteArray, QModelIndex, QString, QVariant,
};
use qtbridge::{QAbstractItemModel, QAbstractItemModelBase, QmlElement, QmlObject, QObjectHolder, QThreadHandle, qobject};
use dae_core::fs::entry_codec::{self, ListingRow, RowMetadata};
use dae_core::fs::git::{self, GitBranches, GitDirectoryStatus, GitEntryStatusKind};
use dae_core::fs::listing::{self, Batch, BatchTarget};
use dae_core::fs::url::Scheme;
use dae_core::fs::vfs;
use dae_core::fs::watch;
use dae_core::host::{Event, Host};
use dae_core::types::{Breadcrumb, DirectoryEntry, EntryKind};

use crate::selection::{Band, Run, SelectableRow, Selection};

const ROLE_NAME: i32 = 0x0100;
const ROLE_PATH: i32 = 0x0101;
const ROLE_SIZE: i32 = 0x0102;
const ROLE_MODIFIED: i32 = 0x0103;
const ROLE_IS_DIR: i32 = 0x0104;
const ROLE_HIDDEN: i32 = 0x0105;
const ROLE_READ_ONLY: i32 = 0x0106;
/// A listing row's relative path is its name; search rows carry the path below
/// the search root. Exposing it here lets one delegate paint both models.
const ROLE_RELATIVE: i32 = 0x0107;
/// The `image://fileicon/...` URL for this row's OS icon.
const ROLE_ICON: i32 = 0x0108;
/// A coarse kind (`folder`, `image`, `video`, `code`, …) for the built-in
/// glyph set. The OS icon provider has no such notion, so the themed style
/// needs the model to answer it.
const ROLE_CATEGORY: i32 = 0x0109;
/// The file's extension without the dot, empty for directories. The themed
/// tile prints it and the type sort orders by it.
const ROLE_EXTENSION: i32 = 0x010A;
/// The `image://thumbnail/...` URL for this row's first frame, or empty when
/// the row has none the desktop can draw.
const ROLE_THUMBNAIL: i32 = 0x010B;
/// This row's working-tree state: `added`, `modified`, `untracked`, or empty
/// when the row is clean or the directory is not inside a worktree. The
/// delegate paints the letter; keeping the coarse kind here means the shell
/// does not need a second map keyed by file name.
const ROLE_GIT: i32 = 0x010C;
/// Whether this row is selected. A role rather than a JS lookup on the tab:
/// the delegate then re-evaluates only when its own row changes, and a click
/// emits one `dataChanged` for the rows that moved instead of one script call
/// per delegate on screen.
const ROLE_SELECTED: i32 = 0x010D;
/// The row's creation time, formatted for the details column. Empty when the
/// backend cannot report one.
const ROLE_CREATED: i32 = 0x010E;
/// `createdText` is the `ctime` fallback rather than a birth time, so the
/// column can say so.
const ROLE_CREATED_FALLBACK: i32 = 0x010F;
/// The tag names on this row, joined with `, ` for the details column.
const ROLE_TAGS: i32 = 0x0110;
/// The ids, joined with `, `. The context menu edits by id.
const ROLE_TAG_IDS: i32 = 0x0111;
/// The colours of [`ROLE_TAGS`] in the same order, joined with `, `, so the
/// delegate can paint one dot per tag without a second lookup.
const ROLE_TAG_COLORS: i32 = 0x0112;
/// The section this row belongs to under the current grouping; empty when
/// grouping is off.
const ROLE_GROUP: i32 = 0x0113;
/// Human-readable type for the type column (§7.1.6). The mapping lives here,
/// next to [`category_of`], so the delegate only prints what it is handed.
const ROLE_TYPE_NAME: i32 = 0x0114;
/// `modified_at` as milliseconds since the epoch. The delegate formats the
/// relative label from it, so "today" is decided in the user's local time
/// rather than in the model's UTC timestamp.
const ROLE_MODIFIED_AT: i32 = 0x0115;
/// Whether the row above is selected. A contiguous selection block rounds only
/// its outer corners (§6.4.2), and a delegate cannot read its neighbours.
const ROLE_SELECTED_PREV: i32 = 0x0116;
/// Whether the row below is selected, for the same reason.
const ROLE_SELECTED_NEXT: i32 = 0x0117;
/// `created_at` as milliseconds since the epoch, for the relative label the
/// created column prints in the same format as the modified column.
const ROLE_CREATED_AT: i32 = 0x0118;
/// A symbolic link whose target no longer resolves (§7.1.7). The ↗ mark turns
/// `danger` and the row carries a warning suffix; the backend decided it once
/// while building the row rather than in the delegate.
const ROLE_BROKEN_LINK: i32 = 0x0119;
const ROLE_TREE_DEPTH: i32 = 0x011A;
const ROLE_TREE_EXPANDED: i32 = 0x011B;
const ROLE_TREE_LOADING: i32 = 0x011C;
const ROLE_COMPARE_STATUS: i32 = 0x011D;
/// Raw Windows `FILE_ATTRIBUTE_*` bits for this row; zero elsewhere. The
/// Cloud Files, SYSTEM, sparse and compressed facts all come from the mask the
/// enumeration already read, so the badge costs no extra system call.
const ROLE_ATTRIBUTES: i32 = 0x011E;
/// The Files On-Demand state (`pinned`, `unpinned`, `offline`, `online`) or
/// empty for a local file. The `cloud` status mark is painted from it.
const ROLE_CLOUD_STATE: i32 = 0x011F;

/// Shared tag decoration for one row. Rows tagged from the same cache entry
/// clone two `Arc` handles; no id strings or joined sort key are rebuilt per
/// row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct TagAssignment {
    ids: Option<Arc<[String]>>,
    sort: Option<Arc<str>>,
}

impl TagAssignment {
    fn new(ids: Vec<String>, definitions: &[dae_core::fs::tags::TagDefinition]) -> Self {
        if ids.is_empty() {
            return Self::default();
        }
        let sort = sorted_tag_names(&ids, definitions);
        Self {
            ids: Some(Arc::from(ids)),
            sort,
        }
    }

    fn with_definitions(&self, definitions: &[dae_core::fs::tags::TagDefinition]) -> Self {
        Self {
            ids: self.ids.clone(),
            sort: sorted_tag_names(self.ids(), definitions),
        }
    }

    fn ids(&self) -> &[String] {
        self.ids.as_deref().unwrap_or(&[])
    }

    fn sort(&self) -> &str {
        self.sort.as_deref().unwrap_or("")
    }

    fn is_empty(&self) -> bool {
        self.ids().is_empty()
    }
}

fn sorted_tag_names(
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
struct StoredRow {
    name: String,
    /// Kept only for the rare row that is not under the listing base. Rows that
    /// are (the local reader's normal shape) rebuild their path from the base,
    /// which is what keeps a 120k-row model cheap.
    path: Option<String>,
    kind: EntryKind,
    size: Option<u64>,
    modified_at: Option<u64>,
    created_at: Option<u64>,
    /// `created_at` is the ctime fallback, so the column can say so.
    created_fallback: bool,
    /// False while a lazy Linux listing's background `statx` fill is still on
    /// its way; the row already paints from name and kind.
    metadata_loaded: bool,
    /// The listing's opaque token for the delayed fill; zero on eager rows.
    metadata_token: u32,
    hidden: bool,
    read_only: bool,
    executable: bool,
    /// A symbolic link whose target no longer resolves. Filled by a background
    /// check after the listing lands: the pipeline must not pay a `stat` per
    /// symlink while rows are still being inserted, and a dead network mount
    /// made that synchronous check stall the whole listing.
    broken_link: bool,
    /// Raw Windows `FILE_ATTRIBUTE_*` bits the enumeration already carried.
    attributes: u32,
    selected: bool,
    /// The group this row falls into under the current grouping, computed once
    /// per grouping change so the comparator and the section header agree.
    /// Empty when grouping is off.
    group_label: String,
    group_rank: i64,
    /// Tag ids and the definition-ordered sort key, shared with the tag cache
    /// entry that produced them. Empty until the tag index answers.
    tags: TagAssignment,
    /// Nesting level in Tree-in-List mode (`0` for root children).
    tree_depth: i32,
    /// Parent directory path for nested Tree-in-List rows (`""` when `tree_depth == 0`).
    tree_parent_path: String,
    tree_expanded: bool,
    tree_loading: bool,
}

/// What one pass over a finished listing yields: how many of each kind, and how
/// recently the newest row changed. Symlinks and other special entries are
/// neither folder nor file — counting them as files would make the heading
/// disagree with the rows that can be opened.
#[derive(Debug, Default, PartialEq, Eq)]
struct RowSummary {
    folders: i32,
    files: i32,
    images: i32,
    /// File rows per family id. Filled by the same pass as the counts above,
    /// so the inspector can print a distribution without a second walk.
    families: BTreeMap<&'static str, i32>,
    /// Rows per active section label. Empty when grouping is off.
    groups: BTreeMap<String, i32>,
    /// Milliseconds since the epoch; zero when no row carried a stamp.
    newest: u64,
}

fn summarize(rows: &[StoredRow]) -> RowSummary {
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
fn families_json(families: &BTreeMap<&'static str, i32>) -> String {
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
fn groups_json(groups: &BTreeMap<String, i32>) -> String {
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
    fn from_entry(entry: &DirectoryEntry, base: &str) -> Self {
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

    fn from_listing(row: ListingRow) -> Self {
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

    fn full_path(&self, base: &str) -> String {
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
fn selected_size_text(rows: &[StoredRow], indices: &[usize]) -> String {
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

/// The ordering the explorer shows. Mirrors the Tauri shell's
/// `ExplorerSortKey`/`ExplorerSortOrder` pair (see
/// `src/features/explorer/entry-order.ts`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SortKey {
    Name,
    Modified,
    Created,
    Type,
    Size,
    Path,
    Tag,
}

impl SortKey {
    fn parse(value: &str) -> Self {
        match value {
            "modified" => Self::Modified,
            "created" => Self::Created,
            "type" => Self::Type,
            "size" => Self::Size,
            "path" => Self::Path,
            "tag" => Self::Tag,
            _ => Self::Name,
        }
    }
}

/// Where folders sit relative to files at the top of every group.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum FolderOrder {
    #[default]
    FoldersFirst,
    FilesFirst,
    Mixed,
}

impl FolderOrder {
    fn parse(value: &str) -> Self {
        match value {
            "filesFirst" => Self::FilesFirst,
            "mixed" => Self::Mixed,
            _ => Self::FoldersFirst,
        }
    }

    fn rank(self, kind: EntryKind) -> u8 {
        let folder = u8::from(kind == EntryKind::Directory);
        match self {
            Self::FoldersFirst => folder ^ 1,
            Self::FilesFirst => folder,
            Self::Mixed => 0,
        }
    }
}

/// What the listing is sectioned by. The label is computed per row (see
/// `assign_groups`), so the comparator stays a pure function of precomputed
/// values and the worker sort needs no tag or timestamp lookups.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum GroupKey {
    #[default]
    None,
    Name,
    Modified,
    Created,
    Size,
    Type,
    Tag,
}

impl GroupKey {
    fn parse(value: &str) -> Self {
        match value {
            "name" => Self::Name,
            "modified" => Self::Modified,
            "created" => Self::Created,
            "size" => Self::Size,
            "type" => Self::Type,
            "tag" => Self::Tag,
            _ => Self::None,
        }
    }
}

/// How precisely a date group names its bucket.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum GroupDate {
    Year,
    #[default]
    Month,
    Day,
}

impl GroupDate {
    fn parse(value: &str) -> Self {
        match value {
            "year" => Self::Year,
            "day" => Self::Day,
            _ => Self::Month,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Grouping {
    key: GroupKey,
    date: GroupDate,
}

impl Grouping {
    fn active(self) -> bool {
        self.key != GroupKey::None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SortOrder {
    Asc,
    Desc,
}

impl SortOrder {
    fn parse(value: &str) -> Self {
        if value == "desc" {
            Self::Desc
        } else {
            Self::Asc
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ViewOrder {
    key: SortKey,
    order: SortOrder,
    folders: FolderOrder,
    grouping: Grouping,
}

impl Default for ViewOrder {
    fn default() -> Self {
        Self {
            key: SortKey::Name,
            order: SortOrder::Asc,
            folders: FolderOrder::FoldersFirst,
            grouping: Grouping::default(),
        }
    }
}

/// Whether this order or grouping compares/derives labels from metadata that
/// a lazy listing has not filled yet.
fn order_uses_metadata(order: &ViewOrder) -> bool {
    matches!(order.key, SortKey::Modified | SortKey::Created | SortKey::Size)
        || matches!(
            order.grouping.key,
            GroupKey::Modified | GroupKey::Created | GroupKey::Size
        )
}

/// Lazy metadata is opt-in: the settings row writes `lazyMetadata` to the
/// explorer preferences, and `DAE_LAZY_METADATA=1` remains an environment
/// override for testing. It trades roughly 20% more process CPU for faster
/// row delivery.
fn lazy_metadata_enabled() -> bool {
    static ENV_ENABLED: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        lazy_metadata_flag(std::env::var_os("DAE_LAZY_METADATA").as_deref())
    });
    *ENV_ENABLED || crate::preferences::lazy_metadata_enabled()
}

fn lazy_metadata_flag(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|value| value == std::ffi::OsStr::new("1"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KindFilter {
    All,
    Folders,
    Files,
    Images,
}

impl KindFilter {
    fn parse(value: &str) -> Self {
        match value {
            "folders" => Self::Folders,
            "files" => Self::Files,
            "images" => Self::Images,
            _ => Self::All,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModifiedFilter {
    Any,
    Today,
    Week,
    Month,
}

impl ModifiedFilter {
    fn parse(value: &str) -> Self {
        match value {
            "today" => Self::Today,
            "week" => Self::Week,
            "month" => Self::Month,
            _ => Self::Any,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SizeFilter {
    Any,
    Small,
    Medium,
    Large,
}

impl SizeFilter {
    fn parse(value: &str) -> Self {
        match value {
            "small" => Self::Small,
            "medium" => Self::Medium,
            "large" => Self::Large,
            _ => Self::Any,
        }
    }
}

/// Which rows a listing shows. Kept as a value so a batch can be filtered
/// against one snapshot of the preferences rather than re-reading the model
/// settings per row.
#[derive(Clone, Debug, PartialEq, Eq)]
struct RowFilter {
    show_hidden: bool,
    kind: KindFilter,
    modified: ModifiedFilter,
    size: SizeFilter,
    /// What the filter menu's name box typed, folded to lowercase on the way
    /// in. `None` means the box was empty and every name matches.
    name: Option<String>,
}

impl Default for RowFilter {
    fn default() -> Self {
        Self {
            show_hidden: true,
            kind: KindFilter::All,
            modified: ModifiedFilter::Any,
            size: SizeFilter::Any,
            name: None,
        }
    }
}

impl RowFilter {
    fn keeps(&self, row: &StoredRow, modified_cutoff: u64) -> bool {
        if !self.show_hidden && row.hidden {
            return false;
        }
        if let Some(needle) = &self.name
            && !row_name_matches_needle(&row.name, needle)
        {
            return false;
        }

        match self.kind {
            KindFilter::All => {}
            KindFilter::Folders => {
                if row.kind != EntryKind::Directory {
                    return false;
                }
            }
            KindFilter::Files => {
                if row.kind != EntryKind::File {
                    return false;
                }
            }
            KindFilter::Images => {
                if row.kind != EntryKind::File || category_of(row.kind, &row.name) != "image" {
                    return false;
                }
            }
        }

        if modified_cutoff > 0 && row.modified_at.unwrap_or(0) < modified_cutoff {
            return false;
        }

        if let Some((low, high)) = self.size_range()
            && row.kind == EntryKind::File
        {
            let size = row.size.unwrap_or(0);
            if size < low || size >= high {
                return false;
            }
        }

        true
    }

    /// True when a name/kind/date/size chip can hide a row. The hidden-file
    /// switch is deliberately not counted: hiding dotfiles is the default and
    /// must not turn an actually empty folder into "no matches".
    fn narrows_entries(&self) -> bool {
        self.kind != KindFilter::All
            || self.modified != ModifiedFilter::Any
            || self.size != SizeFilter::Any
            || self.name.is_some()
    }

    fn size_range(&self) -> Option<(u64, u64)> {
        const MIB: u64 = 1024 * 1024;
        match self.size {
            SizeFilter::Any => None,
            SizeFilter::Small => Some((0, MIB)),
            SizeFilter::Medium => Some((MIB, 100 * MIB)),
            SizeFilter::Large => Some((100 * MIB, u64::MAX)),
        }
    }

    /// Milliseconds before which an entry is outside the modified bucket.
    /// Computed once per batch; `None` maps to `0`, which disables the test.
    fn modified_cutoff(&self) -> u64 {
        let now = chrono::Local::now();
        let millis = match self.modified {
            ModifiedFilter::Any => 0,
            ModifiedFilter::Today => now
                .date_naive()
                .and_hms_opt(0, 0, 0)
                .and_then(|midnight| {
                    use chrono::TimeZone;
                    chrono::Local.from_local_datetime(&midnight).earliest()
                })
                .map(|midnight| midnight.timestamp_millis().max(0) as u64)
                .unwrap_or(0),
            ModifiedFilter::Week => {
                (now - chrono::Duration::days(7)).timestamp_millis().max(0) as u64
            }
            ModifiedFilter::Month => {
                (now - chrono::Duration::days(30)).timestamp_millis().max(0) as u64
            }
        };
        millis
    }
}

/// Hard bounds for the unfiltered rows kept in memory so a filter change can
/// run on a worker instead of re-reading the directory. 120k-row listings fit
/// comfortably under both limits; a larger view falls back to the existing
/// reload path instead of keeping an unbounded second copy of the listing.
const FILTER_CACHE_MAX_ROWS: usize = 150_000;
const FILTER_CACHE_MAX_BYTES: usize = 64 * 1024 * 1024;

fn stored_row_bytes(row: &StoredRow) -> usize {
    std::mem::size_of::<StoredRow>()
        + row.name.capacity()
        + row.path.as_ref().map_or(0, String::capacity)
        + row.group_label.capacity()
        + row.tags.sort().len()
        + row.tags.ids().iter().map(String::capacity).sum::<usize>()
        + row.tree_parent_path.capacity()
}

fn filter_cache_budget_allows(row_count: usize, bytes: usize) -> bool {
    row_count <= FILTER_CACHE_MAX_ROWS && bytes <= FILTER_CACHE_MAX_BYTES
}

fn rows_fit_filter_cache(rows: &[StoredRow]) -> bool {
    if rows.len() > FILTER_CACHE_MAX_ROWS {
        return false;
    }
    let mut bytes = 0usize;
    for row in rows {
        bytes = bytes.saturating_add(stored_row_bytes(row));
        if bytes > FILTER_CACHE_MAX_BYTES {
            return false;
        }
    }
    filter_cache_budget_allows(rows.len(), bytes)
}

/// Accumulates the raw rows of a filtered streaming load within the cache
/// bounds. A batch that would cross either limit makes the builder refuse it,
/// and the caller drops the whole cache for that listing.
struct FilterCacheBuild {
    rows: Vec<StoredRow>,
    bytes: usize,
    max_rows: usize,
    max_bytes: usize,
}

impl Default for FilterCacheBuild {
    fn default() -> Self {
        Self::with_limits(FILTER_CACHE_MAX_ROWS, FILTER_CACHE_MAX_BYTES)
    }
}

impl FilterCacheBuild {
    fn with_limits(max_rows: usize, max_bytes: usize) -> Self {
        Self {
            rows: Vec::new(),
            bytes: 0,
            max_rows,
            max_bytes,
        }
    }

    fn push_batch(&mut self, rows: &[StoredRow]) -> bool {
        if self.rows.len().saturating_add(rows.len()) > self.max_rows {
            return false;
        }
        let extra: usize = rows
            .iter()
            .fold(0usize, |total, row| total.saturating_add(stored_row_bytes(row)));
        if self.bytes.saturating_add(extra) > self.max_bytes {
            return false;
        }
        self.rows.extend(rows.iter().cloned());
        self.bytes += extra;
        true
    }
}

/// Identifies one in-memory filter run. A load, a newer filter request, an
/// order change or a newer filter run supersedes it without touching rows.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FilterTicket {
    generation: u64,
    request: u64,
    order: ViewOrder,
    filter: RowFilter,
    raw_rows: usize,
}

/// The decoration snapshot a filter worker applies to the rows it keeps. The
/// model's tags/grouping state is copied once per filter switch, not per row,
/// so the worker can decorate and order without touching the Qt thread.
#[derive(Clone, Default)]
struct FilterDecorate {
    grouping: Grouping,
    tags_cache: HashMap<String, TagAssignment>,
    base: String,
}

fn decorate_rows_snapshot(
    rows: &mut [StoredRow],
    grouping: Grouping,
    tags_cache: &HashMap<String, TagAssignment>,
    base: &str,
) {
    if grouping.active() {
        assign_groups(rows, grouping);
    }
    if !tags_cache.is_empty() {
        decorate_tags(rows, tags_cache, base);
        if grouping.active() {
            assign_groups(rows, grouping);
        }
    }
}

/// The pure half of the in-memory filter switch: clone the rows the filter
/// keeps, strip stale view state (selection, group/tag decoration), decorate
/// them for the current view, and order them. `presorted` skips the sort when
/// filtering a cache that is already in the current metadata order, which
/// preserves the relative order of the kept rows.
fn filter_rows_for_listing(
    raw: &[StoredRow],
    filter: &RowFilter,
    order: ViewOrder,
    decorate: &FilterDecorate,
    presorted: bool,
) -> Vec<StoredRow> {
    let cutoff = filter.modified_cutoff();
    let mut rows = Vec::new();
    for row in raw {
        if !filter.keeps(row, cutoff) {
            continue;
        }
        let mut kept = row.clone();
        kept.selected = false;
        kept.group_label.clear();
        kept.group_rank = 0;
        kept.tags = TagAssignment::default();
        rows.push(kept);
    }
    decorate_rows_snapshot(
        &mut rows,
        decorate.grouping,
        &decorate.tags_cache,
        &decorate.base,
    );
    if !presorted {
        sort_rows(&mut rows, &order);
    }
    rows
}

/// ASCII-case-insensitive substring test for the name filter. The needle is
/// already folded; the haystack is scanned without allocating a lowercased
/// copy, because the predicate runs once per row per batch, and the rows
/// arrive on the enumeration hot path. Non-ASCII bytes compare as-is: Windows
/// name matching is ASCII case rules, and a CJK filename has no case to fold.
fn ascii_fold_contains(haystack: &str, needle: &str) -> bool {
    let hay = haystack.as_bytes();
    let ned = needle.as_bytes();
    if ned.is_empty() {
        return true;
    }
    if hay.len() < ned.len() {
        return false;
    }
    'windows: for start in 0..=hay.len() - ned.len() {
        for offset in 0..ned.len() {
            if hay[start + offset].to_ascii_lowercase() != ned[offset] {
                continue 'windows;
            }
        }
        return true;
    }
    false
}

/// Name-chip predicate. The needle is folded by [`set_filters`]; an all-ASCII
/// name/needle pair has no Hanzi for the Pinyin matcher to match, so every
/// whitespace-separated token is just an ASCII-folded substring. Skipping
/// `matches_query` avoids repeating that scan and the Pinyin bookkeeping for
/// every non-matching row.
fn row_name_matches_needle(name: &str, needle: &str) -> bool {
    if name.is_ascii() && needle.is_ascii() {
        if !needle
            .as_bytes()
            .iter()
            .any(|byte| byte.is_ascii_whitespace())
        {
            return ascii_fold_contains(name, needle);
        }
        return needle
            .split_whitespace()
            .all(|token| ascii_fold_contains(name, token));
    }
    ascii_fold_contains(name, needle) || dae_core::pinyin::matches_query(name, needle)
}

/// The fields the ordering rules read. Implemented by [`StoredRow`] and by the
/// snapshot the completion sort hands to its worker, so both use one copy of
/// the comparator.
trait SortFields {
    fn sort_kind(&self) -> EntryKind;
    fn sort_name(&self) -> &str;
    fn sort_size(&self) -> Option<u64>;
    fn sort_modified_at(&self) -> Option<u64>;
    fn sort_created_at(&self) -> Option<u64>;
    /// The row's path suffix. Every row of one listing hangs off the same
    /// base, so comparing these is the full-path order without building a
    /// string per comparison; a patched row from another directory sorts by
    /// its own spelling, which is the only case where the base would matter.
    fn sort_path(&self) -> &str;
    fn sort_tag(&self) -> &str;
    fn sort_group(&self) -> (i64, &str);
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

/// Orders two rows for display.
///
/// The rules reproduce the Tauri shell's comparator: folders lead in both
/// directions when `foldersFirst` is on, the active key is scaled by the
/// direction, and the name breaks ties ascending so equal sizes/timestamps
/// still have one order.
fn compare_rows<T: SortFields>(left: &T, right: &T, order: &ViewOrder) -> Ordering {
    if order.grouping.active() {
        let (left_rank, left_label) = left.sort_group();
        let (right_rank, right_label) = right.sort_group();
        let groups = left_rank
            .cmp(&right_rank)
            .then_with(|| natural_cmp(left_label, right_label));
        let groups = match order.order {
            SortOrder::Asc => groups,
            SortOrder::Desc => groups.reverse(),
        };
        if groups != Ordering::Equal {
            return groups;
        }
    }

    // Untagged rows sort after tagged ones in both directions: "no tag" is
    // not a value that belongs at either end of the tag order.
    if order.key == SortKey::Tag {
        let left_empty = left.sort_tag().is_empty();
        let right_empty = right.sort_tag().is_empty();
        if left_empty != right_empty {
            return if left_empty {
                Ordering::Greater
            } else {
                Ordering::Less
            };
        }
    }

    let folders = order
        .folders
        .rank(left.sort_kind())
        .cmp(&order.folders.rank(right.sort_kind()));
    if folders != Ordering::Equal {
        return folders;
    }

    let primary = match order.key {
        SortKey::Name => natural_cmp(left.sort_name(), right.sort_name()),
        SortKey::Modified => left
            .sort_modified_at()
            .unwrap_or(0)
            .cmp(&right.sort_modified_at().unwrap_or(0)),
        SortKey::Created => left
            .sort_created_at()
            .unwrap_or(0)
            .cmp(&right.sort_created_at().unwrap_or(0)),
        SortKey::Size => left
            .sort_size()
            .unwrap_or(0)
            .cmp(&right.sort_size().unwrap_or(0)),
        SortKey::Path => natural_cmp(left.sort_path(), right.sort_path()),
        SortKey::Tag => natural_cmp(left.sort_tag(), right.sort_tag()),
        SortKey::Type => {
            let left_category = category_of(left.sort_kind(), left.sort_name());
            let right_category = category_of(right.sort_kind(), right.sort_name());
            category_rank(left_category)
                .cmp(&category_rank(right_category))
                .then_with(|| {
                    natural_cmp(
                        extension_of(left.sort_name()),
                        extension_of(right.sort_name()),
                    )
                })
        }
    };
    let primary = match order.order {
        SortOrder::Asc => primary,
        SortOrder::Desc => primary.reverse(),
    };
    if primary != Ordering::Equal {
        return primary;
    }

    natural_cmp(left.sort_name(), right.sort_name())
}

fn sort_rows(rows: &mut [StoredRow], order: &ViewOrder) {
    rows.sort_by(|left, right| compare_rows(left, right, order));
}

/// The same stable row order, keeping each row's old index so a layout change
/// can remap Qt's persistent indexes. The tuple is `(row, old index)`; the
/// returned `old_to_new[old]` is the row's new position.
fn sort_indexed_rows(
    mut rows: Vec<(StoredRow, u32)>,
    order: &ViewOrder,
) -> (Vec<StoredRow>, Vec<u32>) {
    rows.sort_by(|left, right| compare_rows(&left.0, &right.0, order));
    let len = rows.len();
    let mut old_to_new = vec![0u32; len];
    let mut out = Vec::with_capacity(len);
    for (new_index, (row, old_index)) in rows.into_iter().enumerate() {
        old_to_new[old_index as usize] = new_index as u32;
        out.push(row);
    }
    (out, old_to_new)
}

fn sort_rows_with_indices(
    rows: Vec<StoredRow>,
    order: &ViewOrder,
) -> (Vec<StoredRow>, Vec<u32>) {
    let indexed = rows
        .into_iter()
        .enumerate()
        .map(|(index, row)| (row, index as u32))
        .collect();
    sort_indexed_rows(indexed, order)
}

fn tree_norm_key(path: &str) -> String {
    dae_core::fs::compare::normalize_status_key(path)
}

fn sort_tree_preserving_hierarchy(
    rows: Vec<StoredRow>,
    order: &ViewOrder,
    base: &str,
) -> Vec<StoredRow> {
    sort_tree_preserving_hierarchy_with_indices(rows, order, base).0
}

fn sort_tree_preserving_hierarchy_with_indices(
    rows: Vec<StoredRow>,
    order: &ViewOrder,
    base: &str,
) -> (Vec<StoredRow>, Vec<u32>) {
    let mut top = Vec::new();
    let mut children_map: HashMap<String, Vec<(StoredRow, u32)>> = HashMap::new();
    for (index, row) in rows.into_iter().enumerate() {
        let indexed = (row, index as u32);
        if indexed.0.tree_depth <= 0 || indexed.0.tree_parent_path.is_empty() {
            top.push(indexed);
        } else {
            children_map
                .entry(tree_norm_key(&indexed.0.tree_parent_path))
                .or_default()
                .push(indexed);
        }
    }
    top.sort_by(|left, right| compare_rows(&left.0, &right.0, order));

    fn emit_subtree(
        row: (StoredRow, u32),
        order: &ViewOrder,
        base: &str,
        map: &mut HashMap<String, Vec<(StoredRow, u32)>>,
        out: &mut Vec<(StoredRow, u32)>,
    ) {
        let key = tree_norm_key(&row.0.full_path(base));
        let expanded = row.0.tree_expanded;
        out.push(row);
        if expanded {
            if let Some(mut children) = map.remove(&key) {
                children.sort_by(|left, right| compare_rows(&left.0, &right.0, order));
                for child in children {
                    emit_subtree(child, order, base, map, out);
                }
            }
        }
    }

    let mut ordered = Vec::with_capacity(top.len() + children_map.values().map(|v| v.len()).sum::<usize>());
    for root in top {
        emit_subtree(root, order, base, &mut children_map, &mut ordered);
    }
    let len = ordered.len();
    let mut old_to_new = vec![0u32; len];
    let mut out = Vec::with_capacity(len);
    for (new_index, (row, old_index)) in ordered.into_iter().enumerate() {
        old_to_new[old_index as usize] = new_index as u32;
        out.push(row);
    }
    (out, old_to_new)
}

/// One row reduced to the fields the comparator reads. The completion sort
/// hands these to a worker so the GUI thread keeps its rows (and paints them)
/// while the ordering is computed.
struct SortEntry {
    name: String,
    path: Option<String>,
    kind: EntryKind,
    size: Option<u64>,
    modified_at: Option<u64>,
    created_at: Option<u64>,
    tags: TagAssignment,
    group_label: String,
    group_rank: i64,
}

impl SortFields for SortEntry {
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

fn sort_snapshot(rows: &[StoredRow]) -> Vec<SortEntry> {
    rows.iter()
        .map(|row| SortEntry {
            name: row.name.clone(),
            path: row.path.clone(),
            kind: row.kind,
            size: row.size,
            modified_at: row.modified_at,
            created_at: row.created_at,
            tags: row.tags.clone(),
            group_label: row.group_label.clone(),
            group_rank: row.group_rank,
        })
        .collect()
}

/// Indices into `entries`, in display order. The index comparison is the
/// stable-sort tie breaker: [`sort_rows`] keeps equal names in arrival order,
/// and an unstable sort over indices has to reproduce that explicitly.
fn sort_permutation(entries: &[SortEntry], order: &ViewOrder) -> Vec<u32> {
    let mut perm: Vec<u32> = (0..entries.len() as u32).collect();
    // The index tie breaker makes the order total, so an unstable sort over
    // the 4-byte indices produces exactly what the stable row sort does.
    perm.sort_unstable_by(|&left, &right| {
        compare_rows(&entries[left as usize], &entries[right as usize], order)
            .then_with(|| left.cmp(&right))
    });
    perm
}

/// Identifies one worker sort: the model state it was started for and the
/// request that owns it. The request token lets a newer interactive sort
/// supersede an older one without waiting for a load.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SortTicket {
    generation: u64,
    rows: usize,
    order: ViewOrder,
    request: u64,
}

/// Whether `ticket`'s permutation still describes the model. A load changes
/// the generation, a newer sort changes the request (or the order), a row edit
/// changes the row count, and a malformed permutation is refused before it can
/// lose rows.
fn worker_sort_is_current(
    closed: bool,
    current_generation: u64,
    current_rows: usize,
    current_order: ViewOrder,
    current_request: u64,
    ticket: SortTicket,
    perm: &[u32],
) -> bool {
    !closed
        && current_generation == ticket.generation
        && current_rows == ticket.rows
        && current_order == ticket.order
        && current_request == ticket.request
        && is_permutation(perm, ticket.rows)
}

fn is_permutation(perm: &[u32], len: usize) -> bool {
    if perm.len() != len {
        return false;
    }
    let mut seen = vec![false; len];
    for &index in perm {
        let index = index as usize;
        if index >= len || seen[index] {
            return false;
        }
        seen[index] = true;
    }
    true
}

/// Reorders `rows` so that `perm[position]` is the old index of the row that
/// lands there. Returns `None` and leaves the input alone when `perm` is not a
/// permutation, so a bad worker result cannot lose rows.
fn apply_permutation(rows: Vec<StoredRow>, perm: &[u32]) -> Option<Vec<StoredRow>> {
    if !is_permutation(perm, rows.len()) {
        return None;
    }
    let mut slots: Vec<Option<StoredRow>> = rows.into_iter().map(Some).collect();
    Some(
        perm.iter()
            .map(|&index| slots[index as usize].take().expect("checked permutation"))
            .collect(),
    )
}

fn rows_are_sorted(rows: &[StoredRow], order: &ViewOrder) -> bool {
    rows.windows(2)
        .all(|pair| compare_rows(&pair[0], &pair[1], order) != Ordering::Greater)
}

/// Filters a group by its id. The UI maps these ids to localized labels; the
/// model keeps them language-neutral so a section header is translated once,
/// not per row.
const GROUP_TAG_LESS: i64 = i64::MAX;

/// Computes the section label and ordering rank for every row.
///
/// Runs once per grouping change (and once per streamed batch, so the rows
/// arriving under an active grouping already carry their header). The
/// comparator then reads two plain values, which is what lets the worker sort
/// stay allocation-free.
fn assign_groups(rows: &mut [StoredRow], grouping: Grouping) {
    if !grouping.active() {
        for row in rows {
            row.group_label.clear();
            row.group_rank = 0;
        }
        return;
    }

    let definitions = if grouping.key == GroupKey::Tag {
        dae_core::fs::tags::definitions()
    } else {
        Vec::new()
    };

    for row in rows {
        let (rank, label) = group_of(row, grouping, &definitions);
        row.group_rank = rank;
        row.group_label = label;
    }
}

fn group_of(
    row: &StoredRow,
    grouping: Grouping,
    definitions: &[dae_core::fs::tags::TagDefinition],
) -> (i64, String) {
    match grouping.key {
        GroupKey::None => (0, String::new()),
        GroupKey::Name => {
            let label = row
                .name
                .chars()
                .next()
                .map(|character| {
                    let mut folded = character.to_uppercase();
                    folded.next().unwrap_or('#').to_string()
                })
                // Digits get the `#` bucket: a numeric first character is
                // not a letter group, which is what file managers have always
                // done.
                .filter(|label| label.chars().next().is_some_and(char::is_alphabetic))
                .unwrap_or_else(|| "#".to_owned());
            (0, label)
        }
        GroupKey::Modified => date_group(row.modified_at, grouping.date),
        // A fallback value is still the best bucket the file system has; the
        // header names the grouping, and the created column carries the
        // fallback note.
        GroupKey::Created => date_group(row.created_at, grouping.date),
        GroupKey::Size => {
            if row.kind == EntryKind::Directory {
                return (3, "—".to_owned());
            }
            const MIB: u64 = 1024 * 1024;
            let size = row.size.unwrap_or(0);
            if size < MIB {
                (0, "< 1 MB".to_owned())
            } else if size < 100 * MIB {
                (1, "1–100 MB".to_owned())
            } else {
                (2, "> 100 MB".to_owned())
            }
        }
        GroupKey::Type => {
            let category = category_of(row.kind, &row.name);
            (i64::from(category_rank(category)), category.to_owned())
        }
        GroupKey::Tag => {
            if row.tags.is_empty() {
                return (GROUP_TAG_LESS, String::new());
            }
            let mut ordered: Vec<(usize, &str)> = row
                .tags
                .ids()
                .iter()
                .filter_map(|id| {
                    definitions
                        .iter()
                        .position(|definition| definition.id == *id)
                        .map(|position| (position, definitions[position].name.as_str()))
                })
                .collect();
            ordered.sort_unstable_by_key(|(position, _)| *position);
            let label = ordered
                .into_iter()
                .map(|(_, name)| name)
                .collect::<Vec<_>>()
                .join(", ");
            let rank = row
                .tags
                .ids()
                .iter()
                .filter_map(|id| {
                    definitions
                        .iter()
                        .position(|definition| definition.id == *id)
                })
                .min()
                .map(|position| position as i64)
                .unwrap_or(GROUP_TAG_LESS - 1);
            (rank, label)
        }
    }
}

/// Stamps the tags already read onto a batch. A row under `base` is matched
/// either through a by-name map built over the cache (when the cache is smaller
/// than the batch) or through a `base + name` lookup in one reused buffer (when
/// a full cache would make rebuilding that map cost more than scanning the
/// batch). The second path keeps decorating a batch proportional to its own
/// rows: a 120k cache no longer charges every streamed batch a fresh map build.
/// Rows that spell their own path look that path up directly.
fn decorate_tags(
    rows: &mut [StoredRow],
    cache: &HashMap<String, TagAssignment>,
    base: &str,
) {
    if cache.is_empty() {
        return;
    }
    let by_name: Option<HashMap<&str, &TagAssignment>> = (cache.len() < rows.len()).then(|| {
        cache
            .iter()
            .filter_map(|(path, tags)| path.strip_prefix(base).map(|name| (name, tags)))
            .collect()
    });
    let mut key = String::new();
    for row in rows.iter_mut() {
        let tags = match &row.path {
            Some(path) => cache.get(path),
            None => match &by_name {
                Some(by_name) => by_name.get(row.name.as_str()).copied(),
                None => {
                    key.clear();
                    key.push_str(base);
                    key.push_str(&row.name);
                    cache.get(key.as_str())
                }
            },
        };
        if let Some(tags) = tags
            && row.tags != *tags
        {
            row.tags = tags.clone();
        }
    }
}

/// A date bucket's rank and label. The rank is `YYYYMMDD`-shaped so
/// lexicographic and numeric order agree; a missing timestamp sorts last.
fn date_group(timestamp: Option<u64>, granularity: GroupDate) -> (i64, String) {
    use chrono::TimeZone;
    let Some(timestamp) = timestamp else {
        return (GROUP_TAG_LESS, "—".to_owned());
    };
    let Some(moment) = chrono::Local
        .timestamp_millis_opt(timestamp as i64)
        .single()
    else {
        return (GROUP_TAG_LESS, "—".to_owned());
    };
    use chrono::Datelike;
    let year = moment.year();
    let month = moment.month();
    let day = moment.day();
    match granularity {
        GroupDate::Year => (i64::from(year) * 10_000, format!("{year}")),
        GroupDate::Month => (
            i64::from(year) * 10_000 + i64::from(month) * 100,
            format!("{year}-{month:02}"),
        ),
        GroupDate::Day => (
            i64::from(year) * 10_000 + i64::from(month) * 100 + i64::from(day),
            format!("{year}-{month:02}-{day:02}"),
        ),
    }
}

/// Case-insensitive natural ordering: `file2` sorts before `file10`.
///
/// `Intl.Collator` with `{numeric: true, sensitivity: "base"}` also folds
/// accents; Rust has no built-in collator here, so this covers the parts that
/// matter for file names (case, digits) and leaves diacritics compared by code
/// point.
///
/// This runs inside `sort_by` on the GUI thread, so it never allocates: the
/// lowercase form is walked from the original strings (see [`Folded`]) and a
/// digit run is compared where it sits instead of being collected into a
/// `String`. Sorting 120,000 names is 4.3× faster than the allocating version,
/// which is what the model's completion re-sort needed (see
/// `docs/decisions/listing-shell-costs.md` §2).
pub(crate) fn natural_cmp(left: &str, right: &str) -> Ordering {
    let mut left = Folded::new(left);
    let mut right = Folded::new(right);

    loop {
        // Digits are ASCII, so the folded stream carries them unchanged; a run
        // on both sides is compared as two slices of the original strings.
        if left.on_digit() && right.on_digit() {
            let ordering = left.compare_digits(&mut right);
            if ordering != Ordering::Equal {
                return ordering;
            }
            continue;
        }

        match (left.next(), right.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(left_char), Some(right_char)) => {
                let ordering = left_char.cmp(&right_char);
                if ordering != Ordering::Equal {
                    return ordering;
                }
            }
        }
    }
}

/// How many characters one source character may expand to when folded.
///
/// Unicode's SpecialCasing has a single multi-character lowercase mapping
/// (U+0130 → `i` + U+0307), so two would do; three leaves room for a case
/// mapping added later, and the tests assert the bound over every `char`.
const FOLDED_PENDING: usize = 3;

/// A `&str` walked one **lowercase** character at a time.
///
/// `char::to_lowercase` may yield more than one character; the extras wait in
/// `pending` until the next step asks for them, which keeps the stream equal to
/// `text.chars().flat_map(char::to_lowercase)` without building it. `at` is the
/// byte offset of the next character to fold, which is what a digit run needs in
/// order to compare in place.
struct Folded<'a> {
    text: &'a str,
    at: usize,
    pending: [char; FOLDED_PENDING],
    pending_len: usize,
    pending_at: usize,
}

impl<'a> Folded<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            at: 0,
            pending: ['\0'; FOLDED_PENDING],
            pending_len: 0,
            pending_at: 0,
        }
    }

    /// The next character of the lowercase stream.
    fn next(&mut self) -> Option<char> {
        if self.pending_at < self.pending_len {
            self.pending_at += 1;
            return Some(self.pending[self.pending_at - 1]);
        }

        let character = self.text[self.at..].chars().next()?;
        self.at += character.len_utf8();
        // Every ASCII character folds to exactly one character, and most names
        // are ASCII, so this is the path the sort spends its time in.
        if character.is_ascii() {
            return Some(character.to_ascii_lowercase());
        }

        let mut len = 0;
        for folded in character.to_lowercase() {
            if len < FOLDED_PENDING {
                self.pending[len] = folded;
            }
            len += 1;
        }
        debug_assert!(
            len <= FOLDED_PENDING,
            "U+{:04X} expands to {len} lowercase characters",
            character as u32
        );
        self.pending_len = len.min(FOLDED_PENDING);
        self.pending_at = if self.pending_len == 0 { 0 } else { 1 };
        Some(self.pending[0])
    }

    /// Whether the next character is an ASCII digit and no folded expansion is
    /// still waiting — the state in which a run can be compared in place.
    fn on_digit(&self) -> bool {
        self.pending_at == self.pending_len
            && self
                .text
                .as_bytes()
                .get(self.at)
                .is_some_and(u8::is_ascii_digit)
    }

    /// Compares this side's digit run against `other`'s and advances both past
    /// it: numeric value first (length after leading zeros, then the digits),
    /// then fewer leading zeros, the way the collator breaks `file1` vs `file01`.
    fn compare_digits(&mut self, other: &mut Self) -> Ordering {
        let (left_start, left_end) = digit_run(self.text, self.at);
        let (right_start, right_end) = digit_run(other.text, other.at);
        let left = &self.text[left_start..left_end];
        let right = &other.text[right_start..right_end];
        let ordering = left
            .len()
            .cmp(&right.len())
            .then_with(|| left.cmp(right))
            .then_with(|| (left_end - self.at).cmp(&(right_end - other.at)));
        self.at = left_end;
        other.at = right_end;
        ordering
    }
}

/// The bounds of the digit run at `at`, with leading zeros excluded from the
/// start. `0` is a digit too, so a run of zeros comes back empty — its length
/// still matters for the tie-break in [`Folded::compare_digits`].
fn digit_run(text: &str, at: usize) -> (usize, usize) {
    let bytes = text.as_bytes();
    let mut end = at;
    while bytes.get(end).is_some_and(u8::is_ascii_digit) {
        end += 1;
    }
    let mut start = at;
    while start < end && bytes[start] == b'0' {
        start += 1;
    }
    (start, end)
}

pub(crate) fn extension_of(name: &str) -> &str {
    name.rsplit_once('.')
        .map(|(_, extension)| extension)
        .filter(|extension| !extension.is_empty())
        .unwrap_or("")
}

/// Case-insensitive wildcard matcher supporting `*` and `?`, plus comma- or
/// semicolon-separated pattern lists. Patterns without wildcards match as a
/// case-insensitive substring.
pub(crate) fn wildcard_matches(pattern: &str, name: &str) -> bool {
    let text: Vec<char> = name.chars().flat_map(char::to_lowercase).collect();
    let mut saw_pattern = false;
    for raw in pattern.split([',', ';']) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        saw_pattern = true;
        let pat: Vec<char> = trimmed.chars().flat_map(char::to_lowercase).collect();
        if pat.contains(&'*') || pat.contains(&'?') {
            if single_wildcard_matches(&pat, &text) {
                return true;
            }
        } else if pat.len() <= text.len()
            && text.windows(pat.len()).any(|window| window == pat.as_slice())
        {
            return true;
        }
    }
    let _ = saw_pattern;
    false
}

fn single_wildcard_matches(pattern: &[char], text: &[char]) -> bool {
    let (mut p, mut t) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut match_t = 0usize;
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            match_t = t;
            p += 1;
        } else if let Some(star_idx) = star {
            p = star_idx + 1;
            match_t += 1;
            t = match_t;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

/// The coarse kind the built-in glyph set paints.
pub(crate) fn category_of(kind: EntryKind, name: &str) -> &'static str {
    dae_core::types::category_of(kind, name)
}

fn category_for_extension(extension: &str) -> &'static str {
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

fn family_label(family: &str) -> &'static str {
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

fn category_rank(category: &str) -> u8 {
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

/// Rows collected while the directory already on screen is re-read. The old
/// rows stay visible until this is complete, so the view never shows an empty
/// model between the two listings.
#[derive(Default)]
struct RefreshStage {
    rows: Vec<StoredRow>,
    base: String,
    path: String,
}

/// A completed refresh whose rows are waiting for a worker to order them.
/// The ticket travels with the stage: an interactive re-sort may take the
/// request token mid-flight, and the reply must re-launch under the new order
/// rather than drop the refresh — the re-read still has to land.
struct RefreshSort {
    stage: RefreshStage,
    ticket: SortTicket,
}

/// A Git command the branch panel or status chip can start. Kept as one enum
/// so the busy flag, failure relay and post-success refresh live in one place.
enum GitOperation {
    Checkout { name: String, remote: bool },
    Create { name: String, checkout: bool },
    Fetch,
    Pull,
    Push,
    Sync,
}

impl GitOperation {
    fn kind(&self) -> &'static str {
        match self {
            Self::Checkout { .. } => "checkout",
            Self::Create { .. } => "create",
            Self::Fetch => "fetch",
            Self::Pull => "pull",
            Self::Push => "push",
            Self::Sync => "sync",
        }
    }

    fn success_message(&self) -> String {
        match self {
            Self::Checkout { name, .. } => format!("Switched to branch {name}"),
            Self::Create { name, .. } => format!("Created branch {name}"),
            Self::Fetch => "Fetched remote updates".to_owned(),
            Self::Pull => "Pulled remote updates".to_owned(),
            Self::Push => "Pushed to remote".to_owned(),
            Self::Sync => "Synced with remote".to_owned(),
        }
    }
}

macro_rules! notifying_setters {
    ($($setter:ident($ty:ty) => $field:ident, $notify:ident;)*) => {
        $(fn $setter(&mut self, value: $ty) {
            self.$field = value;
            self.$notify();
        })*
    };
}

#[qobject(Base = QAbstractItemModel, NoQmlElement, ConvertToCamelCase)]
mod rows {
    use super::*;

    pub struct DirectoryListModel {
        loaded: i32,
        images: i32,
        files: i32,
        folders: i32,
        /// Per-family file counts of the finished listing, as JSON. See the
        /// property declaration above for the shape.
        family_counts: String,
        /// Per-section row counts of the finished listing, as JSON.
        group_counts: String,
        newest_modified: String,
        /// Rows currently selected, published as the `selectedCount` property so
        /// the status bar never recounts the selection.
        selected_count: i32,
        /// Byte total of the selected files, already formatted.
        selected_size_text: String,
        finished: bool,
        status: String,
        path: String,
        /// The ancestors of `path`, as the breadcrumb bar reads them. Both lists
        /// come from the same `Vec<Breadcrumb>`, so they always pair up index for
        /// index.
        breadcrumb_names: Vec<String>,
        breadcrumb_paths: Vec<String>,
        rows: Vec<StoredRow>,
        base: String,
        /// `Some` while a same-directory refresh runs; the rows above are the
        /// previous listing until the stage is swapped in.
        refresh: Option<RefreshStage>,
        /// `Some` while a completed refresh waits for its worker sort; the rows
        /// are the replacement listing, not yet diffed against the visible one.
        refresh_sort: Option<RefreshSort>,
        stream_id: Option<String>,
        generation: u64,
        /// Rows came from a network backend. Their `name` is the only part that
        /// carries a file extension, so the icon URL is built from it rather than
        /// from the full path. Exposed to QML so local-only actions can be gated.
        remote: bool,
        /// This model's identity in the core watcher registry. One id for the
        /// model's whole life: navigation re-targets the observation rather than
        /// minting a new one, so a slow arm cannot leave a stale watcher behind.
        watcher_id: String,
        /// A change arrived while a read was in flight. Re-reading now would cancel
        /// that read, so the reload waits for it to finish instead.
        reload_pending: bool,
        /// The last read failed, so the rows on screen are not a listing of `path`.
        /// A watcher patch must not add to or edit them; only a read can recover.
        load_failed: bool,
        /// `dispose` ran and released the watcher; a reload already queued on the
        /// Qt thread must not revive a closed model.
        closed: bool,
        /// A sort is running on a worker. Patches are refused while it is: they
        /// plan insertions against the row order, and the rows are still in their
        /// old order until the permutation lands.
        sorting: bool,
        /// Identifies the newest worker sort. A reply carrying an older value is
        /// stale even when the generation and row count still match, which is how
        /// an interactive re-sort can be superseded without a load.
        sort_request: u64,
        order: ViewOrder,
        filter: RowFilter,
        /// Live in-memory filter text from `/` instant filter bar. Empty when
        /// inactive.
        instant_filter: String,
        /// Snapshot of all filter-eligible rows kept only while `instant_filter`
        /// is active so keystrokes filter in memory without disk reloads.
        instant_unfiltered: Option<Vec<StoredRow>>,
        /// Unfiltered rows retained for in-memory filter switches. `None` when
        /// the visible rows already are the unfiltered listing or when the
        /// listing exceeded the cache budget.
        filter_cache: Option<Arc<Vec<StoredRow>>>,
        /// The metadata order `filter_cache` is already sorted under, when
        /// known. `None` means a worker must sort the filtered rows.
        filter_cache_order: Option<ViewOrder>,
        /// Raw rows collected while a filtered listing streams in; promoted to
        /// `filter_cache` at completion when within budget.
        filter_build: Option<FilterCacheBuild>,
        /// Whether the raw filter cache covers rows inside hidden directories.
        /// A flattened crawl with hidden excluded never visited those
        /// directories, so turning hidden rows on has to re-read instead of
        /// filtering an incomplete cache.
        filter_cache_hidden: bool,
        /// Lets a newer filter request, load or order change supersede a
        /// worker's result without touching the rows.
        filter_request: u64,
        /// True while a filter worker runs; watcher patches and reloads
        /// serialize behind it.
        filtering: bool,
        /// True while a lazy local listing's metadata fill is still landing.
        /// Sorting or filtering by metadata re-reads eagerly instead of acting
        /// on rows whose size/date are not filled yet.
        metadata_pending: bool,
        /// Token → row index for rows still waiting on the lazy fill; built on
        /// the first metadata batch and dropped when the fill finishes or the
        /// rows are reordered.
        metadata_index: Option<HashMap<u32, usize>>,
        /// When true, recursively flat-lists nested files from subdirectories.
        flattened: bool,
        /// When true, list view rows show expand/collapse disclosure triangles.
        tree_mode: bool,
        /// True when the active path resides inside a writable `.zip` archive.
        writable_archive: bool,
        /// True when dual-pane comparison badges are displayed on this model.
        compare_active: bool,
        /// True when only non-identical comparison rows should be displayed.
        compare_diff_only: bool,
        /// Normalized directory paths currently expanded in Tree-in-List mode.
        expanded_tree_dirs: HashSet<String>,
        tree_load_seq: u64,
        /// Normalized path key -> comparison status (`onlyLeft`, `onlyRight`, `newer`, `older`, `diffHash`, `same`).
        compare_statuses: HashMap<String, String>,
        /// Unfiltered row snapshot retained while `compare_diff_only` hides `same` rows.
        compare_unfiltered: Option<Vec<StoredRow>>,
        /// The name/kind/date/size chips can hide rows. The hidden-file switch
        /// is excluded: hiding dotfiles is the default, not a narrow filter.
        /// Empty states read this to say "no matches" instead of "the folder
        /// is empty" when the listing is zero only because of a filter.
        entry_filters_active: bool,
        /// Which rows are selected. The flags live on the rows; this is the index
        /// that keeps a click from scanning the whole listing.
        selection: Selection,
        /// The worktree root and the branch facts the status bar paints. Written
        /// together from one branch listing; the status-only refresh leaves the
        /// branch lists alone so a 1000-branch repository is not re-enumerated on
        /// every directory reload.
        git_root: String,
        git_branch: String,
        git_detached: bool,
        git_has_upstream: bool,
        git_ahead: i32,
        git_behind: i32,
        git_busy: bool,
        git_remotes: Vec<String>,
        git_local_branches: Vec<String>,
        git_remote_branches: Vec<String>,
        git_current_branch: String,
        /// Direct children with a working-tree change, keyed by name. Kept beside
        /// the rows rather than inside `StoredRow`: a status refresh must not make
        /// the row diff treat the whole directory as changed.
        git_entries: HashMap<String, GitEntryStatusKind>,
        /// The same entries keyed by ASCII-lowercased name, so the `ROLE_GIT`
        /// read of a clean row — the common case — is a hash lookup instead of a
        /// scan over every dirty entry (`git_badge`). Kept in lockstep with
        /// `git_entries`; two entries differing only in case keep the first one
        /// folded, where the old scan's pick was iteration-order anyway.
        git_entries_folded: HashMap<String, GitEntryStatusKind>,
        /// Tag ids per full path, filled in batches after the listing lands.
        /// Keyed by path rather than stored on the row so a refresh can carry the
        /// ids over when a row's metadata changed but its path did not.
        tags_cache: HashMap<String, TagAssignment>,
        /// Drops a tag read that lands after a load or a newer read.
        tag_generation: u64,
        /// Every row's tags have been read, so a tag sort does not have to start
        /// another pass.
        tags_complete: bool,
        /// The tag definitions, read once per load and after an edit in the tag
        /// manager. `data()` runs per visible cell, so it must not open
        /// `tags.toml`.
        tag_definitions: Vec<dae_core::fs::tags::TagDefinition>,
        /// The shown directory is entirely untracked; every child gets the `U`
        /// badge without an entry per file.
        git_directory_untracked: bool,
        /// Drops a Git read that lands after the user navigated away or a newer
        /// request replaced it.
        git_generation: u64,
        /// Byte totals for directories the user asked to measure, keyed by full
        /// path. Folders are never walked during enumeration; this map only holds
        /// the totals a "calculate size" pass returned.
        folder_sizes: HashMap<String, u64>,
    }

    impl Default for DirectoryListModel {
        fn default() -> Self {
            Self {
                loaded: 0,
                images: 0,
                files: 0,
                folders: 0,
                family_counts: String::new(),
                group_counts: String::new(),
                newest_modified: String::new(),
                selected_count: 0,
                selected_size_text: String::new(),
                finished: false,
                status: String::new(),
                path: String::new(),
                breadcrumb_names: Vec::new(),
                breadcrumb_paths: Vec::new(),
                rows: Vec::new(),
                base: String::new(),
                refresh: None,
                refresh_sort: None,
                stream_id: None,
                generation: 0,
                remote: false,
                watcher_id: next_watcher_id(),
                reload_pending: false,
                load_failed: false,
                closed: false,
                sorting: false,
                sort_request: 0,
                order: ViewOrder::default(),
                filter: RowFilter::default(),
                instant_filter: String::new(),
                instant_unfiltered: None,
                filter_cache: None,
                filter_cache_order: None,
                filter_build: None,
                filter_cache_hidden: false,
                filter_request: 0,
                filtering: false,
                metadata_pending: false,
                metadata_index: None,
                flattened: false,
                tree_mode: false,
                writable_archive: false,
                compare_active: false,
                compare_diff_only: false,
                expanded_tree_dirs: HashSet::new(),
                tree_load_seq: 0,
                compare_statuses: HashMap::new(),
                compare_unfiltered: None,
                entry_filters_active: false,
                selection: Selection::default(),
                git_root: String::new(),
                git_branch: String::new(),
                git_detached: false,
                git_has_upstream: false,
                git_ahead: 0,
                git_behind: 0,
                git_busy: false,
                git_remotes: Vec::new(),
                git_local_branches: Vec::new(),
                git_remote_branches: Vec::new(),
                git_current_branch: String::new(),
                git_entries: HashMap::new(),
                git_entries_folded: HashMap::new(),
                tags_cache: HashMap::new(),
                tag_generation: 0,
                tags_complete: false,
                tag_definitions: Vec::new(),
                git_directory_untracked: false,
                folder_sizes: HashMap::new(),
                git_generation: 0,
            }
        }
    }

    impl Drop for DirectoryListModel {
        fn drop(&mut self) {
            // `dispose` normally released this already; a model the shell let go
            // without disposing must not leave an OS watcher running.
            watch::unwatch_directory(self.watcher_id.clone());
        }
    }


    impl QAbstractItemModel for DirectoryListModel {
        fn index(&self, row: i32, column: i32, parent: &QModelIndex) -> QModelIndex {
            if parent.is_valid() || column != 0 || row < 0 || row as usize >= self.rows.len() {
                return QModelIndex::default();
            }
            self.create_index(row, column, 0)
        }

        fn parent(&self, _child: &QModelIndex) -> QModelIndex {
            QModelIndex::default()
        }

        fn column_count(&self, parent: &QModelIndex) -> i32 {
            if parent.is_valid() { 0 } else { 1 }
        }

        fn row_count(&self, parent: &QModelIndex) -> i32 {
            // A list model has one level: any valid parent has no children.
            if parent.is_valid() {
                0
            } else {
                self.rows.len() as i32
            }
        }

        fn data(&self, index: &QModelIndex, role: i32) -> QVariant {
            if !index.is_valid() || index.column() != 0 || index.row() < 0 {
                return QVariant::default();
            }
            let Some(row) = self.rows.get(index.row() as usize) else {
                return QVariant::default();
            };
            match role {
                ROLE_NAME => QVariant::from(&QString::from(row.name.as_str())),
                ROLE_PATH => QVariant::from(&QString::from(row.full_path(&self.base))),
                ROLE_RELATIVE => {
                    if self.flattened {
                        let full = row.full_path(&self.base);
                        let rel = dae_core::fs::flatten::relative_display_path(
                            &self.base, &full, &row.name,
                        );
                        QVariant::from(&QString::from(rel))
                    } else {
                        QVariant::from(&QString::from(row.name.as_str()))
                    }
                }
                // A folder's byte total is not known without walking it, so the
                // detail view shows an em dash instead of a made-up "0 B".
                ROLE_SIZE => {
                    let text = if row.kind == EntryKind::Directory {
                        self.folder_sizes
                            .get(&row.full_path(&self.base))
                            .map(|bytes| crate::format::size(*bytes))
                            .unwrap_or_else(|| "—".to_owned())
                    } else if !row.metadata_loaded {
                        "—".to_owned()
                    } else {
                        crate::format::size(row.size.unwrap_or(0))
                    };
                    QVariant::from(&QString::from(text))
                }
                ROLE_MODIFIED => QVariant::from(&QString::from(crate::format::timestamp(
                    row.modified_at.unwrap_or(0),
                ))),
                ROLE_IS_DIR => QVariant::from(&(row.kind == EntryKind::Directory)),
                ROLE_HIDDEN => QVariant::from(&row.hidden),
                ROLE_READ_ONLY => QVariant::from(&row.read_only),
                ROLE_SELECTED => QVariant::from(&row.selected),
                ROLE_ICON => {
                    // The desktop icon lookup cannot answer for a remote
                    // directory (a bare name is not a local path), so leave the
                    // URL empty and let the delegate paint its fallback square
                    // instead of asking the provider for an icon it cannot make.
                    let is_dir = row.kind == EntryKind::Directory;
                    if self.remote && is_dir {
                        return QVariant::from(&QString::default());
                    }
                    let url = crate::icons::source_for_entry(
                        &row.name,
                        is_dir,
                        !self.remote && row.executable,
                        // Explorer reads a `desktop.ini` icon for SYSTEM and
                        // READONLY directories only; see `directory_source`.
                        // A SYSTEM-only system folder must stay path-keyed or
                        // its custom icon collapses into the shared glyph.
                        !self.remote
                            && is_dir
                            && !dae_core::fs::attributes::has_custom_folder_icon(
                                row.attributes,
                                row.read_only,
                            ),
                        || {
                            if self.remote {
                                row.name.clone()
                            } else {
                                row.full_path(&self.base)
                            }
                        },
                        || icon_version(row),
                    );
                    QVariant::from(&QString::from(url.as_str()))
                }
                ROLE_ATTRIBUTES => QVariant::from(&row.attributes),
                ROLE_CLOUD_STATE => QVariant::from(&QString::from(
                    dae_core::fs::attributes::cloud_state(row.attributes),
                )),
                ROLE_CATEGORY => QVariant::from(&QString::from(category_of(row.kind, &row.name))),
                ROLE_EXTENSION => QVariant::from(&QString::from(extension_of(&row.name))),
                ROLE_THUMBNAIL => {
                    if row.kind != EntryKind::File
                        || extension_of(&row.name).is_empty()
                        || !(dae_core::fs::preview::is_thumbnail_path(&row.name)
                            || (!self.remote && dae_core::fs::thumbnails::is_supported_path(&row.name)))
                    {
                        return QVariant::from(&QString::default());
                    }
                    let path = row.full_path(&self.base);
                    QVariant::from(&QString::from(thumbnail_url(
                        self.remote,
                        &path,
                        &row.name,
                        row,
                    )))
                }
                ROLE_GIT => QVariant::from(&QString::from(git_badge(
                    &self.git_entries,
                    &self.git_entries_folded,
                    self.git_directory_untracked,
                    &row.name,
                ))),
                ROLE_CREATED => {
                    if let Some(ts) = row.created_at {
                        QVariant::from(&QString::from(crate::format::timestamp(ts).as_str()))
                    } else {
                        QVariant::from(&QString::from("—"))
                    }
                }
                ROLE_CREATED_FALLBACK => QVariant::from(&row.created_fallback),
                ROLE_TAGS => {
                    if row.tags.is_empty() {
                        QVariant::from(&QString::default())
                    } else {
                        QVariant::from(&QString::from(self.tag_names(row.tags.ids()).as_str()))
                    }
                }
                ROLE_TAG_IDS => {
                    if row.tags.is_empty() {
                        QVariant::from(&QString::default())
                    } else {
                        QVariant::from(&QString::from(row.tags.ids().join(",").as_str()))
                    }
                }
                ROLE_TAG_COLORS => {
                    if row.tags.is_empty() {
                        QVariant::from(&QString::default())
                    } else {
                        QVariant::from(&QString::from(self.tag_colors(row.tags.ids()).as_str()))
                    }
                }
                ROLE_GROUP => QVariant::from(&QString::from(row.group_label.as_str())),
                ROLE_TYPE_NAME => QVariant::from(&QString::from(type_label(row.kind, &row.name))),
                ROLE_MODIFIED_AT => QVariant::from(&(row.modified_at.unwrap_or(0) as f64)),
                ROLE_CREATED_AT => QVariant::from(&(row.created_at.unwrap_or(0) as f64)),
                ROLE_BROKEN_LINK => QVariant::from(&row.broken_link),
                ROLE_TREE_DEPTH => QVariant::from(&row.tree_depth),
                ROLE_TREE_EXPANDED => QVariant::from(&row.tree_expanded),
                ROLE_TREE_LOADING => QVariant::from(&row.tree_loading),
                ROLE_COMPARE_STATUS => {
                    if !self.compare_active || self.compare_statuses.is_empty() {
                        QVariant::from(&QString::default())
                    } else {
                        let key = tree_norm_key(&row.full_path(&self.base));
                        let status = self
                            .compare_statuses
                            .get(&key)
                            .map(String::as_str)
                            .unwrap_or("");
                        QVariant::from(&QString::from(status))
                    }
                }
                ROLE_SELECTED_PREV => {
                    let previous = index.row() > 0
                        && self
                            .rows
                            .get(index.row() as usize - 1)
                            .is_some_and(|row| row.selected);
                    QVariant::from(&previous)
                }
                ROLE_SELECTED_NEXT => {
                    let next = self
                        .rows
                        .get(index.row() as usize + 1)
                        .is_some_and(|row| row.selected);
                    QVariant::from(&next)
                }
                _ => QVariant::default(),
            }
        }

        fn role_names(&self) -> QHash_i32_QByteArray {
            let mut roles = QHash_i32_QByteArray::default();
            roles.insert(ROLE_NAME, QByteArray::from("fileName"));
            roles.insert(ROLE_PATH, QByteArray::from("filePath"));
            roles.insert(ROLE_RELATIVE, QByteArray::from("relativePath"));
            roles.insert(ROLE_SIZE, QByteArray::from("sizeText"));
            roles.insert(ROLE_MODIFIED, QByteArray::from("modifiedText"));
            roles.insert(ROLE_IS_DIR, QByteArray::from("isDir"));
            roles.insert(ROLE_HIDDEN, QByteArray::from("hidden"));
            roles.insert(ROLE_READ_ONLY, QByteArray::from("readOnly"));
            roles.insert(ROLE_ICON, QByteArray::from("iconSource"));
            roles.insert(ROLE_CATEGORY, QByteArray::from("category"));
            roles.insert(ROLE_EXTENSION, QByteArray::from("extension"));
            roles.insert(ROLE_THUMBNAIL, QByteArray::from("thumbnailSource"));
            roles.insert(ROLE_GIT, QByteArray::from("gitStatus"));
            roles.insert(ROLE_SELECTED, QByteArray::from("selected"));
            roles.insert(ROLE_CREATED, QByteArray::from("createdText"));
            roles.insert(ROLE_CREATED_FALLBACK, QByteArray::from("createdFallback"));
            roles.insert(ROLE_TAGS, QByteArray::from("tagNames"));
            roles.insert(ROLE_TAG_IDS, QByteArray::from("tagIds"));
            roles.insert(ROLE_TAG_COLORS, QByteArray::from("tagColors"));
            roles.insert(ROLE_GROUP, QByteArray::from("groupLabel"));
            roles.insert(ROLE_TYPE_NAME, QByteArray::from("typeName"));
            roles.insert(ROLE_MODIFIED_AT, QByteArray::from("modifiedAt"));
            roles.insert(ROLE_SELECTED_PREV, QByteArray::from("previousSelected"));
            roles.insert(ROLE_SELECTED_NEXT, QByteArray::from("nextSelected"));
            roles.insert(ROLE_CREATED_AT, QByteArray::from("createdAt"));
            roles.insert(ROLE_BROKEN_LINK, QByteArray::from("brokenLink"));
            roles.insert(ROLE_TREE_DEPTH, QByteArray::from("treeDepth"));
            roles.insert(ROLE_TREE_EXPANDED, QByteArray::from("treeExpanded"));
            roles.insert(ROLE_TREE_LOADING, QByteArray::from("treeLoading"));
            roles.insert(ROLE_COMPARE_STATUS, QByteArray::from("compareStatus"));
            roles.insert(ROLE_ATTRIBUTES, QByteArray::from("attributes"));
            roles.insert(ROLE_CLOUD_STATE, QByteArray::from("cloudState"));
            roles
        }

    }

    impl DirectoryListModel {
        qproperty!("loaded", Member = loaded, Notify = loaded_changed);
        qproperty!("images", Member = images, Notify = images_changed);
        qproperty!("files", Member = files, Notify = files_changed);
        qproperty!("folders", Member = folders, Notify = folders_changed);
        qproperty!("familyCounts", Member = family_counts, Notify = family_counts_changed);
        qproperty!("groupCounts", Member = group_counts, Notify = group_counts_changed);
        qproperty!("newestModifiedText", Member = newest_modified, Notify = newest_modified_changed);
        qproperty!("selectedCount", Member = selected_count, Notify = selected_count_changed);
        qproperty!("selectedSizeText", Member = selected_size_text, Notify = selected_size_text_changed);
        qproperty!("finished", Member = finished, Notify = finished_changed);
        qproperty!("instantFilter", Member = instant_filter, Notify = instant_filter_changed);
        qproperty!("flattened", Member = flattened, Notify = flattened_changed);
        qproperty!("treeMode", Member = tree_mode, Notify = tree_mode_changed);
        qproperty!("writableArchive", Member = writable_archive, Notify = writable_archive_changed);
        qproperty!("compareActive", Member = compare_active, Notify = compare_active_changed);
        qproperty!("compareDiffOnly", Member = compare_diff_only, Notify = compare_diff_only_changed);
        qproperty!("entryFiltersActive", Member = entry_filters_active, Notify = entry_filters_active_changed);
        qproperty!("status", Member = status, Notify = status_changed);
        qproperty!("path", Member = path, Notify = path_changed);
        qproperty!("breadcrumbNames", Member = breadcrumb_names, Notify = breadcrumb_names_changed);
        qproperty!("breadcrumbPaths", Member = breadcrumb_paths, Notify = breadcrumb_paths_changed);
        qproperty!("remote", Member = remote, Notify = remote_changed);
        qproperty!("gitRoot", Member = git_root, Notify = git_root_changed);
        qproperty!("gitBranch", Member = git_branch, Notify = git_branch_changed);
        qproperty!("gitDetached", Member = git_detached, Notify = git_detached_changed);
        qproperty!("gitHasUpstream", Member = git_has_upstream, Notify = git_has_upstream_changed);
        qproperty!("gitAhead", Member = git_ahead, Notify = git_ahead_changed);
        qproperty!("gitBehind", Member = git_behind, Notify = git_behind_changed);
        qproperty!("gitBusy", Member = git_busy, Notify = git_busy_changed);
        qproperty!("gitRemotes", Member = git_remotes, Notify = git_remotes_changed);
        qproperty!("gitLocalBranches", Member = git_local_branches, Notify = git_local_branches_changed);
        qproperty!("gitRemoteBranches", Member = git_remote_branches, Notify = git_remote_branches_changed);
        qproperty!("gitCurrentBranch", Member = git_current_branch, Notify = git_current_branch_changed);

        #[qsignal]
        fn loaded_changed(&mut self);
        #[qsignal]
        fn images_changed(&mut self);
        #[qsignal]
        fn files_changed(&mut self);
        #[qsignal]
        fn folders_changed(&mut self);
        #[qsignal]
        fn family_counts_changed(&mut self);
        #[qsignal]
        fn group_counts_changed(&mut self);
        #[qsignal]
        fn newest_modified_changed(&mut self);
        #[qsignal]
        fn selected_count_changed(&mut self);
        #[qsignal]
        fn selected_size_text_changed(&mut self);
        #[qsignal]
        fn finished_changed(&mut self);
        #[qsignal]
        fn instant_filter_changed(&mut self);
        #[qsignal]
        fn flattened_changed(&mut self);
        #[qsignal]
        fn tree_mode_changed(&mut self);
        #[qsignal]
        fn writable_archive_changed(&mut self);
        #[qsignal]
        fn compare_active_changed(&mut self);
        #[qsignal]
        fn compare_diff_only_changed(&mut self);
        #[qsignal]
        fn archive_password_required(&mut self, archive_target: String, message: String);
        #[qsignal]
        fn entry_filters_active_changed(&mut self);
        #[qsignal]
        fn status_changed(&mut self);
        #[qsignal]
        fn path_changed(&mut self);
        #[qsignal]
        fn breadcrumb_names_changed(&mut self);
        #[qsignal]
        fn breadcrumb_paths_changed(&mut self);
        #[qsignal]
        fn remote_changed(&mut self);
        #[qsignal]
        fn git_root_changed(&mut self);
        #[qsignal]
        fn git_branch_changed(&mut self);
        #[qsignal]
        fn git_detached_changed(&mut self);
        #[qsignal]
        fn git_has_upstream_changed(&mut self);
        #[qsignal]
        fn git_ahead_changed(&mut self);
        #[qsignal]
        fn git_behind_changed(&mut self);
        #[qsignal]
        fn git_busy_changed(&mut self);
        #[qsignal]
        fn git_remotes_changed(&mut self);
        #[qsignal]
        fn git_local_branches_changed(&mut self);
        #[qsignal]
        fn git_remote_branches_changed(&mut self);
        #[qsignal]
        fn git_current_branch_changed(&mut self);

        #[qsignal]
        fn about_to_reload(&mut self);
        #[qsignal]
        fn sort_applied(&mut self);
        #[qsignal]
        fn git_operation_finished(&mut self, operation: String, message: String);
        #[qsignal]
        fn git_operation_failed(&mut self, operation: String, message: String);

        notifying_setters! {
            set_loaded(i32) => loaded, loaded_changed;
            set_images(i32) => images, images_changed;
            set_files(i32) => files, files_changed;
            set_folders(i32) => folders, folders_changed;
            set_family_counts(String) => family_counts, family_counts_changed;
            set_group_counts(String) => group_counts, group_counts_changed;
            set_newest_modified(String) => newest_modified, newest_modified_changed;
            set_selected_count(i32) => selected_count, selected_count_changed;
            set_selected_size_text(String) => selected_size_text, selected_size_text_changed;
            set_finished(bool) => finished, finished_changed;
            set_instant_filter_prop(String) => instant_filter, instant_filter_changed;
            set_flattened_prop(bool) => flattened, flattened_changed;
            set_tree_mode_prop(bool) => tree_mode, tree_mode_changed;
            set_writable_archive(bool) => writable_archive, writable_archive_changed;
            set_compare_active_prop(bool) => compare_active, compare_active_changed;
            set_compare_diff_only_prop(bool) => compare_diff_only, compare_diff_only_changed;
            set_entry_filters_active(bool) => entry_filters_active, entry_filters_active_changed;
            set_status(String) => status, status_changed;
            set_path(String) => path, path_changed;
            set_breadcrumb_names(Vec<String>) => breadcrumb_names, breadcrumb_names_changed;
            set_breadcrumb_paths(Vec<String>) => breadcrumb_paths, breadcrumb_paths_changed;
            set_remote(bool) => remote, remote_changed;
            set_git_root(String) => git_root, git_root_changed;
            set_git_branch(String) => git_branch, git_branch_changed;
            set_git_detached(bool) => git_detached, git_detached_changed;
            set_git_has_upstream(bool) => git_has_upstream, git_has_upstream_changed;
            set_git_ahead(i32) => git_ahead, git_ahead_changed;
            set_git_behind(i32) => git_behind, git_behind_changed;
            set_git_busy(bool) => git_busy, git_busy_changed;
            set_git_remotes(Vec<String>) => git_remotes, git_remotes_changed;
            set_git_local_branches(Vec<String>) => git_local_branches, git_local_branches_changed;
            set_git_remote_branches(Vec<String>) => git_remote_branches, git_remote_branches_changed;
            set_git_current_branch(String) => git_current_branch, git_current_branch_changed;
        }

        #[qslot]
        fn load(&mut self, path: String) {
            let requested = path;
            if requested.trim().is_empty() {
                self.set_status("No path".to_owned());
                return;
            }

            // Reloading the directory already on screen keeps its rows until the
            // replacement has arrived; the reset is deferred to the swap so the
            // user never sees an empty list. Navigating elsewhere still clears at
            // once, or the old rows would appear under the new path.
            let refreshing = !self.path.is_empty() && self.path.to_string() == requested;
            if !refreshing {
                // A view can only remember where it was scrolled before the reset
                // below; afterwards the rows — and the position with them — are gone.
                self.about_to_reload();
            }

            let generation = self.generation.wrapping_add(1);
            {
                let rust = &mut *self;
                rust.sorting = false;
                // A reply from a sort started before this load describes rows that
                // are about to be replaced, even if the row count happens to match.
                rust.sort_request = rust.sort_request.wrapping_add(1);
                rust.refresh_sort = None;
                // Same rule for tag reads, plus a definition re-read: the tag
                // manager may have changed a name since the last directory.
                rust.tag_generation = rust.tag_generation.wrapping_add(1);
                rust.tags_complete = false;
                rust.tag_definitions = dae_core::fs::tags::definitions();
                if !refreshing {
                    rust.tags_cache.clear();
                }
                // A pending filter answer describes the listing about to be
                // replaced; every load starts with a clean filter cache.
                rust.filter_request = rust.filter_request.wrapping_add(1);
                rust.filtering = false;
                rust.metadata_pending = false;
                rust.metadata_index = None;
                rust.filter_cache = None;
                rust.filter_cache_order = None;
                rust.filter_build = None;
                rust.filter_cache_hidden = false;
            }
            if let Some(stream_id) = self.stream_id.take() {
                listing::cancel_directory_listing(stream_id);
            }

            // A scheme prefix sends this load through the vfs backend instead of
            // the local streaming reader. Remote backends list in one piece.
            let scheme = vfs::scheme_of(&requested);
            let remote = matches!(scheme, Ok(scheme) if scheme != Scheme::Local);

            if refreshing {
                let rust = &mut *self;
                rust.generation = generation;
                rust.refresh = Some(RefreshStage::default());
                rust.reload_pending = false;
                rust.closed = false;
                rust.expanded_tree_dirs.clear();
                rust.compare_unfiltered = None;
                rust.tree_load_seq = rust.tree_load_seq.wrapping_add(1);
            } else {
                self.begin_reset_model();
                {
                    let rust = &mut *self;
                    rust.generation = generation;
                    rust.rows.clear();
                    rust.instant_unfiltered = None;
                    rust.compare_unfiltered = None;
                    rust.expanded_tree_dirs.clear();
                    rust.tree_load_seq = rust.tree_load_seq.wrapping_add(1);
                    rust.base.clear();
                    rust.folder_sizes.clear();
                    // A selection belongs to the rows it was made on. Staying
                    // inside the same directory (the refresh branch above)
                    // keeps it; navigating drops it before the new rows can
                    // inherit flags for names that happen to match.
                    rust.selection.reset();
                    rust.refresh = None;
                    rust.reload_pending = false;
                    rust.closed = false;
                }
                self.end_reset_model();
                if !self.instant_filter.is_empty() {
                    self.set_instant_filter_prop(String::new());
                }
                if !refreshing && self.flattened {
                    self.set_flattened_prop(false);
                }
            }
            if remote && self.flattened {
                self.set_flattened_prop(false);
            }
            self.set_remote(remote);
            self.set_writable_archive(dae_core::fs::archive_view::is_writable_archive_path(
                &requested,
            ));
            self.load_failed = false;

            self.set_finished(false);
            if !refreshing {
                self.set_loaded(0);
                self.publish_selection_count();
                self.set_path(requested.to_owned());
                self.set_status("Loading…".to_owned());

                // A navigation that fails — permission denied, a path that no
                // longer exists — never delivers a view, and without this the bar
                // would keep naming the directory the user just left while the tab
                // and the empty state name the new one. Local crumbs are cheap to
                // derive, so the bar moves before the read starts; a remote
                // backend reports its own crumbs with the first batch.
                if vfs::is_local_path(&requested) {
                    let crumbs =
                        dae_core::fs::local::build_breadcrumbs(std::path::Path::new(&requested));
                    self.adopt_breadcrumbs(crumbs);
                }
            }

            // Navigation asks for branches too, because the status bar's
            // ahead/behind numbers come from them. A same-directory reload only
            // refreshes the working-tree scan: enumerating 1000 branches on every
            // watcher trip would cost more than the listing itself.
            self.begin_git_load(!refreshing);

            // An unknown scheme is a failure of this path, not of the previous
            // directory: the model has already adopted `requested` above.
            if let Err(error) = scheme {
                self.refresh = None;
                self.load_failed = true;
                let message = crate::errors::friendly_error(&error.to_string());
                self.set_status(message.to_owned());
                self.set_finished(true);
                return;
            }

            let stream_id = next_stream_id();
            self.stream_id = Some(stream_id.clone());

            // A filtered first load collects the raw rows as they stream so
            // later filter switches do not have to read the directory again.
            // A same-directory refresh builds the cache in `finish_refresh`,
            // where the complete raw stage is in hand.
            if !refreshing && self.wants_filter_cache() && self.filter_cache_eligible() {
                self.filter_build = Some(FilterCacheBuild::default());
            }

            let flattened = self.flattened && !remote;
            let lazy_metadata =
                self.lazy_metadata_eligible(lazy_metadata_enabled(), remote, refreshing, flattened);
            let target = Arc::new(QtBatchTarget::new(
                self.get_thread_handle(),
                generation,
                lazy_metadata,
            ));
            let watch_host: Arc<dyn Host> = Arc::new(ListingHost::new(self.get_thread_handle()));
            let worker = Arc::clone(&target);
            let requested_path = requested.clone();
            let watcher_id = self.watcher_id.clone();
            let show_hidden = self.filter.show_hidden;
            self.filter_cache_hidden = !flattened || show_hidden;

            std::thread::spawn(move || {
                if remote {
                    match vfs::resolve(&requested_path) {
                        Ok(backend) => {
                            // Armed before the read, like the local arm: a change
                            // landing during enumeration is either in the view or
                            // reported as an event.
                            watch::arm_polling_watcher(
                                Arc::clone(&watch_host),
                                &requested_path,
                                backend.clone(),
                                &watcher_id,
                            );
                            match backend.read_dir(&requested_path) {
                                Ok(view) => {
                                    let base = entry_codec::base_of(&view.path);
                                    let rows = view
                                        .entries
                                        .iter()
                                        .map(|entry| StoredRow::from_entry(entry, &base))
                                        .collect();
                                    worker.deliver_head(base, view.path, view.breadcrumbs, rows, true);
                                }
                                Err(error) => {
                                    let text = error.to_string();
                                    if text.contains("fs.archive_encrypted") {
                                        let wrong = text.contains("fs.archive_wrong_password");
                                        worker.need_archive_password(requested_path.clone(), wrong);
                                    } else {
                                        worker.fail(crate::errors::friendly_error(&text));
                                    }
                                }
                            }
                        }
                        Err(error) => worker.fail(crate::errors::friendly_error(&error.to_string())),
                    }
                    return;
                }

                let listing_result = if flattened {
                    dae_core::fs::flatten::open_flattened_listing(
                        watch_host,
                        PathBuf::from(&requested_path),
                        stream_id,
                        Some(watcher_id),
                        show_hidden,
                        worker.clone(),
                    )
                } else if lazy_metadata {
                    listing::open_streamed_listing_lazy(
                        watch_host,
                        PathBuf::from(&requested_path),
                        stream_id,
                        Some(watcher_id),
                        worker.clone(),
                    )
                } else {
                    listing::open_streamed_listing(
                        watch_host,
                        PathBuf::from(&requested_path),
                        stream_id,
                        Some(watcher_id),
                        worker.clone(),
                    )
                };
                match listing_result {
                    Ok(view) => {
                        let done = view.stream_id.is_none();
                        let base = entry_codec::base_of(&view.path);
                        let rows = view
                            .entries
                            .iter()
                            .map(|entry| StoredRow::from_entry(entry, &base))
                            .collect();
                        worker.deliver_head(base, view.path, view.breadcrumbs, rows, done);
                    }
                    Err(error) => worker.fail(crate::errors::friendly_error(&error.to_string())),
                }
            });
        }

        #[qslot]
        fn reload(&mut self) {
            let path = self.path.clone();
            if !path.is_empty() {
                self.load(path);
            }
        }

        #[qslot]
        fn load_elevated(&mut self) {
            let requested = self.path.to_string();
            if requested.trim().is_empty() {
                self.set_status("No path".to_owned());
                return;
            }
            if self.remote {
                self.set_status(
                    "Opening as administrator is only available for local folders".to_owned(),
                );
                return;
            }

            if let Some(stream_id) = self.stream_id.take() {
                listing::cancel_directory_listing(stream_id);
            }
            let generation = self.generation.wrapping_add(1);
            self.begin_reset_model();
            {
                let rust = &mut *self;
                rust.generation = generation;
                rust.sorting = false;
                rust.sort_request = rust.sort_request.wrapping_add(1);
                rust.refresh_sort = None;
                rust.tag_generation = rust.tag_generation.wrapping_add(1);
                rust.tags_complete = false;
                rust.tag_definitions = dae_core::fs::tags::definitions();
                rust.tags_cache.clear();
                rust.rows.clear();
                rust.instant_unfiltered = None;
                rust.filter_request = rust.filter_request.wrapping_add(1);
                rust.filtering = false;
                rust.metadata_pending = false;
                rust.metadata_index = None;
                rust.filter_cache = None;
                rust.filter_cache_order = None;
                rust.filter_build = None;
                rust.base.clear();
                rust.folder_sizes.clear();
                rust.selection.reset();
                rust.refresh = None;
                rust.reload_pending = false;
                rust.closed = false;
                rust.load_failed = false;
            }
            self.end_reset_model();
            self.set_loaded(0);
            self.publish_selection_count();
            self.set_finished(false);
            self.set_status("Opening as administrator…".to_owned());

            let thread = self.get_thread_handle();
            let target = Arc::new(QtBatchTarget::new(thread, generation, false));
            let path = PathBuf::from(requested);
            std::thread::spawn(move || match dae_core::fs::elevated::run_list(&path) {
                Ok(view) => {
                    let base = entry_codec::base_of(&view.path);
                    let rows = view
                        .entries
                        .iter()
                        .map(|entry| StoredRow::from_entry(entry, &base))
                        .collect();
                    target.deliver_head(base, view.path, view.breadcrumbs, rows, true);
                }
                Err(error) => target.fail(crate::errors::friendly_error(&error.to_string())),
            });
        }

        /// Starts the Git read that belongs to the load above. Navigation clears
        /// the previous repository's badges and branch facts synchronously, so a
        /// slow read can never paint them onto the new directory.
        fn begin_git_load(&mut self, navigating: bool) {
            let path = self.path.to_string();
            let local = !path.is_empty() && matches!(vfs::scheme_of(&path), Ok(Scheme::Local));
            let generation = self.git_generation.wrapping_add(1);
            self.git_generation = generation;
            if navigating {
                self.clear_git_state();
            }
            if !local || self.closed {
                return;
            }
            self.spawn_git_read(generation, navigating);
        }

        #[qslot]
        fn refresh_git(&mut self) {
            if self.git_busy || self.closed {
                return;
            }
            let path = self.path.to_string();
            let local = !path.is_empty() && matches!(vfs::scheme_of(&path), Ok(Scheme::Local));
            let generation = self.git_generation.wrapping_add(1);
            self.git_generation = generation;
            if !local {
                self.clear_git_state();
                return;
            }
            self.spawn_git_read(generation, true);
        }

        fn spawn_git_read(&mut self, generation: u64, with_branches: bool) {
            let path = self.path.to_string();
            let thread = self.get_thread_handle();
            crate::runtime::spawn(async move {
                let status = git::get_git_status(path.clone()).await;
                let branches = if with_branches && matches!(&status, Ok(Some(_))) {
                    git::list_git_branches(path).await.ok().flatten()
                } else {
                    None
                };
                thread.invoke_mut(move |model| {
                    model.adopt_git(generation, with_branches, status, branches)
                });
            });
        }

        fn adopt_git(
            &mut self,
            generation: u64,
            with_branches: bool,
            status: Result<Option<GitDirectoryStatus>, dae_core::error::FileSystemError>,
            branches: Option<GitBranches>,
        ) {
            if self.closed || self.git_generation != generation {
                return;
            }
            // A failed read leaves the last good state in place; only a
            // successful "not a worktree" answer clears the chip.
            let Ok(status) = status else {
                return;
            };
            let Some(status) = status else {
                self.clear_git_state();
                return;
            };

            let GitDirectoryStatus {
                root,
                branch,
                entries,
                directory_untracked,
            } = status;
            let branch_changed = self.git_branch.to_string() != branch;
            let entries: HashMap<String, GitEntryStatusKind> = entries
                .into_iter()
                .map(|entry| (entry.name, entry.kind))
                .collect();
            // The folded twin `git_badge` falls back to; see the field's doc. First
            // insertion wins a case collision, matching what the scan it replaces
            // could only ever guarantee by accident.
            let folded: HashMap<String, GitEntryStatusKind> = entries
                .iter()
                .map(|(name, kind)| (name.to_ascii_lowercase(), *kind))
                .collect();
            let badges_changed =
                self.git_entries != entries || self.git_directory_untracked != directory_untracked;

            self.set_git_root(root.to_owned());
            self.set_git_branch(branch.to_owned());
            {
                let rust = &mut *self;
                rust.git_entries = entries;
                rust.git_entries_folded = folded;
                rust.git_directory_untracked = directory_untracked;
            }
            if badges_changed {
                self.emit_git_badges_changed();
            }

            if with_branches {
                if let Some(branches) = branches {
                    self.adopt_git_branches(branches);
                }
            } else if branch_changed {
                // HEAD moved outside this shell (a terminal checkout). The status
                // scan already knows the new name; fetch the branch lists so the
                // panel and ahead/behind agree with it.
                self.refresh_git();
            }
        }

        fn adopt_git_branches(&mut self, branches: GitBranches) {
            let mut local = Vec::new();
            let mut current = String::new();
            for branch in &branches.local {
                if branch.is_current {
                    current = branch.name.to_owned();
                }
                local.push(branch.name.to_owned());
            }
            let mut remote = Vec::new();
            for branch in &branches.remote {
                remote.push(branch.name.to_owned());
            }
            let mut remotes = Vec::new();
            for name in &branches.remotes {
                remotes.push(name.to_owned());
            }

            self.set_git_root(branches.root.to_owned());
            self.set_git_branch(branches.branch.to_owned());
            self.set_git_detached(branches.detached);
            self.set_git_has_upstream(branches.has_upstream);
            self.set_git_ahead(branches.ahead.min(i32::MAX as u32) as i32);
            self.set_git_behind(branches.behind.min(i32::MAX as u32) as i32);
            self.set_git_remotes(remotes);
            self.set_git_local_branches(local);
            self.set_git_remote_branches(remote);
            self.set_git_current_branch(current);
        }

        /// Drops the badge map and every branch property. The qproperty setters
        /// are skipped when the value is already empty, because each write emits a
        /// change signal and would rebind the status bar for nothing.
        fn clear_git_state(&mut self) {
            let had_badges = !self.git_entries.is_empty() || self.git_directory_untracked;
            {
                let rust = &mut *self;
                rust.git_entries.clear();
                rust.git_entries_folded.clear();
                rust.git_directory_untracked = false;
            }
            if !self.git_root.is_empty() {
                self.set_git_root(String::new());
            }
            if !self.git_branch.is_empty() {
                self.set_git_branch(String::new());
            }
            if self.git_detached {
                self.set_git_detached(false);
            }
            if self.git_has_upstream {
                self.set_git_has_upstream(false);
            }
            if self.git_ahead != 0 {
                self.set_git_ahead(0);
            }
            if self.git_behind != 0 {
                self.set_git_behind(0);
            }
            if self.git_remotes.len() != 0 {
                self.set_git_remotes(Vec::new());
            }
            if self.git_local_branches.len() != 0 {
                self.set_git_local_branches(Vec::new());
            }
            if self.git_remote_branches.len() != 0 {
                self.set_git_remote_branches(Vec::new());
            }
            if !self.git_current_branch.is_empty() {
                self.set_git_current_branch(String::new());
            }
            if had_badges {
                self.emit_git_badges_changed();
            }
        }

        /// Repaints only the Git role for every row. The whole range in one signal
        /// keeps this O(1) in the model; the view only re-reads its visible
        /// delegates.
        fn emit_git_badges_changed(&mut self) {
            let count = self.rows.len();
            if count == 0 {
                return;
            }
                let parent = QModelIndex::default();
                let top = self.index(0, 0, &parent);
                let bottom = self.index(count as i32 - 1, 0, &parent);
                self.data_changed(&top, &bottom);

        }

        #[qslot]
        fn git_checkout_branch(&mut self, name: String, remote: bool) {
            if name.trim().is_empty() {
                self.fail_git_operation("checkout", "Branch name cannot be empty");
                return;
            }
            self.start_git_operation(GitOperation::Checkout { name, remote });
        }

        #[qslot]
        fn git_create_branch(&mut self, name: String, checkout: bool) {
            let name = name.trim().to_owned();
            if name.is_empty() {
                self.fail_git_operation("create", "Branch name cannot be empty");
                return;
            }
            self.start_git_operation(GitOperation::Create { name, checkout });
        }

        #[qslot]
        fn git_fetch(&mut self) {
            self.start_git_operation(GitOperation::Fetch);
        }

        #[qslot]
        fn git_pull(&mut self) {
            self.start_git_operation(GitOperation::Pull);
        }

        #[qslot]
        fn git_push(&mut self) {
            self.start_git_operation(GitOperation::Push);
        }

        #[qslot]
        fn git_sync(&mut self) {
            self.start_git_operation(GitOperation::Sync);
        }

        fn start_git_operation(&mut self, operation: GitOperation) {
            if self.git_busy || self.closed {
                return;
            }
            let path = self.path.to_string();
            if path.is_empty() || !matches!(vfs::scheme_of(&path), Ok(Scheme::Local)) {
                let kind = operation.kind();
                self.fail_git_operation(kind, "Git operations are not supported in this directory");
                return;
            }

            let kind = operation.kind().to_owned();
            let success = operation.success_message();
            self.set_git_busy(true);
            let thread = self.get_thread_handle();
            crate::runtime::spawn(async move {
                let result = match operation {
                    GitOperation::Checkout { name, remote } => {
                        git::git_checkout_branch(path, name, remote).await
                    }
                    GitOperation::Create { name, checkout } => {
                        git::git_create_branch(path, name, checkout).await
                    }
                    GitOperation::Fetch => git::git_fetch(path).await,
                    GitOperation::Pull => git::git_pull(path).await,
                    GitOperation::Push => git::git_push(path).await,
                    GitOperation::Sync => git::git_sync(path).await,
                };
                let _ = thread
                    .invoke_mut(move |model| model.finish_git_operation(kind, success, result));
            });
        }

        fn finish_git_operation(
            &mut self,
            kind: String,
            success: String,
            result: Result<(), dae_core::error::FileSystemError>,
        ) {
            if self.closed {
                return;
            }
            self.set_git_busy(false);
            match result {
                Ok(()) => {
                    self.git_operation_finished(
                        String::from(kind.as_str()),
                        String::from(success.as_str()),
                    );
                    self.refresh_git();
                }
                Err(error) => {
                    let message = crate::errors::friendly_error(&error.to_string());
                    self.git_operation_failed(
                        String::from(kind.as_str()),
                        String::from(message.as_str()),
                    );
                }
            }
        }

        fn fail_git_operation(&mut self, kind: &str, message: &str) {
            self.git_operation_failed(String::from(kind), String::from(message));
        }

        #[qslot]
        fn set_order(
            &mut self,
            sort_key: String,
            sort_order: String,
            folder_order: String,
        ) {
            let mut next = self.order;
            next.key = SortKey::parse(&sort_key);
            next.order = SortOrder::parse(&sort_order);
            next.folders = FolderOrder::parse(&folder_order);
            self.apply_order(next);
        }

        #[qslot]
        fn set_group(&mut self, group_key: String, group_date: String) {
            let mut next = self.order;
            next.grouping = Grouping {
                key: GroupKey::parse(&group_key),
                date: GroupDate::parse(&group_date),
            };
            self.apply_order(next);
        }

        /// Adopts `next`, recomputes the section labels it implies and re-sorts.
        /// A tag order or tag grouping needs every row's tags first; that read is
        /// started here and re-applies the sort when it lands.
        fn apply_order(&mut self, next: ViewOrder) {
            if self.order == next {
                return;
            }
            if self.metadata_pending {
                self.order = next;
                self.reload();
                return;
            }
            let needs_tags = next.key == SortKey::Tag || next.grouping.key == GroupKey::Tag;
            let regrouped = self.order.grouping != next.grouping;
            {
                let rust = &mut *self;
                rust.order = next;
                assign_groups(&mut rust.rows, next.grouping);
            }
            if regrouped {
                // The section headers print their own size; the labels just
                // changed, so the counts have to follow before the view paints.
                self.publish_counts();
            }
            if needs_tags && !self.tags_complete {
                self.start_full_tag_load();
            }
            // The filter worker is the next authoritative ordering of these
            // rows; sorting the superseded visible set would only race it.
            if self.filtering {
                return;
            }
            if self.rows.len() < 2 || rows_are_sorted(&self.rows, &next) {
                if regrouped {
                    self.emit_group_role();
                }
                return;
            }
            if self.rows.len() < WORKER_SORT_MIN_ROWS {
                self.resort_rows();
            } else {
                self.start_worker_sort();
            }
        }

        #[qslot]
        fn set_directory_size(&mut self, path: String, bytes: f64) {
            if path.is_empty() || !bytes.is_finite() || bytes < 0.0 {
                return;
            }
            let bytes = bytes.round() as u64;
            if self
                .folder_sizes
                .get(&path)
                .is_some_and(|stored| *stored == bytes)
            {
                return;
            }
            self.folder_sizes.insert(path.clone(), bytes);

            let Some(index) = self
                .rows
                .iter()
                .position(|row| row.full_path(&self.base) == path)
            else {
                return;
            };
                let parent = QModelIndex::default();
                let cell = self.index(index as i32, 0, &parent);
                self.data_changed(&cell, &cell);

        }

        #[qslot]
        fn request_tags(&mut self, first: i32, last: i32) {
            let Ok(first) = usize::try_from(first) else {
                return;
            };
            let last = usize::try_from(last)
                .unwrap_or(usize::MAX)
                .min(self.rows.len().saturating_sub(1));
            if first > last || first >= self.rows.len() {
                return;
            }
            let mut paths: Vec<String> = Vec::with_capacity(last - first + 1);
            let mut rows: Vec<usize> = Vec::with_capacity(last - first + 1);
            for (offset, row) in self.rows[first..=last].iter().enumerate() {
                let path = row.full_path(&self.base);
                if !self.tags_cache.contains_key(&path) && !paths.contains(&path) {
                    paths.push(path);
                    rows.push(first + offset);
                }
            }
            if !paths.is_empty() {
                self.start_tag_load(paths, false, Some(rows));
            }
        }

        #[qslot]
        fn refresh_tags(&mut self, paths: Vec<String>) {
            if paths.is_empty() {
                return;
            }
            {
                let rust = &mut *self;
                // An edit invalidates any read that started before it, even one
                // for a different path: the definitions may have changed with it.
                rust.tag_generation = rust.tag_generation.wrapping_add(1);
                for path in &paths {
                    rust.tags_cache.remove(path);
                }
            }
            // A tag edit can change a sort or grouping that reads the tags, so a
            // refresh also re-runs the order once the new ids are in.
            self.start_tag_load(paths, false, None);
        }

        /// Reads `paths`' tags on a blocking thread. Results carry the load's
        /// generation and the tag epoch; a load that started before an edit (or
        /// before a navigation) is dropped instead of repainting stale ids.
        fn start_tag_load(&mut self, paths: Vec<String>, full: bool, rows: Option<Vec<usize>>) {
            let generation = self.generation;
            let epoch = self.tag_generation;
            let thread = self.get_thread_handle();
            crate::runtime::spawn(async move {
                let read = tokio::task::spawn_blocking(move || dae_core::fs::tags::tags_for(&paths));
                if let Ok(entries) = read.await {
                    let _ = thread.invoke_mut(move |model| {
                        model.adopt_tags(generation, epoch, full, rows, entries)
                    });
                }
            });
        }

        fn start_full_tag_load(&mut self) {
            if self.rows.is_empty() || self.tags_complete {
                return;
            }
            let paths = tag_load_paths(&self.rows, &self.base);
            self.start_tag_load(paths, true, None);
        }

        fn adopt_tags(
            &mut self,
            generation: u64,
            epoch: u64,
            full: bool,
            rows: Option<Vec<usize>>,
            entries: Vec<dae_core::fs::tags::EntryTags>,
        ) {
            if self.generation != generation || self.tag_generation != epoch {
                return;
            }
            let base = self.base.to_string();
            let hinted = match (full, rows) {
                (false, Some(indices))
                    if indices.len() == entries.len()
                        && indices.iter().zip(&entries).all(|(&index, entry)| {
                            self.rows
                                .get(index)
                                .is_some_and(|row| row_matches_path(row, &base, &entry.path))
                        }) =>
                {
                    Some(indices)
                }
                _ => None,
            };
            if let Some(indices) = hinted {
                let Self {
                    rows,
                    tags_cache,
                    tag_definitions,
                    ..
                } = self;
                for (index, entry) in indices.into_iter().zip(entries) {
                    let tags = TagAssignment::new(entry.tag_ids, tag_definitions);
                    tags_cache.insert(entry.path, tags.clone());
                    let row = &mut rows[index];
                    if row.tags != tags {
                        row.tags = tags;
                    }
                }
            } else {
                let mut by_name: HashMap<String, TagAssignment> = HashMap::new();
                let mut by_path: HashMap<String, TagAssignment> = HashMap::new();
                for entry in entries {
                    let tags = TagAssignment::new(entry.tag_ids, &self.tag_definitions);
                    self.tags_cache.insert(entry.path.clone(), tags.clone());
                    match entry.path.strip_prefix(base.as_str()) {
                        Some(name) if !name.contains(['/', '\\']) => {
                            by_name.insert(name.to_owned(), tags);
                        }
                        _ => {
                            by_path.insert(entry.path, tags);
                        }
                    }
                }
                {
                    let Self {
                        rows, tags_cache, ..
                    } = self;
                    for row in rows.iter_mut() {
                        let tags = match by_name.get(row.name.as_str()) {
                            Some(tags) => Some(tags),
                            None => {
                                let path = row.full_path(&base);
                                by_path.get(&path).or_else(|| tags_cache.get(&path))
                            }
                        };
                        if let Some(tags) = tags
                            && row.tags != *tags
                        {
                            row.tags = tags.clone();
                        }
                    }
                }
            }
            if full {
                self.tags_complete = true;
            }
            self.emit_tag_roles();
            if self.order.key == SortKey::Tag || self.order.grouping.key == GroupKey::Tag {
                let grouping = self.order.grouping;
                {
                    let rust = &mut *self;
                    assign_groups(&mut rust.rows, grouping);
                }
                self.resort_if_needed();
            }
        }

        /// Repaints the tag and section roles for every row in one signal. The
        /// view only re-reads its visible delegates, so the range costs nothing
        /// per row in QML.
        fn emit_tag_roles(&mut self) {
            let count = self.rows.len();
            if count == 0 {
                return;
            }
                let parent = QModelIndex::default();
                let top = self.index(0, 0, &parent);
                let bottom = self.index(count as i32 - 1, 0, &parent);
                self.data_changed(&top, &bottom);

        }

        /// Repaints the section role for every row. A grouping change that keeps
        /// the row order emits no reset, so without this signal the headers keep
        /// the labels `assign_groups` just overwrote.
        fn emit_group_role(&mut self) {
            let count = self.rows.len();
            if count == 0 {
                return;
            }
                let parent = QModelIndex::default();
                let top = self.index(0, 0, &parent);
                let bottom = self.index(count as i32 - 1, 0, &parent);
                self.data_changed(&top, &bottom);

        }

        fn resort_if_needed(&mut self) {
            if self.rows.iter().any(|r| r.tree_depth > 0) {
                self.resort_rows();
                return;
            }
            if self.rows.len() < 2 || rows_are_sorted(&self.rows, &self.order) {
                return;
            }
            if self.rows.len() < WORKER_SORT_MIN_ROWS {
                self.resort_rows();
            } else {
                self.start_worker_sort();
            }
        }

        #[qslot]
        fn refresh_tag_definitions(&mut self) {
            let definitions = dae_core::fs::tags::definitions();
            {
                let rust = &mut *self;
                rust.tag_definitions = definitions;
                // A renamed tag changes the sort key and the section labels.
                let order = rust.order;
                let base = rust.base.clone();
                let definitions = rust.tag_definitions.clone();
                let cache = std::mem::take(&mut rust.tags_cache);
                rust.tags_cache = cache
                    .into_iter()
                    .map(|(path, tags)| (path, tags.with_definitions(&definitions)))
                    .collect();
                {
                    let Self {
                        rows, tags_cache, ..
                    } = &mut *rust;
                    for row in rows.iter_mut() {
                        if let Some(tags) = tags_cache.get(&row.full_path(&base)) {
                            row.tags = tags.clone();
                        }
                    }
                }
                assign_groups(&mut rust.rows, order.grouping);
            }
            self.emit_tag_roles();
            self.resort_if_needed();
        }

        #[qslot]
        fn set_filters(
            &mut self,
            show_hidden: bool,
            kind: String,
            modified: String,
            size: String,
            name: String,
        ) {
            let folded = name;
            let folded = folded.trim().to_ascii_lowercase();
            let next = RowFilter {
                show_hidden,
                kind: KindFilter::parse(&kind),
                modified: ModifiedFilter::parse(&modified),
                size: SizeFilter::parse(&size),
                name: (!folded.is_empty()).then_some(folded),
            };
            let previous = self.filter.clone();
            if previous == next {
                return;
            }
            self.filter = next;
            self.set_entry_filters_active(self.filter.narrows_entries());
            if self.metadata_pending {
                self.invalidate_filter_job();
                self.reload();
                return;
            }
            if !self.path.is_empty() && !self.try_start_memory_filter(&previous) {
                self.invalidate_filter_job();
                self.reload();
            }
        }

        #[qslot]
        fn set_flattened(&mut self, value: bool) {
            if self.remote && value {
                return;
            }
            if self.flattened == value {
                return;
            }
            if value && self.tree_mode {
                self.set_tree_mode_prop(false);
                self.expanded_tree_dirs.clear();
            }
            self.invalidate_filter_job();
            self.filter_cache = None;
            self.filter_cache_order = None;
            self.filter_build = None;
            self.set_flattened_prop(value);
            self.instant_unfiltered = None;
            if !self.instant_filter.is_empty() {
                self.set_instant_filter_prop(String::new());
            }
            if !self.path.is_empty() {
                self.reload();
            }
        }

        #[qslot]
        fn toggle_flattened(&mut self) {
            let next = !self.flattened;
            self.set_flattened(next);
        }

        #[qslot]
        fn set_tree_mode(&mut self, value: bool) {
            if self.tree_mode == value {
                return;
            }
            self.invalidate_filter_job();
            self.filter_cache = None;
            self.filter_cache_order = None;
            self.filter_build = None;
            self.set_tree_mode_prop(value);
            if value {
                if self.flattened {
                    self.set_flattened_prop(false);
                    self.instant_unfiltered = None;
                    if !self.path.is_empty() {
                        self.reload();
                    }
                }
                return;
            }
            self.expanded_tree_dirs.clear();
            self.tree_load_seq = self.tree_load_seq.wrapping_add(1);
            if !self.rows.iter().any(|r| r.tree_depth > 0 || r.tree_expanded) {
                return;
            }
            self.begin_reset_model();
            {
                let Self {
                    rows: stored,
                    selection,
                    ..
                } = self;
                stored.retain(|r| r.tree_depth == 0);
                for row in stored.iter_mut() {
                    row.tree_expanded = false;
                    row.tree_loading = false;
                }
                selection.invalidate();
            }
            self.end_reset_model();
            self.publish_counts();
            self.publish_selection_count();
            let total = self.rows.len() as i32;
            self.set_loaded(total);
        }

        #[qslot]
        fn toggle_tree_expand(&mut self, row_index: i32) {
            if !self.tree_mode {
                return;
            }
            let Ok(idx) = usize::try_from(row_index) else {
                return;
            };
            let Some(row) = self.rows.get(idx) else {
                return;
            };
            if row.kind != EntryKind::Directory {
                return;
            }
            let target_path = row.full_path(&self.base);
            let target_key = tree_norm_key(&target_path);
            let depth = row.tree_depth;

            if row.tree_expanded {
                let mut end = idx + 1;
                while end < self.rows.len() && self.rows[end].tree_depth > depth {
                    end += 1;
                }
                self.rows[idx].tree_expanded = false;
                self.rows[idx].tree_loading = false;
                self.expanded_tree_dirs.remove(&target_key);
                let prefix = format!("{target_key}/");
                self.expanded_tree_dirs.retain(|k| !k.starts_with(&prefix));
                let parent_idx = QModelIndex::default();
                let cell = self.index(idx as i32, 0, &parent_idx);
                self.data_changed(&cell, &cell);

                if end > idx + 1 {
                    self.begin_remove_rows(&parent_idx, (idx + 1) as i32, (end - 1) as i32);
                    let removed: Vec<StoredRow> = self.rows.drain((idx + 1)..end).collect();
                    self.selection.rows_removed(&removed);
                    self.end_remove_rows();
                    self.publish_counts();
                    self.publish_selection_count();
                    let total = self.rows.len() as i32;
                    self.set_loaded(total);
                }
                return;
            }

            if self.rows[idx].tree_loading {
                return;
            }
            self.rows[idx].tree_expanded = true;
            self.rows[idx].tree_loading = true;
            self.expanded_tree_dirs.insert(target_key);
            let parent_idx = QModelIndex::default();
            let cell = self.index(idx as i32, 0, &parent_idx);
            self.data_changed(&cell, &cell);

            let seq = self.tree_load_seq.wrapping_add(1);
            self.tree_load_seq = seq;
            let generation = self.generation;
            let base = self.base.clone();
            let thread = self.get_thread_handle();

            std::thread::spawn(move || {
                let result: Result<Vec<StoredRow>, String> = vfs::resolve(&target_path)
                    .and_then(|backend| backend.read_dir(&target_path))
                    .map(|view| {
                        view.entries
                            .iter()
                            .map(|entry| {
                                let mut r = StoredRow::from_entry(entry, &base);
                                r.path = Some(entry.path.clone());
                                r.tree_depth = depth + 1;
                                r.tree_parent_path = target_path.clone();
                                r
                            })
                            .collect()
                    })
                    .map_err(|e| e.to_string());
                let _ = thread.invoke_mut(move |model| {
                    model.finish_expand_tree_dir(generation, target_path, depth, result);
                });
            });
        }

        fn finish_expand_tree_dir(
            &mut self,
            generation: u64,
            parent_path: String,
            depth: i32,
            result: Result<Vec<StoredRow>, String>,
        ) {
            if self.closed || self.generation != generation || !self.tree_mode {
                return;
            }
            let parent_key = tree_norm_key(&parent_path);
            let Some(parent_idx) = self.rows.iter().position(|r| {
                r.tree_depth == depth && tree_norm_key(&r.full_path(&self.base)) == parent_key
            }) else {
                return;
            };
            self.rows[parent_idx].tree_loading = false;
            if !self.rows[parent_idx].tree_expanded {
                let root = QModelIndex::default();
                let cell = self.index(parent_idx as i32, 0, &root);
                self.data_changed(&cell, &cell);
                return;
            }

            let Ok(raw_children) = result else {
                self.rows[parent_idx].tree_expanded = false;
                self.expanded_tree_dirs.remove(&parent_key);
                let root = QModelIndex::default();
                let cell = self.index(parent_idx as i32, 0, &root);
                self.data_changed(&cell, &cell);
                return;
            };

            let mut children = self.keep_visible(raw_children);
            self.decorate_rows(&mut children);
            if !self.instant_filter.is_empty() {
                let q = self.instant_filter.clone();
                children.retain(|r| row_matches_instant(r, &q));
            }
            sort_rows(&mut children, &self.order);

            let root = QModelIndex::default();
            let cell = self.index(parent_idx as i32, 0, &root);
            self.data_changed(&cell, &cell);

            if children.is_empty() {
                return;
            }
            let tag_paths: Vec<String> = children.iter().map(|r| r.full_path(&self.base)).collect();
            let insert_at = parent_idx + 1;
            let last = insert_at + children.len() - 1;
            self.begin_insert_rows(&root, insert_at as i32, last as i32);
            self.rows.splice(insert_at..insert_at, children);
            self.selection.invalidate();
            self.end_insert_rows();

            self.publish_counts();
            self.publish_selection_count();
            let total = self.rows.len() as i32;
            self.set_loaded(total);
            if !tag_paths.is_empty() {
                self.start_tag_load(tag_paths, false, None);
            }
        }

        #[qslot]
        fn set_compare_state(&mut self, active: bool, diff_only: bool, statuses_json: String) {
            let map: HashMap<String, String> = if active && !statuses_json.trim().is_empty() {
                serde_json::from_str(&statuses_json).unwrap_or_default()
            } else {
                HashMap::new()
            };
            self.compare_statuses = map;
            if self.compare_active != active {
                self.set_compare_active_prop(active);
            }
            let effective_diff = active && diff_only;
            if self.compare_diff_only != effective_diff {
                self.set_compare_diff_only_prop(effective_diff);
            }
            self.rebuild_compare_diff_filter();
            let count = self.rows.len();
            if count > 0 {
                let root = QModelIndex::default();
                let top = self.index(0, 0, &root);
                let bottom = self.index(count as i32 - 1, 0, &root);
                self.data_changed(&top, &bottom);
            }
        }

        fn rebuild_compare_diff_filter(&mut self) {
            let is_diff = |status: &str| {
                matches!(
                    status,
                    "onlyLeft" | "onlyRight" | "newer" | "older" | "diffHash"
                )
            };
            if self.compare_active && self.compare_diff_only {
                let mut source = if let Some(all) = self.compare_unfiltered.clone() {
                    all
                } else {
                    let cur = self.rows.clone();
                    self.compare_unfiltered = Some(cur.clone());
                    cur
                };
                let base = self.base.clone();
                source.retain(|r| {
                    let key = tree_norm_key(&r.full_path(&base));
                    let st = self
                        .compare_statuses
                        .get(&key)
                        .map(String::as_str)
                        .unwrap_or("");
                    is_diff(st)
                });
                self.begin_reset_model();
                self.rows = source;
                self.selection.invalidate();
                self.end_reset_model();
                self.publish_counts();
                self.publish_selection_count();
                let total = self.rows.len() as i32;
                self.set_loaded(total);
            } else if let Some(mut restored) = self.compare_unfiltered.take() {
                let order = self.order;
                let base = self.base.clone();
                if restored.iter().any(|r| r.tree_depth > 0) {
                    restored = sort_tree_preserving_hierarchy(restored, &order, &base);
                } else {
                    sort_rows(&mut restored, &order);
                }
                self.begin_reset_model();
                self.rows = restored;
                self.selection.invalidate();
                self.end_reset_model();
                self.publish_counts();
                self.publish_selection_count();
                let total = self.rows.len() as i32;
                self.set_loaded(total);
            }
        }

        pub(super) fn handle_archive_password_required(
            &mut self,
            generation: u64,
            requested_path: String,
            wrong_password: bool,
        ) {
            if self.generation != generation {
                return;
            }
            self.stream_id = None;
            self.reload_pending = false;
            self.metadata_pending = false;
            self.metadata_index = None;
            self.load_failed = true;
            self.refresh = None;
            self.invalidate_filter_job();
            self.filter_cache = None;
            self.filter_cache_order = None;
            self.filter_build = None;
            let archive_target = dae_core::fs::archive_view::archive_target_from_url(&requested_path)
                .unwrap_or(requested_path);
            let message = if wrong_password {
                "Incorrect password. Please try again.".to_owned()
            } else {
                "This archive is encrypted. Enter the password to browse its contents.".to_owned()
            };
            self.set_status(message.clone());
            self.set_finished(true);
            self.archive_password_required(archive_target, message);
        }

        /// Filters already-loaded rows in memory (supporting literal substrings
        /// and Pinyin) without touching disk. Passing an empty string restores
        /// the unfiltered snapshot immediately.
        #[qslot]
        fn set_instant_filter(&mut self, query: String) {
            let next = query.trim().to_owned();
            if self.instant_filter == next {
                return;
            }
            if self.metadata_pending && !next.is_empty() {
                self.set_instant_filter_prop(next);
                self.reload();
                return;
            }
            let keep: HashSet<String> = if self.selection.count() > 0 {
                self.selection
                    .selected_keys(&self.rows)
                    .into_iter()
                    .collect()
            } else {
                HashSet::new()
            };

            if next.is_empty() {
                self.set_instant_filter_prop(String::new());
                if let Some(mut restored) = self.instant_unfiltered.take() {
                    self.decorate_rows(&mut restored);
                    if !rows_are_sorted(&restored, &self.order) {
                        sort_rows(&mut restored, &self.order);
                    }
                    self.about_to_reload();
                    self.begin_reset_model();
                    {
                        let Self {
                            rows: stored,
                            selection,
                            ..
                        } = self;
                        *stored = restored;
                        *selection = Selection::default();
                        selection.flag(stored, &keep);
                    }
                    self.end_reset_model();
                    self.publish_counts();
                    self.publish_selection_count();
                    let total = self.rows.len() as i32;
                    self.set_loaded(total);
                    if self.finished {
                        self.set_status(format!(
                            "{total} item{}",
                            if total == 1 { "" } else { "s" }
                        ));
                    }
                }
                if self.filter == RowFilter::default() && !self.filtering {
                    self.filter_cache = None;
                    self.filter_cache_order = None;
                }
                return;
            }

            if self.instant_unfiltered.is_none() {
                self.instant_unfiltered = Some(std::mem::take(&mut self.rows));
            }
            self.set_instant_filter_prop(next.clone());

            let mut filtered: Vec<StoredRow> = self
                .instant_unfiltered
                .as_ref()
                .map(|all| {
                    all.iter()
                        .filter(|row| row_matches_instant(row, &next))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            self.decorate_rows(&mut filtered);
            if !rows_are_sorted(&filtered, &self.order) {
                sort_rows(&mut filtered, &self.order);
            }
            self.about_to_reload();
            self.begin_reset_model();
            {
                let Self {
                    rows: stored,
                    selection,
                    ..
                } = self;
                *stored = filtered;
                *selection = Selection::default();
                selection.flag(stored, &keep);
            }
            self.end_reset_model();
            self.publish_counts();
            self.publish_selection_count();
            let total = self.rows.len() as i32;
            self.set_loaded(total);
            if self.finished {
                self.set_status(format!(
                    "{total} item{}",
                    if total == 1 { "" } else { "s" }
                ));
            }
        }

        /// Re-sorts the rows already in the model as a layout change: the view
        /// keeps its delegates and persistent indexes, which are remapped from
        /// old row to new row. `aboutToReload` still saves the scroll position
        /// for the view's fallback restore.
        fn resort_rows(&mut self) {
            let order = self.order;
            // A sync re-sort supersedes any worker sort still in flight: its
            // permutation no longer describes the rows this call is about to sort.
            {
                let rust = &mut *self;
                rust.sorting = false;
                rust.sort_request = rust.sort_request.wrapping_add(1);
                rust.metadata_index = None;
            }
            self.about_to_reload();
            let model = self.get_qobject_ptr() as usize;
            crate::model_layout::begin(model);
            // The two halves of the stall a QML trace cannot see: the comparator
            // and the layout signals (plus the QML `aboutToReload` handler that
            // saves the scroll position). `DAE_LOG=debug` prints it next to the
            // watcher lines.
            let sort_started = std::time::Instant::now();
            let rows = std::mem::take(&mut self.rows);
            let (rows, old_to_new) = if rows.iter().any(|r| r.tree_depth > 0) {
                sort_tree_preserving_hierarchy_with_indices(rows, &order, &self.base)
            } else {
                sort_rows_with_indices(rows, &order)
            };
            let sort_ms = sort_started.elapsed().as_secs_f64() * 1e3;
            let total = rows.len() as i32;
            let layout_started = std::time::Instant::now();
            self.rows = rows;
            // The flags travelled with their rows; the indices that point
            // at them did not.
            self.selection.invalidate();
            crate::model_layout::end(model, &old_to_new);
            let layout_ms = layout_started.elapsed().as_secs_f64() * 1e3;
            log::debug!(
                target: "dae::listing",
                "re-sort: {} rows, sort {:.1} ms, layout {:.1} ms",
                total,
                sort_ms,
                layout_ms
            );
            self.set_loaded(total);
            self.sort_applied();
        }

        /// Whether the current listing shape can be filtered from an unfiltered
        /// in-memory row cache. Flat listings stream every descendant (hidden
        /// ancestors marked on their rows) so the raw cache covers hidden
        /// toggles too; tree rows carry expanded children and comparison
        /// diff-only views have their own snapshot, so those keep the reload path.
        fn filter_cache_eligible(&self) -> bool {
            !self.tree_mode && !self.compare_diff_only && self.compare_unfiltered.is_none()
        }

        /// A filter-aware view keeps its unfiltered rows; the plain listing
        /// keeps none and seeds the cache when the first filter is applied.
        fn wants_filter_cache(&self) -> bool {
            self.filter != RowFilter::default() || !self.instant_filter.is_empty()
        }

        /// Lazy metadata is opt-in and only applies to a plain, local,
        /// name-sorted streaming listing; metadata-driven views stay eager.
        pub(super) fn lazy_metadata_eligible(
            &self,
            enabled: bool,
            remote: bool,
            refreshing: bool,
            flattened: bool,
        ) -> bool {
            cfg!(target_os = "linux")
                && enabled
                && !remote
                && !refreshing
                && !flattened
                && self.filter == RowFilter::default()
                && self.instant_filter.is_empty()
                && !self.tree_mode
                && !self.compare_active
                && !self.compare_diff_only
                && self.compare_unfiltered.is_none()
                && !order_uses_metadata(&self.order)
        }

        fn can_memory_filter(&self) -> bool {
            self.finished
                && self.stream_id.is_none()
                && self.refresh.is_none()
                && self.refresh_sort.is_none()
                && !self.load_failed
                && !self.closed
                && self.filter_cache_eligible()
        }

        fn invalidate_filter_job(&mut self) {
            self.filter_request = self.filter_request.wrapping_add(1);
            self.filtering = false;
        }

        /// Runs the filter predicate and ordering on a worker over the cached
        /// unfiltered rows. The visible rows stay in place until the replacement
        /// lands, so the view never flashes empty between filter states.
        fn start_filter_worker(&mut self, cache: Arc<Vec<StoredRow>>) {
            let request = self.filter_request.wrapping_add(1);
            self.filter_request = request;
            self.filtering = true;
            // A completion sort still in flight describes the old rows.
            self.sorting = false;
            self.sort_request = self.sort_request.wrapping_add(1);

            let order = self.order;
            let ticket = FilterTicket {
                generation: self.generation,
                request,
                order,
                filter: self.filter.clone(),
                raw_rows: cache.len(),
            };
            let presorted = self.filter_cache_order == Some(order)
                && order.key != SortKey::Tag
                && !order.grouping.active();
            let decorate = FilterDecorate {
                grouping: order.grouping,
                tags_cache: if self.tags_cache.is_empty() {
                    HashMap::new()
                } else {
                    self.tags_cache.clone()
                },
                base: self.base.clone(),
            };
            let thread = self.get_thread_handle();
            std::thread::spawn(move || {
                let started = std::time::Instant::now();
                let rows = filter_rows_for_listing(&cache, &ticket.filter, order, &decorate, presorted);
                let worker_ms = started.elapsed().as_secs_f64() * 1e3;
                let _ = thread
                    .invoke_mut(move |model| model.apply_filter_result(ticket, rows, worker_ms));
            });
        }

        /// Starts the in-memory path for a filter change, seeding the raw-row
        /// cache first when the view was unfiltered. Returns false when no
        /// bounded source is available, in which case the caller reloads.
        fn try_start_memory_filter(&mut self, previous: &RowFilter) -> bool {
            if !self.can_memory_filter() {
                return false;
            }
            if self.flattened && self.filter.show_hidden && !self.filter_cache_hidden {
                return false;
            }
            let cache = if let Some(cache) = self.filter_cache.clone() {
                cache
            } else if *previous == RowFilter::default() {
                if self.instant_filter.is_empty() {
                    if !rows_fit_filter_cache(&self.rows) {
                        return false;
                    }
                    let cache = Arc::new(self.rows.clone());
                    self.filter_cache = Some(Arc::clone(&cache));
                    self.filter_cache_order = (!self.sorting).then_some(self.order);
                    cache
                } else if let Some(raw) = self.instant_unfiltered.take() {
                    if !rows_fit_filter_cache(&raw) {
                        self.instant_unfiltered = Some(raw);
                        return false;
                    }
                    let cache = Arc::new(raw);
                    self.filter_cache = Some(Arc::clone(&cache));
                    self.filter_cache_order = None;
                    cache
                } else {
                    return false;
                }
            } else {
                return false;
            };
            self.start_filter_worker(cache);
            true
        }

        fn apply_filter_result(
            &mut self,
            ticket: FilterTicket,
            rows: Vec<StoredRow>,
            worker_ms: f64,
        ) {
            if self.closed || self.generation != ticket.generation {
                return;
            }
            if self.filter_request != ticket.request {
                return;
            }
            if !self.filter_cache_eligible() {
                self.filtering = false;
                self.filter_cache = None;
                self.filter_cache_order = None;
                self.reload();
                return;
            }
            if self.order != ticket.order || self.filter != ticket.filter {
                if let Some(cache) = self.filter_cache.clone() {
                    self.start_filter_worker(cache);
                } else {
                    self.filtering = false;
                    self.reload();
                }
                return;
            }
            self.filtering = false;
            let apply_started = std::time::Instant::now();
            let mut visible = rows;
            if self.instant_filter.is_empty() {
                self.instant_unfiltered = None;
            } else {
                let query = self.instant_filter.clone();
                let filtered: Vec<StoredRow> = visible
                    .iter()
                    .filter(|row| row_matches_instant(row, &query))
                    .cloned()
                    .collect();
                self.instant_unfiltered = Some(visible);
                visible = filtered;
            }
            self.schedule_link_checks(&self.base, visible.iter());
            let keep: HashSet<String> = if self.selection.count() > 0 {
                self.selection.selected_keys(&self.rows).into_iter().collect()
            } else {
                HashSet::new()
            };
            let total = visible.len() as i32;
            self.apply_refreshed_rows(visible, &keep);
            self.publish_counts();
            self.publish_selection_count();
            self.set_status(format!(
                "{total} item{}",
                if total == 1 { "" } else { "s" }
            ));
            if self.filter == RowFilter::default() && self.instant_filter.is_empty() {
                self.filter_cache = None;
                self.filter_cache_order = None;
            }
            log::debug!(
                target: "dae::listing",
                "filter: {} raw -> {} rows, worker {:.1} ms, apply {:.1} ms",
                ticket.raw_rows,
                total,
                worker_ms,
                apply_started.elapsed().as_secs_f64() * 1e3
            );
            if self.reload_pending {
                self.reload_pending = false;
                self.reload();
            }
        }

        /// Applies the visibility filter to a batch that is about to be appended.
        /// A refresh stage is left unfiltered: it is filtered once, at the swap,
        /// so a filter that changed during the read is honoured too.
        fn keep_visible(&self, rows: Vec<StoredRow>) -> Vec<StoredRow> {
            if self.filter == RowFilter::default() {
                return rows;
            }
            let filter = &self.filter;
            let cutoff = filter.modified_cutoff();
            rows.into_iter()
                .filter(|row| filter.keeps(row, cutoff))
                .collect()
        }

        /// Counts the two things the adaptive rule asks about, plus what the
        /// heading prints. One pass at completion, never per batch.
        fn publish_counts(&mut self) {
            let summary = summarize(&self.rows);
            if self.images != summary.images {
                self.set_images(summary.images);
            }
            if self.files != summary.files {
                self.set_files(summary.files);
            }
            if self.folders != summary.folders {
                self.set_folders(summary.folders);
            }
            let families = families_json(&summary.families);
            if self.family_counts != families {
                self.set_family_counts(families);
            }
            let groups = groups_json(&summary.groups);
            if self.group_counts != groups {
                self.set_group_counts(groups);
            }
            let newest = crate::format::timestamp(summary.newest);
            if self.newest_modified != newest {
                self.set_newest_modified(newest);
            }
        }

        #[qslot]
        fn index_of_path(&self, path: String) -> i32 {
            row_for_path(&self.rows, &self.base, &path)
                .map(|index| index as i32)
                .unwrap_or(-1)
        }

        #[qslot]
        fn path_at(&self, row: i32) -> String {
            self.rows
                .get(row as usize)
                .map(|entry| entry.full_path(&self.base))
                .unwrap_or_default()
        }

        #[qslot]
        fn tree_expanded_at(&self, row: i32) -> bool {
            usize::try_from(row)
                .ok()
                .and_then(|idx| self.rows.get(idx))
                .is_some_and(|r| r.tree_expanded)
        }

        #[qslot]
        fn group_label_at(&self, row: i32) -> String {
            self.rows
                .get(row as usize)
                .map(|entry| entry.group_label.to_owned())
                .unwrap_or_default()
        }

        #[qslot]
        fn selection_breakdown(&mut self) -> String {
            let mut folders = 0;
            let mut families: BTreeMap<&'static str, i32> = BTreeMap::new();
            if self.selection.count() > 0 {
                let Self {
                    rows, selection, ..
                } = self;
                let indices = selection.ensure_indices(rows);
                for &index in indices {
                    let Some(row) = rows.get(index) else {
                        continue;
                    };
                    match row.kind {
                        EntryKind::Directory => folders += 1,
                        EntryKind::File => {
                            *families.entry(category_of(row.kind, &row.name)).or_insert(0) += 1;
                        }
                        _ => {}
                    }
                }
            }
            format!(
                "{{\"folders\":{folders},\"families\":{}}}",
                families_json(&families)
            )
        }

        /// Republishes the selected count and repaints the spans whose flags moved.
        /// One `dataChanged` per contiguous run, carrying the selected role plus the
        /// two neighbour flags the delegate merges block corners from. A run is
        /// widened by one row on each side so a row next to the change redraws its
        /// own merge state.
        fn publish_selection(&mut self, runs: Vec<Run>) {
            self.publish_selection_count();
            let len = self.rows.len();
            if runs.is_empty() || len == 0 {
                return;
            }
            let parent = QModelIndex::default();
            for (first, last) in runs {
                let first = first.saturating_sub(1);
                let last = (last + 1).min(len - 1);
                let top = self.index(first as i32, 0, &parent);
                let bottom = self.index(last as i32, 0, &parent);
                self.data_changed(&top, &bottom);
            }
        }

        fn publish_selection_count(&mut self) {
            let count = self.selection.count();
            // No selection is the common case while a directory streams in, so it
            // must not walk the rows just to publish an empty string. With a
            // selection, walk only its cached indices rather than every row.
            let size = if count > 0 {
                let Self {
                    rows, selection, ..
                } = self;
                let indices = selection.ensure_indices(rows);
                selected_size_text(rows, indices)
            } else {
                String::new()
            };
            if self.selected_count != count {
                self.set_selected_count(count);
            }
            if self.selected_size_text != size {
                self.set_selected_size_text(size);
            }
        }

        #[qslot]
        fn select_only(&mut self, row: i32) {
            // A negative row addresses nothing, and `usize::MAX` is past the last
            // row either way: both clear, which is what a click on a row that is
            // no longer there has to mean.
            let row = usize::try_from(row).unwrap_or(usize::MAX);
            let runs = {
                let Self {
                    rows, selection, ..
                } = self;
                selection.select_only(rows, row)
            };
            self.publish_selection(runs);
        }

        #[qslot]
        fn toggle_at(&mut self, row: i32) {
            let Ok(row) = usize::try_from(row) else {
                return;
            };
            let runs = {
                let Self {
                    rows, selection, ..
                } = self;
                selection.toggle(rows, row)
            };
            self.publish_selection(runs);
        }

        #[qslot]
        fn select_range(&mut self, first: i32, last: i32) {
            let runs = {
                let Self {
                    rows, selection, ..
                } = self;
                selection.select_range(rows, first, last)
            };
            self.publish_selection(runs);
        }

        #[qslot]
        fn select_all(&mut self) {
            let runs = {
                let Self {
                    rows, selection, ..
                } = self;
                selection.select_all(rows)
            };
            self.publish_selection(runs);
        }

        #[qslot]
        fn clear_selection(&mut self) {
            let runs = {
                let Self {
                    rows, selection, ..
                } = self;
                selection.clear(rows)
            };
            self.publish_selection(runs);
        }

        #[qslot]
        fn invert_selection(&mut self) {
            let runs = {
                let Self {
                    rows, selection, ..
                } = self;
                selection.invert(rows)
            };
            self.publish_selection(runs);
        }

        #[qslot]
        fn select_family(&mut self, family: String) -> i32 {
            let runs = {
                let Self {
                    rows, selection, ..
                } = self;
                let next = rows
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| category_of(row.kind, &row.name) == family.as_str())
                    .map(|(index, _)| index)
                    .collect();
                selection.select_indices(rows, next)
            };
            self.publish_selection(runs);
            self.selection.count()
        }

        #[qslot]
        fn select_by_pattern(&mut self, pattern: String) -> i32 {
            if pattern.split([',', ';']).all(|part| part.trim().is_empty()) {
                return self.selection.count();
            }
            let runs = {
                let Self {
                    rows, selection, ..
                } = self;
                let next = rows
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| wildcard_matches(&pattern, &row.name))
                    .map(|(index, _)| index)
                    .collect();
                selection.select_indices(rows, next)
            };
            self.publish_selection(runs);
            self.selection.count()
        }

        #[qslot]
        fn select_same_extension(&mut self, path: String) -> i32 {
            let runs = {
                let Self {
                    rows,
                    selection,
                    base,
                    ..
                } = self;
                let baseline = if !path.is_empty() {
                    rows.iter().find(|row| row_matches_path(row, base, &path))
                } else {
                    rows.iter().find(|row| row.selected)
                };
                let Some(baseline) = baseline else {
                    return 0;
                };
                let want_dir = baseline.kind == EntryKind::Directory;
                let want_ext = if want_dir {
                    String::new()
                } else {
                    extension_of(&baseline.name).to_lowercase()
                };
                let next = rows
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| {
                        if want_dir {
                            row.kind == EntryKind::Directory
                        } else {
                            row.kind != EntryKind::Directory
                                && extension_of(&row.name).to_lowercase() == want_ext
                        }
                    })
                    .map(|(index, _)| index)
                    .collect();
                selection.select_indices(rows, next)
            };
            self.publish_selection(runs);
            self.selection.count()
        }

        #[qslot]
        fn select_files_only(&mut self) -> i32 {
            let runs = {
                let Self {
                    rows, selection, ..
                } = self;
                let next = rows
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| row.kind != EntryKind::Directory)
                    .map(|(index, _)| index)
                    .collect();
                selection.select_indices(rows, next)
            };
            self.publish_selection(runs);
            self.selection.count()
        }

        #[qslot]
        fn select_dirs_only(&mut self) -> i32 {
            let runs = {
                let Self {
                    rows, selection, ..
                } = self;
                let next = rows
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| row.kind == EntryKind::Directory)
                    .map(|(index, _)| index)
                    .collect();
                selection.select_indices(rows, next)
            };
            self.publish_selection(runs);
            self.selection.count()
        }

        #[qslot]
        fn selection_snapshot(&mut self) -> String {
            let Self {
                rows, selection, ..
            } = self;
            selection.snapshot(rows)
        }

        #[qslot]
        fn restore_selection_snapshot(&mut self, snapshot: String) {
            let runs = {
                let Self {
                    rows, selection, ..
                } = self;
                selection.restore_snapshot(rows, &snapshot)
            };
            self.publish_selection(runs);
        }

        #[qslot]
        fn set_selected_paths(&mut self, paths: Vec<String>) {
            let base = self.base.to_string();
            let runs = {
                let Self {
                    rows, selection, ..
                } = self;
                selection.restore(rows, &paths, &base)
            };
            self.publish_selection(runs);
        }

        #[qslot]
        fn selected_paths(&mut self) -> Vec<String> {
            if self.selection.count() == 0 {
                return Vec::new();
            }
            let Self {
                rows,
                base,
                selection,
                ..
            } = self;
            let indices = selection.ensure_indices(rows);
            let mut paths = Vec::with_capacity(indices.len());
            for &index in indices {
                if let Some(row) = rows.get(index) {
                    paths.push(row.full_path(base));
                }
            }
            paths
        }

        #[qslot]
        fn begin_marquee(&mut self, keep: bool) {
            let runs = {
                let Self {
                    rows, selection, ..
                } = self;
                selection.begin_marquee(rows, keep)
            };
            self.publish_selection(runs);
        }

        #[qslot]
        fn marquee_cells(
            &mut self,
            first_row: i32,
            first_column: i32,
            last_row: i32,
            last_column: i32,
            columns: i32,
        ) {
            let band = match (usize::try_from(first_row), usize::try_from(last_row)) {
                (Ok(first_row), Ok(last_row))
                    if last_row >= first_row
                        && columns > 0
                        && first_column >= 0
                        && last_column >= first_column =>
                {
                    Some(Band {
                        first_row,
                        last_row,
                        first_column: first_column as usize,
                        last_column: last_column as usize,
                        columns: columns as usize,
                    })
                }
                _ => None,
            };
            let runs = {
                let Self {
                    rows, selection, ..
                } = self;
                selection.marquee_cells(rows, band)
            };
            self.publish_selection(runs);
        }

        #[qslot]
        fn end_marquee(&mut self) {
            self.selection.end_marquee();
        }

        #[qslot]
        fn index_of_name_prefix(&self, needle: String, start: i32) -> i32 {
            let start = usize::try_from(start).unwrap_or(0);
            find_name_prefix(&self.rows, start, &needle)
                .map(|index| index as i32)
                .unwrap_or(-1)
        }

        #[qslot]
        fn is_directory_at(&self, row: i32) -> bool {
            self.rows
                .get(row as usize)
                .map(|entry| entry.kind == EntryKind::Directory)
                .unwrap_or(false)
        }

        /// The visible names of `ids`, in definition order. Unknown ids are
        /// dropped: a definition the user deleted must not keep painting.
        fn tag_names(&self, ids: &[String]) -> String {
            if ids.is_empty() {
                return String::new();
            }
            self.tag_definitions
                .iter()
                .filter(|definition| ids.contains(&definition.id))
                .map(|definition| definition.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        }

        fn tag_colors(&self, ids: &[String]) -> String {
            if ids.is_empty() {
                return String::new();
            }
            self.tag_definitions
                .iter()
                .filter(|definition| ids.contains(&definition.id))
                .map(|definition| definition.color.as_str())
                .collect::<Vec<_>>()
                .join(",")
        }

        #[qslot]
        fn dispose(&mut self) {
            watch::unwatch_directory(self.watcher_id.clone());
            self.closed = true;
            self.reload_pending = false;
            self.refresh = None;
            if let Some(stream_id) = self.stream_id.take() {
                listing::cancel_directory_listing(stream_id);
            }
            // A batch already queued on the Qt thread carries the old generation
            // and is dropped instead of appending to a model its window let go.
            let generation = self.generation.wrapping_add(1);
            let git_generation = self.git_generation.wrapping_add(1);
            self.begin_reset_model();
            {
                let rust = &mut *self;
                rust.generation = generation;
                rust.git_generation = git_generation;
                rust.rows.clear();
                rust.instant_unfiltered = None;
                rust.filter_request = rust.filter_request.wrapping_add(1);
                rust.filtering = false;
                rust.metadata_pending = false;
                rust.metadata_index = None;
                rust.filter_cache = None;
                rust.filter_cache_order = None;
                rust.filter_build = None;
                rust.base.clear();
                rust.selection.reset();
                rust.tags_cache.clear();
                rust.tags_complete = false;
                rust.tag_generation = rust.tag_generation.wrapping_add(1);
                rust.git_entries.clear();
                rust.git_entries_folded.clear();
                rust.git_directory_untracked = false;
            }
            self.end_reset_model();
            self.set_instant_filter_prop(String::new());
            self.set_flattened_prop(false);
            self.set_remote(false);
            self.set_loaded(0);
            self.publish_selection_count();
            self.set_status("Closed".to_owned());
            self.set_finished(true);
            self.set_images(0);
            self.set_files(0);
            self.set_folders(0);
            self.set_family_counts("[]".to_owned());
            self.set_group_counts("[]".to_owned());
            self.set_newest_modified("".to_owned());
            self.set_git_busy(false);
            self.clear_git_state();
        }

        /// Publishes the ancestors of the shown directory to the breadcrumb bar.
        ///
        /// Skipped when nothing changed: a refresh hands back the ancestors of the
        /// directory already on screen, and rewriting both lists would rebind every
        /// crumb in the bar for no reason.
        fn adopt_breadcrumbs(&mut self, breadcrumbs: Vec<Breadcrumb>) {
            let count = breadcrumbs.len();
            let unchanged = self.breadcrumb_names.len() == count
                && self
                    .breadcrumb_names
                    .iter()
                    .zip(breadcrumbs.iter())
                    .all(|(name, crumb)| name.to_string() == crumb.name)
                && self
                    .breadcrumb_paths
                    .iter()
                    .zip(breadcrumbs.iter())
                    .all(|(path, crumb)| path.to_string() == crumb.path);
            if unchanged {
                return;
            }

            let mut names = Vec::new();
            let mut paths = Vec::new();
            for crumb in &breadcrumbs {
                names.push(crumb.name.to_owned());
                paths.push(crumb.path.to_owned());
            }

            self.set_breadcrumb_names(names);
            self.set_breadcrumb_paths(paths);
        }

        /// Starts the off-thread broken-link check for the symlinks in `rows`.
        ///
        /// Rows enter the model with `broken_link == false` because the row
        /// builder must not `stat` each link: a directory whose links live on
        /// an unplugged network share paid that call synchronously for every
        /// row before the first batch could paint. The check runs once per
        /// batch, touches only link rows, and repaints the rows whose verdict
        /// changed.
        fn schedule_link_checks<'a>(
            &self,
            base: &str,
            rows: impl IntoIterator<Item = &'a StoredRow>,
        ) {
            let mut candidates: Vec<String> = Vec::new();
            for row in rows {
                if row.kind != EntryKind::Symlink || row.broken_link || !row.metadata_loaded {
                    continue;
                }
                let path = row.full_path(base);
                if vfs::is_local_path(&path) {
                    candidates.push(path);
                }
            }
            if candidates.is_empty() {
                return;
            }
            let generation = self.generation;
            let thread = self.get_thread_handle();
            let _ = std::thread::Builder::new()
                .name("dae-link-check".into())
                .spawn(move || {
                    let results: Vec<(String, bool)> = candidates
                        .into_iter()
                        .map(|path| {
                            let broken = std::fs::metadata(&path).is_err();
                            (path, broken)
                        })
                        .collect();
                    thread.invoke_mut(move |model| model.apply_link_results(generation, results));
                });
        }

        /// Publishes the background link verdicts. A batch that navigated away
        /// is dropped by the generation check; rows that moved or vanished are
        /// simply not found.
        fn apply_link_results(&mut self, generation: u64, results: Vec<(String, bool)>) {
            if self.closed || self.generation != generation {
                return;
            }
            for (path, broken) in results {
                let Some(index) = row_for_path(&self.rows, &self.base, &path) else {
                    continue;
                };
                if self.rows[index].broken_link == broken {
                    continue;
                }
                self.rows[index].broken_link = broken;
                let cell = self.index(index as i32, 0, &QModelIndex::default());
                self.data_changed(&cell, &cell);
            }
        }

        /// Fills metadata delivered after the lazy row batches. Rows that
        /// already received a fresh row (a watcher patch) are left alone so a
        /// listing's delayed stat never overwrites newer metadata.
        pub(super) fn apply_metadata(
            &mut self,
            generation: u64,
            updates: Vec<RowMetadata>,
            done: bool,
        ) {
            if self.closed || self.generation != generation {
                return;
            }
            if !updates.is_empty() {
                if self.metadata_index.is_none() {
                    self.metadata_index = Some(metadata_index_for_rows(&self.rows));
                }
                let changed = {
                    let index = self
                        .metadata_index
                        .as_mut()
                        .expect("built metadata index above");
                    apply_metadata_to_rows(&mut self.rows, index, updates)
                };
                if !changed.is_empty() {
                    let mut changed = changed;
                    changed.sort_unstable();
                    let parent = QModelIndex::default();
                    if changed.len() > 64 {
                        // The completion sort can scatter one enumeration batch
                        // across the row list; one span beats thousands of
                        // one-row signals for the same visible delegates.
                        let top = self.index(changed[0] as i32, 0, &parent);
                        let bottom = self.index(changed[changed.len() - 1] as i32, 0, &parent);
                        self.data_changed(&top, &bottom);
                    } else {
                        let mut start = changed[0];
                        let mut end = changed[0];
                        for &index in &changed[1..] {
                            if index == end + 1 {
                                end = index;
                            } else {
                                let top = self.index(start as i32, 0, &parent);
                                let bottom = self.index(end as i32, 0, &parent);
                                self.data_changed(&top, &bottom);
                                start = index;
                                end = index;
                            }
                        }
                        let top = self.index(start as i32, 0, &parent);
                        let bottom = self.index(end as i32, 0, &parent);
                        self.data_changed(&top, &bottom);
                    }
                    if self.selection.count() > 0 {
                        self.publish_selection_count();
                    }
                }
            }
            if done {
                self.metadata_pending = false;
                self.metadata_index = None;
                self.publish_counts();
            }
        }

        pub(super) fn append_head(
            &mut self,
            generation: u64,
            base: String,
            path: String,
            breadcrumbs: Vec<Breadcrumb>,
            rows: Vec<StoredRow>,
            done: bool,
            metadata_pending: bool,
        ) {
            if self.generation != generation {
                return;
            }
            self.metadata_pending = metadata_pending && !done;

            // Set before the rows: the bar names the directory the rows belong to,
            // and it is what the user sees first while a large listing streams.
            self.adopt_breadcrumbs(breadcrumbs);

            if self.refresh.is_some() {
                if let Some(stage) = self.refresh.as_mut() {
                    stage.base = base;
                    stage.path = path;
                    stage.rows.extend(rows);
                }
                if done {
                    self.finish_refresh(generation);
                }
                return;
            }

            self.set_path(path.to_owned());
            self.base = base;
            self.append_rows(generation, rows, done);
        }

        /// Applies the current grouping and any tags already read to a batch that
        /// is about to be inserted. Batch-local so an active section header is
        /// right before the completion sort, not only after it.
        fn decorate_rows(&self, rows: &mut [StoredRow]) {
            decorate_rows_snapshot(rows, self.order.grouping, &self.tags_cache, &self.base);
        }

        pub(super) fn append_rows(&mut self, generation: u64, rows: Vec<StoredRow>, done: bool) {
            if self.generation != generation {
                return;
            }

            if self.refresh.is_some() {
                if let Some(stage) = self.refresh.as_mut() {
                    stage.rows.extend(rows);
                }
                if done {
                    self.finish_refresh(generation);
                }
                return;
            }

            if self.filter_build.is_some() {
                let fits = self
                    .filter_build
                    .as_mut()
                    .is_some_and(|build| build.push_batch(&rows));
                if !fits {
                    self.filter_build = None;
                }
            }

            let mut rows = self.keep_visible(rows);
            self.schedule_link_checks(&self.base, &rows);
            self.decorate_rows(&mut rows);
            if !self.instant_filter.is_empty() {
                let query = self.instant_filter.clone();
                self.instant_unfiltered
                    .get_or_insert_with(Vec::new)
                    .extend(rows.iter().cloned());
                rows.retain(|row| row_matches_instant(row, &query));
            }
            let added = rows.len() as i32;
            let first = self.loaded;
            if added > 0 {
                let last = first + added - 1;
                self.begin_insert_rows(&QModelIndex::default(), first, last);
                {
                    let Self {
                        rows: stored,
                        base,
                        selection,
                        ..
                    } = self;
                    // A history entry restored before its listing was read has
                    // been waiting for exactly these rows; the head batch is
                    // what tells the selection which base their paths are
                    // spelled from.
                    selection.resolve_pending(base);
                    selection.rows_inserted(&mut rows);
                    stored.extend(rows);
                }
                // First batch only, and before the view sees the insertion: the
                // data moment, not the layout that follows it. See
                // `crates/dae-qt/src/startup.rs`.
                if first == 0 {
                    crate::window::startup_mark_once("qml-first-model");
                }
                self.end_insert_rows();
                if self.metadata_index.is_some() {
                    let start = first as usize;
                    let count = added as usize;
                    let Self {
                        rows,
                        metadata_index,
                        ..
                    } = self;
                    if let Some(index) = metadata_index.as_mut() {
                        for (offset, row) in rows[start..start + count].iter().enumerate() {
                            if !row.metadata_loaded {
                                index.insert(row.metadata_token, start + offset);
                            }
                        }
                    }
                }
                self.set_loaded(first + added);
                self.publish_selection_count();
            }

            if done {
                if let Some(build) = self.filter_build.take()
                    && self.filter_cache_eligible()
                    && self.wants_filter_cache()
                {
                    let order = self.order;
                    let sorted = rows_are_sorted(&build.rows, &order);
                    self.filter_cache = Some(Arc::new(build.rows));
                    self.filter_cache_order = sorted.then_some(order);
                }
                // Streamed chunks arrive in enumeration order, so each one is
                // sorted on its own but the sequence as a whole is not. Sorting
                // once here is what makes the finished listing obey the chosen
                // order without paying a reset per batch. `aboutToReload` inside
                // `resortRows` lets the view keep its scroll position.
                self.sort_at_completion();
                // Reordering moves rows; the token→position map is rebuilt on
                // the next metadata batch if one is still on its way.
                self.metadata_index = None;
                // The stream is over: a restored path that never matched a row is
                // a file that was renamed or deleted since the entry was captured.
                self.selection.settle();
                let pending = self.reload_pending;
                self.stream_id = None;
                if pending {
                    self.reload_pending = false;
                }
                let total = self.rows.len() as i32;
                self.publish_counts();
                // Status before `finished`: QML reads the status in
                // `onFinishedChanged`, which is emitted synchronously.
                self.set_status(format!(
                    "{total} item{}",
                    if total == 1 { "" } else { "s" }
                ));
                self.set_finished(true);
                // A change arrived during this read, so the rows just shown may
                // already be stale. Re-read now that the stream is over instead of
                // cancelling it mid-flight.
                if pending {
                    self.reload();
                }
            }
        }

        fn sort_at_completion(&mut self) {
            if self.rows.iter().any(|r| r.tree_depth > 0) {
                self.resort_rows();
                return;
            }
            if self.rows.len() < 2 || rows_are_sorted(&self.rows, &self.order) {
                return;
            }
            // A worker and a queued reply cost more than the sort for a directory
            // that fits in a few batches; only the large listings are offloaded.
            if self.rows.len() < WORKER_SORT_MIN_ROWS {
                self.resort_rows();
            } else {
                self.start_worker_sort();
            }
        }

        /// Snapshots the comparator's inputs and sorts an index permutation on a
        /// worker. The rows stay in the model and keep painting in their old order
        /// until `apply_worker_sort` lands on the Qt thread; a load, order change,
        /// row-count change or newer sort in between drops the result.
        fn start_worker_sort(&mut self) {
            let ticket = SortTicket {
                generation: self.generation,
                rows: self.rows.len(),
                order: self.order,
                request: self.sort_request.wrapping_add(1),
            };
            let snapshot_started = std::time::Instant::now();
            let entries = sort_snapshot(&self.rows);
            log::debug!(
                target: "dae::listing",
                "sort: {} rows, snapshot {:.1} ms",
                ticket.rows,
                snapshot_started.elapsed().as_secs_f64() * 1e3
            );
            {
                let rust = &mut *self;
                rust.sort_request = ticket.request;
                rust.sorting = true;
            }
            let thread = self.get_thread_handle();
            std::thread::spawn(move || {
                let sort_started = std::time::Instant::now();
                let perm = sort_permutation(&entries, &ticket.order);
                let sort_ms = sort_started.elapsed().as_secs_f64() * 1e3;
                let _ = thread
                    .invoke_mut(move |model| model.apply_worker_sort(ticket, perm, sort_ms));
            });
        }

        /// Applies a worker's permutation with the same one-reset shape as the
        /// synchronous path, plus `sortApplied` so the view can restore the scroll
        /// position the reset drops.
        fn apply_worker_sort(
            &mut self,
            ticket: SortTicket,
            perm: Vec<u32>,
            sort_ms: f64,
        ) {
            // Only the newest request may clear the flag: a superseded sort has
            // nothing to say about the rows the newer one is ordering.
            if self.sort_request == ticket.request {
                self.sorting = false;
            }
            if !worker_sort_is_current(
                self.closed,
                self.generation,
                self.rows.len(),
                self.order,
                self.sort_request,
                ticket,
                &perm,
            ) {
                return;
            }
            let expected = ticket.rows;
            let mut old_to_new = vec![0u32; perm.len()];
            for (new_index, &old_index) in perm.iter().enumerate() {
                old_to_new[old_index as usize] = new_index as u32;
            }
            self.about_to_reload();
            let model = self.get_qobject_ptr() as usize;
            crate::model_layout::begin(model);
            let permute_started = std::time::Instant::now();
            let rows = std::mem::take(&mut self.rows);
            // `is_permutation` above is the same check `apply_permutation` makes;
            // reaching its failure branch would lose every row.
            let rows = apply_permutation(rows, &perm).expect("validated permutation");
            let permute_ms = permute_started.elapsed().as_secs_f64() * 1e3;
            let layout_started = std::time::Instant::now();
            self.rows = rows;
            self.metadata_index = None;
            self.selection.invalidate();
            crate::model_layout::end(model, &old_to_new);
            let layout_ms = layout_started.elapsed().as_secs_f64() * 1e3;
            log::debug!(
                target: "dae::listing",
                "re-sort: {} rows, sort {:.1} ms, permute {:.1} ms, layout {:.1} ms",
                expected,
                sort_ms,
                permute_ms,
                layout_ms
            );
            self.sort_applied();
        }

        /// Applies a completed refresh. The new rows are already in hand, so the
        /// model can edit itself in place: the diff keeps every unchanged row and
        /// only inserts, removes or replaces the ones that differ. A full reset is
        /// reserved for a refresh that also changes the base or path, where the
        /// rows would address different files.
        fn finish_refresh(&mut self, generation: u64) {
            if self.generation != generation {
                self.refresh = None;
                return;
            }
            // The staged rows replace what a worker may still be permuting; its
            // indices describe the old rows even when the count happens to match.
            {
                let rust = &mut *self;
                rust.sorting = false;
                rust.sort_request = rust.sort_request.wrapping_add(1);
                rust.refresh_sort = None;
            }
            let Some(stage) = self.refresh.take() else {
                return;
            };
            let RefreshStage { rows, base, path } = stage;
            // Keep the raw stage for later filter switches when a filter is
            // active and the listing fits the cache budget. A refresh already
            // paid for the read; the extra copy is bounded and freed as soon
            // as the view returns to the unfiltered listing.
            if self.wants_filter_cache()
                && self.filter_cache_eligible()
                && rows_fit_filter_cache(&rows)
            {
                self.filter_cache = Some(Arc::new(rows.clone()));
                self.filter_cache_order = None;
                self.filter_cache_hidden = !self.flattened;
            } else {
                self.filter_cache = None;
                self.filter_cache_order = None;
            }
            // The stage holds the raw listing: filter and order it the same way a
            // first read would, so a refresh neither resurrects a hidden row nor
            // changes the order under the user.
            let mut fresh = self.keep_visible(rows);
            // Same split as the completion path: a large re-read orders on a
            // worker while the old rows keep painting, and the diff below runs
            // once the order lands instead of blocking the Qt thread for it.
            if fresh.len() >= WORKER_SORT_MIN_ROWS && !rows_are_sorted(&fresh, &self.order) {
                self.start_refresh_sort(fresh, base, path);
                return;
            }
            sort_rows(&mut fresh, &self.order);
            self.apply_refresh(generation, fresh, base, path);
        }

        /// Stages a filtered refresh for a worker sort, the refresh counterpart
        /// of `start_worker_sort`. The staged rows are not on screen yet, so the
        /// permutation is applied to them before the diff against the visible
        /// rows runs.
        fn start_refresh_sort(
            &mut self,
            fresh: Vec<StoredRow>,
            base: String,
            path: String,
        ) {
            let ticket = SortTicket {
                generation: self.generation,
                rows: fresh.len(),
                order: self.order,
                request: self.sort_request.wrapping_add(1),
            };
            let snapshot_started = std::time::Instant::now();
            let entries = sort_snapshot(&fresh);
            log::debug!(
                target: "dae::listing",
                "refresh sort: {} rows, snapshot {:.1} ms",
                ticket.rows,
                snapshot_started.elapsed().as_secs_f64() * 1e3
            );
            {
                let rust = &mut *self;
                rust.sort_request = ticket.request;
                rust.sorting = true;
                rust.refresh_sort = Some(RefreshSort {
                    stage: RefreshStage { rows: fresh, base, path },
                    ticket,
                });
            }
            let thread = self.get_thread_handle();
            std::thread::spawn(move || {
                let perm = sort_permutation(&entries, &ticket.order);
                let _ = thread.invoke_mut(move |model| model.apply_refresh_sort(ticket, perm));
            });
        }

        /// Lands a worker-ordered refresh. A reply whose ticket no longer owns the
        /// stage is ignored; one that was superseded by an interactive re-sort
        /// re-launches under the current order, because the refresh must still
        /// replace the visible rows.
        fn apply_refresh_sort(&mut self, ticket: SortTicket, perm: Vec<u32>) {
            let owns_stage = self
                .refresh_sort
                .as_ref()
                .is_some_and(|sort| sort.ticket.request == ticket.request);
            if !owns_stage {
                return;
            }
            if self.sort_request == ticket.request {
                self.sorting = false;
            }
            if self.closed || self.generation != ticket.generation {
                self.refresh_sort = None;
                return;
            }
            if self.sort_request != ticket.request || self.order != ticket.order {
                let Some(sort) = self.refresh_sort.take() else {
                    return;
                };
                self.start_refresh_sort(sort.stage.rows, sort.stage.base, sort.stage.path);
                return;
            }
            let Some(sort) = self.refresh_sort.take() else {
                return;
            };
            let rows = apply_permutation(sort.stage.rows, &perm).expect("validated permutation");
            log::debug!(
                target: "dae::listing",
                "refresh sort: {} rows landed",
                rows.len()
            );
            self.apply_refresh(ticket.generation, rows, sort.stage.base, sort.stage.path);
        }

        /// The second half of a refresh: the ordered replacement is diffed against
        /// the rows on screen so unchanged rows keep their delegates; a full reset
        /// is reserved for a refresh that also changes the base or path, where the
        /// rows would address different files.
        fn apply_refresh(
            &mut self,
            generation: u64,
            mut fresh: Vec<StoredRow>,
            base: String,
            path: String,
        ) {
            if self.generation != generation {
                return;
            }
            if !self.instant_filter.is_empty() {
                let query = self.instant_filter.clone();
                self.instant_unfiltered = Some(fresh.clone());
                fresh.retain(|row| row_matches_instant(row, &query));
            } else {
                self.instant_unfiltered = None;
            }
            self.schedule_link_checks(&base, &fresh);
            // The rows below are rebuilt, so the selection is captured by key: a
            // row that only moved keeps its flag, and one that really went away
            // leaves the count with it.
            let keep: std::collections::HashSet<String> = if self.selection.count() > 0 {
                self.selection
                    .selected_keys(&self.rows)
                    .into_iter()
                    .collect()
            } else {
                std::collections::HashSet::new()
            };

            let pending = self.reload_pending;
            let total = fresh.len() as i32;
            let path_changed = self.path.to_string() != path;
            let base_changed = self.base != base;

            self.stream_id = None;
            self.reload_pending = false;

            if path_changed || base_changed {
                if path_changed {
                    self.set_path(path.to_owned());
                }
                self.about_to_reload();
                self.begin_reset_model();
                {
                    let Self {
                        rows: stored,
                        base: stored_base,
                        selection,
                        ..
                    } = self;
                    *stored = fresh;
                    *stored_base = base;
                    *selection = Selection::default();
                    selection.flag(stored, &keep);
                }
                self.end_reset_model();
                self.set_loaded(total);
                self.publish_selection_count();
            } else {
                self.apply_refreshed_rows(fresh, &keep);
            }

            self.publish_counts();
            self.set_status(format!(
                "{total} item{}",
                if total == 1 { "" } else { "s" }
            ));
            self.set_finished(true);
            // A change arrived during this read; re-read now that the stream is
            // over instead of having shown a mix of the two listings.
            if pending {
                self.reload();
            }
        }

        /// Turns `fresh` into the smallest set of row operations that reaches it
        /// from the rows on screen. Unchanged rows keep their delegates, so a
        /// create/delete does not rebuild the whole view. `keep` holds the selected
        /// rows' keys: the ones that were re-inserted get their flags back, and the
        /// ones that are gone leave the count with them.
        fn apply_refreshed_rows(
            &mut self,
            mut fresh: Vec<StoredRow>,
            keep: &std::collections::HashSet<String>,
        ) {
            self.metadata_index = None;
            let (prefix, removed, added) = row_edit(&self.rows, &fresh);
            let mut middle: Vec<StoredRow> = fresh.drain(prefix..prefix + added).collect();

            if removed > 0 {
                self.begin_remove_rows(
                    &QModelIndex::default(),
                    prefix as i32,
                    (prefix + removed - 1) as i32,
                );
                {
                    let Self {
                        rows, selection, ..
                    } = self;
                    selection.rows_removed(&rows[prefix..prefix + removed]);
                    rows.drain(prefix..prefix + removed);
                }
                self.end_remove_rows();
            }
            if added > 0 {
                self.begin_insert_rows(
                    &QModelIndex::default(),
                    prefix as i32,
                    (prefix + added - 1) as i32,
                );
                {
                    let Self {
                        rows, selection, ..
                    } = self;
                    selection.flag(&mut middle, keep);
                    rows.splice(prefix..prefix, middle);
                }
                self.end_insert_rows();
            }

            let total = self.rows.len() as i32;
            self.set_loaded(total);
            self.publish_selection_count();
        }

        /// A watcher reported a change in `change`. The path is re-checked because an
        /// arm that lost a navigation can still have an event in flight.
        pub(super) fn reload_after_change(&mut self, change: Change) {
            if self.closed {
                return;
            }
            if self.stream_id.is_some() || self.filtering {
                // The displayed path may still be the requested spelling while the
                // head is in flight; the reload waits for it to adopt the
                // canonical one instead of being dropped by the comparison below.
                self.reload_pending = true;
                return;
            }
            if self.path.to_string() != change.path {
                return;
            }
            match change.names {
                Some(names) if self.can_patch(&names) => {
                    log::debug!(
                        target: "dae::listing",
                        "watcher: patching {} child(ren) of {}",
                        names.len(),
                        change.path
                    );
                    self.patch_rows(names);
                }
                Some(names) if self.can_patch_filtered_cache(&names) => {
                    log::debug!(
                        target: "dae::listing",
                        "watcher: patching filtered cache for {} child(ren) of {}",
                        names.len(),
                        change.path
                    );
                    self.patch_filter_cache(names);
                }
                _ => {
                    log::debug!(target: "dae::listing", "watcher: re-reading {}", change.path);
                    self.reload();
                }
            }
        }

        /// The state checks shared by both watcher patch destinations: a local
        /// finished view with no stream, sort, filter job or burst too large to
        /// resolve against the current rows.
        fn can_resolve_patch(&self, names: &[String]) -> bool {
            !self.remote
                && self.finished
                && !self.sorting
                && !self.filtering
                && !self.load_failed
                && self.refresh.is_none()
                && !names.is_empty()
                && names.len() <= PATCH_LIMIT
        }

        /// Whether a burst can be applied to the rows on screen instead of re-reading
        /// the directory. See [`plan_patch`] for what a patch is allowed to do.
        fn can_patch(&self, names: &[String]) -> bool {
            self.can_resolve_patch(names)
                // Only the plain name order is stable under a metadata change: any
                // other key or an active grouping would have to move the patched
                // row (and re-sort the listing).
                && self.order.key == SortKey::Name
                && !self.order.grouping.active()
                // A non-default filter dropped rows at insert time, so a row that
                // now passes it cannot be recovered without a re-read.
                && self.filter == RowFilter::default()
                && self.instant_filter.is_empty()
                && !self.flattened
        }

        /// Whether a burst can update the raw-filter cache and re-run the memory
        /// filter. The cache must already be in the current plain name order so
        /// a changed row stays where the patch resolved it and a new child can
        /// be inserted at its sorted position without a full sort.
        fn can_patch_filtered_cache(&self, names: &[String]) -> bool {
            !self.flattened
                && self.wants_filter_cache()
                && self.filter_cache_eligible()
                && self.filter_cache.is_some()
                && self.filter_cache_order == Some(self.order)
                && self.order.key == SortKey::Name
                && !self.order.grouping.active()
                && self.can_resolve_patch(names)
        }

        /// Reads the changed children off the GUI thread; `apply_patch` lands on the
        /// Qt thread carrying the generation the read started under.
        fn patch_rows(&mut self, names: Vec<String>) {
            let directory = self.path.to_string();
            let generation = self.generation;
            let thread = self.get_thread_handle();
            crate::runtime::spawn(async move {
                let requested = names.clone();
                let result = dae_core::fs::service::read_directory_changes(directory, requested).await;
                let _ = thread
                    .invoke_mut(move |model| model.apply_patch(generation, names, result));
            });
        }

        /// Reads the changed children for a filtered view whose raw cache can
        /// absorb them; the worker then re-filters from the patched cache.
        fn patch_filter_cache(&mut self, names: Vec<String>) {
            let directory = self.path.to_string();
            let generation = self.generation;
            let thread = self.get_thread_handle();
            crate::runtime::spawn(async move {
                let requested = names.clone();
                let result = dae_core::fs::service::read_directory_changes(directory, requested).await;
                let _ = thread
                    .invoke_mut(move |model| model.apply_filter_cache_patch(generation, names, result));
            });
        }

        fn apply_filter_cache_patch(
            &mut self,
            generation: u64,
            names: Vec<String>,
            result: Result<Vec<Option<DirectoryEntry>>, dae_core::fs::error::FileSystemError>,
        ) {
            if self.closed || self.generation != generation {
                return;
            }
            if self.stream_id.is_some() {
                self.reload_pending = true;
                return;
            }
            if !self.can_patch_filtered_cache(&names) {
                log::debug!(
                    target: "dae::listing",
                    "watcher: filtered cache state moved on, re-reading {}",
                    self.path
                );
                self.reload();
                return;
            }
            let Ok(entries) = result else {
                log::debug!(
                    target: "dae::listing",
                    "watcher: filtered cache read failed, re-reading {}",
                    self.path
                );
                self.reload();
                return;
            };
            let patch = self
                .filter_cache
                .as_deref()
                .and_then(|rows| plan_patch(rows, &self.base, &names, &entries));
            let Some(patch) = patch else {
                log::debug!(
                    target: "dae::listing",
                    "watcher: filtered cache patch cannot apply, re-reading {}",
                    self.path
                );
                self.reload();
                return;
            };
            if patch.is_empty() {
                return;
            }
            let mut rows = Arc::unwrap_or_clone(
                self.filter_cache
                    .take()
                    .expect("checked filter cache presence above"),
            );
            apply_patch_to_rows(&mut rows, patch, &self.order);
            let cache = Arc::new(rows);
            self.filter_cache = Some(Arc::clone(&cache));
            self.filter_cache_order = Some(self.order);
            self.start_filter_worker(cache);
            // A new or changed child can alter its Git state and visible tags;
            // the filter worker re-decorates from the current cache snapshot.
            self.begin_git_load(false);
        }

        fn apply_patch(
            &mut self,
            generation: u64,
            names: Vec<String>,
            result: Result<Vec<Option<DirectoryEntry>>, dae_core::fs::error::FileSystemError>,
        ) {
            if self.closed || self.generation != generation {
                return;
            }
            // A read started while the patch was being resolved (the user
            // navigated, or the directory was refreshed). It delivers the rows
            // itself, and re-reading now would cancel it and start the same walk
            // again; ask for one more read after it instead.
            if self.stream_id.is_some() {
                self.reload_pending = true;
                return;
            }
            // The state the patch was resolved against moved on: the last read
            // failed, or the order or the filter no longer matches the rows.
            if self.refresh.is_some()
                || !self.finished
                || self.load_failed
                || self.filtering
                || self.order.key != SortKey::Name
                || self.filter != RowFilter::default()
                || !self.instant_filter.is_empty()
                || self.flattened
            {
                log::debug!(
                    target: "dae::listing",
                    "watcher: state moved on, re-reading {}",
                    self.path
                );
                self.reload();
                return;
            }
            let Ok(entries) = result else {
                // A stat that failed (the directory went away, a permission change)
                // is answered better by a read, which also reports the failure.
                log::debug!(
                    target: "dae::listing",
                    "watcher: patch read failed, re-reading {}",
                    self.path
                );
                self.reload();
                return;
            };
            let Some(patch) = plan_patch(&self.rows, &self.base, &names, &entries) else {
                // A child changed kind, so its place in the folder grouping is no
                // longer the one the rows have. Let the reader sort that out.
                log::debug!(
                    target: "dae::listing",
                    "watcher: a child changed kind or spelling, re-reading {}",
                    self.path
                );
                self.reload();
                return;
            };
            if patch.is_empty() {
                return;
            }
            self.apply_row_patch(patch);
        }

        /// Applies a resolved patch with the smallest signals it can: one remove or
        /// insert per changed row, and one `dataChanged` span per run of
        /// replacements. No reset, so the scroll position and the delegates survive.
        fn apply_row_patch(&mut self, patch: RowPatch) {
            self.metadata_index = None;
            let RowPatch {
                mut removals,
                replacements,
                insertions,
            } = patch;
            let (removed, replaced, inserted) = (removals.len(), replacements.len(), insertions.len());
            // A watcher patch carries a freshly built link row too; verify it
            // on the same background path as a full listing.
            self.schedule_link_checks(
                &self.base,
                insertions
                    .iter()
                    .chain(replacements.iter().map(|(_, row)| row)),
            );
            removals.sort_unstable();

            for &index in removals.iter().rev() {
                self.begin_remove_rows(
                    &QModelIndex::default(),
                    index as i32,
                    index as i32,
                );
                {
                    let Self {
                        rows, selection, ..
                    } = self;
                    selection.rows_removed(&rows[index..index + 1]);
                    rows.remove(index);
                }
                self.end_remove_rows();
            }

            let mut changed: Vec<(usize, StoredRow)> = replacements
                .into_iter()
                .map(|(index, row)| (index_after_removals(index, &removals), row))
                .collect();
            changed.sort_unstable_by_key(|(index, _)| *index);

            let mut runs: Vec<(i32, i32)> = Vec::new();
            for (index, _) in &changed {
                match runs.last_mut() {
                    Some((_, last)) if *last as usize + 1 == *index => *last = *index as i32,
                    _ => runs.push((*index as i32, *index as i32)),
                }
            }
            for (index, mut row) in changed {
                // The same file with new metadata: the selection is view state and
                // survives the replacement, and so do the tags already read.
                row.selected = self.rows[index].selected;
                row.tags = self.rows[index].tags.clone();
                row.group_label = self.rows[index].group_label.clone();
                row.group_rank = self.rows[index].group_rank;
                self.rows[index] = row;
            }
            let parent = QModelIndex::default();
            for (first, last) in runs {
                let top = self.index(first, 0, &parent);
                let bottom = self.index(last, 0, &parent);
                self.data_changed(&top, &bottom);
            }

            let order = self.order;
            let mut insertions = insertions;
            insertions.sort_by(|left, right| compare_rows(left, right, &order));
            for row in insertions {
                let at = self.rows.partition_point(|existing| {
                    compare_rows(existing, &row, &order) != Ordering::Greater
                });
                self.begin_insert_rows(&QModelIndex::default(), at as i32, at as i32);
                self.rows.insert(at, row);
                self.end_insert_rows();
            }

            let total = self.rows.len() as i32;
            self.set_loaded(total);
            // Every insert above moved the rows after it, and a removal dropped
            // one outright: the cached indices no longer address the selected rows.
            self.selection.invalidate();
            self.set_status(format!(
                "{total} item{}",
                if total == 1 { "" } else { "s" }
            ));
            log::debug!(
                target: "dae::listing",
                "watcher: {} rows now ({} removed, {} replaced, {} inserted)",
                total,
                removed,
                replaced,
                inserted
            );
            // The patched rows can change what the Git column says for them (a saved
            // file turns modified, a new one untracked), so re-read the status. This
            // is the same read a reload triggers, without the branch enumeration.
            self.begin_git_load(false);
        }

        #[cfg(test)]
        pub(super) fn test_install_rows(&mut self, rows: Vec<StoredRow>, order: ViewOrder) {
            self.rows = rows;
            self.base = "K:/dae/".to_owned();
            self.order = order;
        }

        #[cfg(test)]
        pub(super) fn test_resort_rows(&mut self) {
            self.resort_rows();
        }

        #[cfg(test)]
        pub(super) fn test_row_names(&self) -> Vec<String> {
            self.rows.iter().map(|row| row.name.clone()).collect()
        }

        pub(super) fn mark_failed(&mut self, generation: u64, message: String) {
            if self.generation != generation {
                return;
            }
            self.stream_id = None;
            self.reload_pending = false;
            self.metadata_pending = false;
            self.metadata_index = None;
            self.load_failed = true;
            // A failed refresh keeps the rows already on screen; a failed
            // navigation had already cleared them.
            self.refresh = None;
            self.filter_request = self.filter_request.wrapping_add(1);
            self.filtering = false;
            self.filter_cache = None;
            self.filter_cache_order = None;
            self.filter_build = None;
            self.set_status(message);
            self.set_finished(true);
        }
    }
}

pub use rows::DirectoryListModel;

impl QmlElement for DirectoryListModel {
    const URI: &str = "dae";
    const ELEMENT_NAME: &str = "DirectoryListModel";
    const MINOR_VERSION: u8 = 0;
    const MAJOR_VERSION: u8 = 1;
    const IS_SINGLETON: bool = false;
}

/// One coalesced watcher burst for the directory a model displays.
///
/// The core reports the children the OS event named, so a rename or a save can
/// be applied to the rows on screen instead of re-reading a directory of tens
/// of thousands of entries. `names` is `None` when the event could not be
/// pinned to children — the core's documented "re-read, something differs"
/// answer — and the only safe response then is a full reload.
struct Change {
    path: String,
    names: Option<Vec<String>>,
}

impl Change {
    fn from_event(path: String, names: Vec<String>) -> Self {
        // An empty list is the core's "something differs, re-read" signal, not
        // "nothing changed".
        if names.is_empty() {
            return Self { path, names: None };
        }
        // One event can name the same child twice (a rename reports the old and
        // the new path); a patch plans row edits by name, so duplicates would
        // edit the same row twice.
        let mut names = names;
        names.sort_unstable();
        names.dedup();
        Self {
            path,
            names: Some(names),
        }
    }

    /// Folds a later event of the same burst into this one. Names are unioned
    /// because every one of them has to be patched; one unattributable event
    /// makes the whole burst a re-read.
    fn merge(&mut self, next: Change) {
        if self.path != next.path {
            // The burst spans a navigation: only the newest directory has rows
            // on screen, and the older names address rows that are gone.
            *self = next;
            return;
        }
        match (&mut self.names, next.names) {
            (Some(mine), Some(mut theirs)) => {
                mine.append(&mut theirs);
                mine.sort_unstable();
                mine.dedup();
            }
            _ => self.names = None,
        }
    }
}

/// How many children one burst may patch before the re-read wins. `plan_patch`
/// resolves every requested name in one pass over the rows; keeping the burst
/// small bounds the row edits and the single folded-name confirmation pass, so
/// a big copy or extraction is cheaper to answer with the streamed reader than
/// with a row edit per name.
const PATCH_LIMIT: usize = 64;

/// Listings below this size are re-sorted in place. The snapshot clone, the
/// worker and the queued reply cost more than the sort itself at that size, and
/// the reset that follows would be the whole stall anyway.
const WORKER_SORT_MIN_ROWS: usize = 2_048;

/// Forwards the directory watcher's events into the model's Qt thread.
///
/// The core arms a watcher for the directory this listing displays (see
/// `dae_core::fs::listing::open_streamed_listing`), and the watcher reports
/// changes here. A burst — a copy, an extraction — is coalesced: the reload is
/// delivered once the burst has been quiet for [`CHANGE_DEBOUNCE`], so a
/// directory being written into is not reset once per file.
struct ListingHost {
    thread: Arc<QThreadHandle<DirectoryListModel>>,
    /// Created on the first event, so a load whose watcher was already armed
    /// (the steady-state refresh) costs nothing.
    changes: Mutex<Option<mpsc::Sender<Change>>>,
}

impl ListingHost {
    fn new(thread: QThreadHandle<DirectoryListModel>) -> Self {
        Self {
            thread: Arc::new(thread),
            changes: Mutex::new(None),
        }
    }
}

impl Host for ListingHost {
    fn emit(&self, event: Event) {
        let Event::DirectoryChanged { path, names } = event else {
            return;
        };

        let mut changes = self.changes.lock().expect("listing host lock poisoned");
        let sender = changes.get_or_insert_with(|| {
            let (sender, receiver) = mpsc::channel();
            let thread = Arc::clone(&self.thread);
            std::thread::spawn(move || forward_changes(receiver, thread));
            sender
        });
        let _ = sender.send(Change::from_event(path, names));
    }
}

/// How long a watcher burst has to go quiet before its reload is delivered.
/// Matches the web shell's debounce, and stays below the interval at which a
/// person notices the list is stale.
const CHANGE_DEBOUNCE: Duration = Duration::from_millis(150);

fn forward_changes(
    changes: mpsc::Receiver<Change>,
    thread: Arc<QThreadHandle<DirectoryListModel>>,
) {
    let mut pending = match changes.recv() {
        Ok(change) => change,
        Err(_) => return,
    };

    loop {
        match changes.recv_timeout(CHANGE_DEBOUNCE) {
            Ok(change) => pending.merge(change),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let change = pending;
                thread.invoke_mut(move |model| model.reload_after_change(change));
                pending = match changes.recv() {
                    Ok(change) => change,
                    Err(_) => return,
                };
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// The shell end of `dae_core::fs::listing::BatchTarget`.
///
/// `open_streamed_listing` returns the head directly and streams the rest, so
/// the head must be inserted before the first streamed batch. A batch that
/// races the head waits in `pending` while `head_ready` is false; the release
/// and the normal path both queue under the same lock, which keeps delivery
/// order equal to the reader's order.
struct QtBatchTarget {
    thread: QThreadHandle<DirectoryListModel>,
    generation: u64,
    lazy: bool,
    state: Mutex<TargetState>,
}

enum PendingDelivery {
    Rows(Batch),
    Metadata(Vec<RowMetadata>, bool),
}

#[derive(Default)]
struct TargetState {
    head_ready: bool,
    pending: Vec<PendingDelivery>,
}

impl QtBatchTarget {
    fn new(thread: QThreadHandle<DirectoryListModel>, generation: u64, lazy: bool) -> Self {
        Self {
            thread,
            generation,
            lazy,
            state: Mutex::new(TargetState::default()),
        }
    }

    fn queue_rows(&self, rows: Vec<StoredRow>, done: bool) -> bool {
        let generation = self.generation;
        self.thread
            .invoke_mut(move |model| model.append_rows(generation, rows, done));
        true
    }

    fn queue_batch(&self, batch: Batch) -> bool {
        let done = batch.done;
        let rows = batch
            .rows
            .into_iter()
            .map(StoredRow::from_listing)
            .collect();
        self.queue_rows(rows, done)
    }

    fn queue_metadata(&self, rows: Vec<RowMetadata>, done: bool) -> bool {
        let generation = self.generation;
        self.thread
            .invoke_mut(move |model| model.apply_metadata(generation, rows, done));
        true
    }

    fn deliver_head(
        &self,
        base: String,
        path: String,
        breadcrumbs: Vec<Breadcrumb>,
        rows: Vec<StoredRow>,
        done: bool,
    ) {
        let mut state = self.state.lock().expect("listing target poisoned");
        let generation = self.generation;
        let lazy = self.lazy;
        self.thread.invoke_mut(move |model| {
            model.append_head(
                generation,
                base,
                path,
                breadcrumbs,
                rows,
                done,
                lazy && !done,
            )
        });
        state.head_ready = true;
        for pending in state.pending.drain(..) {
            match pending {
                PendingDelivery::Rows(batch) => {
                    self.queue_batch(batch);
                }
                PendingDelivery::Metadata(rows, done) => {
                    self.queue_metadata(rows, done);
                }
            }
        }
    }

    fn fail(&self, message: String) {
        let generation = self.generation;
        self.thread
            .invoke_mut(move |model| model.mark_failed(generation, message));
    }

    fn need_archive_password(&self, requested_path: String, wrong_password: bool) {
        let generation = self.generation;
        self.thread.invoke_mut(move |model| {
            model.handle_archive_password_required(generation, requested_path, wrong_password)
        });
    }
}

impl BatchTarget for QtBatchTarget {
    fn deliver(&self, batch: Batch) -> bool {
        let mut state = self.state.lock().expect("listing target poisoned");
        if !state.head_ready {
            state.pending.push(PendingDelivery::Rows(batch));
            return true;
        }
        self.queue_batch(batch)
    }

    fn deliver_metadata(&self, batch: listing::MetadataBatch) -> bool {
        let mut state = self.state.lock().expect("listing target poisoned");
        if !state.head_ready {
            state
                .pending
                .push(PendingDelivery::Metadata(batch.rows, batch.done));
            return true;
        }
        self.queue_metadata(batch.rows, batch.done)
    }
}

fn next_stream_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!("qt-{}", NEXT.fetch_add(1, AtomicOrdering::Relaxed))
}

/// A distinct registry key per model, so two tabs showing the same directory
/// each keep their own observation (one arm must not steal the other's).
fn next_watcher_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!("qt-view-{}", NEXT.fetch_add(1, AtomicOrdering::Relaxed))
}

/// The smallest single block of rows that has to change to turn `old` into
/// `new`: everything before the common prefix and after the common suffix is
/// kept. Returns `(prefix, removed, added)`.
///
/// A create or delete therefore costs one insert or one remove — the rest of
/// the view keeps its delegates — instead of the whole-model reset that made
/// the list flicker. A change spread across the listing widens the block, but
/// it is still a legal edit: the rows in it are removed and re-inserted.
fn row_edit(old: &[StoredRow], new: &[StoredRow]) -> (usize, usize, usize) {
    let prefix = old
        .iter()
        .zip(new.iter())
        .take_while(|(old, new)| old == new)
        .count();
    // The suffix must not overlap the prefix when the lists share a tail that
    // is longer than what is left after the prefix.
    let max_suffix = old.len().min(new.len()) - prefix;
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take(max_suffix)
        .take_while(|(old, new)| old == new)
        .count();

    (
        prefix,
        old.len() - prefix - suffix,
        new.len() - prefix - suffix,
    )
}

/// Whether `row` is the entry `row_for_path` would call `path` under `base`.
fn row_matches_path(row: &StoredRow, base: &str, path: &str) -> bool {
    match &row.path {
        Some(full) => full == path,
        None => path.strip_prefix(base) == Some(row.name.as_str()),
    }
}

/// The row whose full path is `path`, or `None`.
///
/// The normal row shape is `(base, name)`, so the comparison is a borrowed
/// `strip_prefix` instead of building `base + name` for every row: a lookup on
/// a 120,000-row listing used to allocate 120,000 `String`s, and it sits at the
/// end of every model reset and on every Shift-click anchor. Strip the base
/// once instead of comparing its prefix against every row.
fn row_for_path(rows: &[StoredRow], base: &str, path: &str) -> Option<usize> {
    let under_base = path.strip_prefix(base);
    rows.iter().position(|row| match &row.path {
        // A row outside the listing base carries its whole spelling.
        Some(full) => full == path,
        None => under_base == Some(row.name.as_str()),
    })
}

/// The first row at or after `start`, wrapping once past the end, whose name
/// begins with `needle`, or `None`.
///
/// This is the type-ahead scan. It runs over the rows in Rust so a miss — the
/// common case — costs no cxx-qt call, no `QString` and no JS `toLowerCase` per
/// row. `needle` must already be lowercase; [`folded_starts_with`] folds the
/// row names as it compares.
fn row_matches_instant(row: &StoredRow, query: &str) -> bool {
    dae_core::pinyin::matches_query(&row.name, query)
        || row
            .path
            .as_deref()
            .is_some_and(|p| dae_core::pinyin::matches_query(p, query))
}

fn find_name_prefix(rows: &[StoredRow], start: usize, needle: &str) -> Option<usize> {
    if rows.is_empty() {
        return None;
    }
    let start = start % rows.len();
    (start..rows.len())
        .chain(0..start)
        .find(|&index| {
            folded_starts_with(&rows[index].name, needle)
                || dae_core::pinyin::matches_prefix(&rows[index].name, needle)
        })
}

/// The paths a full tag load asks for, one per distinct spelling. Dedup runs
/// on a borrowed key: a `paths.contains` per row is O(rows²) string
/// comparisons on the Qt thread. A row's key is its stored path when it has
/// one, else its name — names are unique within the base, and a stored path
/// always carries separators a name cannot contain.
fn tag_load_paths(rows: &[StoredRow], base: &str) -> Vec<String> {
    let mut paths: Vec<String> = Vec::with_capacity(rows.len());
    let mut seen: HashSet<&str> = HashSet::with_capacity(rows.len());
    for row in rows {
        let key = row.path.as_deref().unwrap_or(row.name.as_str());
        if seen.insert(key) {
            paths.push(row.full_path(base));
        }
    }
    paths
}

/// The row edits a watcher patch resolves to.
struct RowPatch {
    /// Indices of rows that no longer exist, ascending.
    removals: Vec<usize>,
    /// Rows whose metadata changed, with their index in the current rows.
    replacements: Vec<(usize, StoredRow)>,
    /// Children that were not on screen yet, in no particular order.
    insertions: Vec<StoredRow>,
}

impl RowPatch {
    fn is_empty(&self) -> bool {
        self.removals.is_empty() && self.replacements.is_empty() && self.insertions.is_empty()
    }
}

/// Builds the token → row position map for the rows still waiting on a lazy
/// metadata fill. Eager rows are skipped, so their zero token never collides.
fn metadata_index_for_rows(rows: &[StoredRow]) -> HashMap<u32, usize> {
    let mut index = HashMap::with_capacity(rows.len());
    for (position, row) in rows.iter().enumerate() {
        if !row.metadata_loaded {
            index.insert(row.metadata_token, position);
        }
    }
    index
}

/// Applies a lazy listing's metadata fill to the rows named by its tokens.
/// A row whose `metadata_loaded` is already true came from a newer read (the
/// watcher patched it while the fill was in flight), so its values win.
fn apply_metadata_to_rows(
    rows: &mut [StoredRow],
    index: &mut HashMap<u32, usize>,
    updates: Vec<RowMetadata>,
) -> Vec<usize> {
    let mut changed = Vec::with_capacity(updates.len());
    for update in updates {
        let Some(position) = index.remove(&update.metadata_token) else {
            continue;
        };
        let Some(row) = rows.get_mut(position) else {
            continue;
        };
        if row.metadata_loaded || row.metadata_token != update.metadata_token {
            continue;
        }
        row.metadata_loaded = true;
        row.size = update.size;
        row.modified_at = update.modified_at;
        row.created_at = update.created_at;
        row.created_fallback = update.created_fallback;
        row.read_only = update.read_only;
        row.executable = update.executable;
        if let Some(broken) = update.broken_link {
            row.broken_link = broken;
        }
        changed.push(position);
    }
    changed
}

/// Applies a watcher patch to a raw cache sorted under `order` without model
/// signals. The cache keeps the plain name order, so a changed row stays at
/// its index and a new child lands at its sorted position.
fn apply_patch_to_rows(rows: &mut Vec<StoredRow>, patch: RowPatch, order: &ViewOrder) {
    let RowPatch {
        mut removals,
        replacements,
        mut insertions,
    } = patch;
    removals.sort_unstable();
    for &index in removals.iter().rev() {
        rows.remove(index);
    }
    for (index, row) in replacements {
        rows[index_after_removals(index, &removals)] = row;
    }
    insertions.sort_by(|left, right| compare_rows(left, right, order));
    for row in insertions {
        let at = rows.partition_point(|existing| {
            compare_rows(existing, &row, order) != Ordering::Greater
        });
        rows.insert(at, row);
    }
}

/// Resolves a watcher patch into row edits, or `None` when it cannot be applied
/// in place.
///
/// `names` is the request and `entries` its answer, index for index; `None` in
/// `entries` is a child that no longer exists. The caller has restricted this to
/// the name order, so a metadata change keeps its row where it is. Two cases
/// still need the reader: a child that changed *kind* (folders lead, so its
/// place in the listing moved) and a name that differs from a row only by case.
/// The second one is not a rename on every platform — a case-insensitive
/// filesystem can report a spelling the listing did not, and matching it would
/// duplicate the row where the names are distinct, while missing it would add a
/// second row where they are not.
fn plan_patch(
    rows: &[StoredRow],
    base: &str,
    names: &[String],
    entries: &[Option<DirectoryEntry>],
) -> Option<RowPatch> {
    debug_assert_eq!(names.len(), entries.len());
    let mut patch = RowPatch {
        removals: Vec::new(),
        replacements: Vec::new(),
        insertions: Vec::new(),
    };
    // One pass over the rows resolves every requested name. A `position`
    // scan per name is O(names × rows): 64 names over a 120k-row listing is
    // millions of string comparisons on the Qt thread. The map holds only
    // the request, so the pass is a cheap membership test per row.
    let mut wanted: HashMap<&str, usize> = HashMap::with_capacity(names.len());
    for (slot, name) in names.iter().enumerate() {
        wanted.insert(name.as_str(), slot);
    }
    let mut found: Vec<Option<usize>> = vec![None; names.len()];
    for (index, row) in rows.iter().enumerate() {
        if let Some(&slot) = wanted.get(row.name.as_str()) {
            found[slot] = Some(index);
        }
    }
    let mut missing = Vec::new();
    for (slot, (name, entry)) in names.iter().zip(entries).enumerate() {
        match (found[slot], entry) {
            (Some(index), None) => patch.removals.push(index),
            (Some(index), Some(entry)) => {
                let row = StoredRow::from_entry(entry, base);
                if row.kind != rows[index].kind {
                    return None;
                }
                if row != rows[index] {
                    patch.replacements.push((index, row));
                }
            }
            (None, entry) => {
                missing.push(name.as_str());
                if let Some(entry) = entry {
                    patch.insertions.push(StoredRow::from_entry(entry, base));
                }
            }
        }
    }
    // A requested name the rows do not spell exactly may still name a row
    // that differs only by case. Confirming that used to scan every row once
    // per missing name (64 new children over 120k rows was 7.7M folded
    // comparisons on the Qt thread); fold the missing names once and scan the
    // rows once with a reused buffer instead.
    if !missing.is_empty() {
        let mut folded_names: HashSet<String> = HashSet::with_capacity(missing.len());
        for name in missing {
            folded_names.insert(folded_name(name));
        }
        let folded_lengths: HashSet<usize> =
            folded_names.iter().map(String::len).collect();
        let mut row_name = String::new();
        for row in rows {
            // ASCII folds byte for byte, so a row whose name length no
            // requested name shares cannot match without folding it.
            if row.name.is_ascii() && !folded_lengths.contains(&row.name.len()) {
                continue;
            }
            folded_into(&row.name, &mut row_name);
            if folded_names.contains(row_name.as_str()) {
                return None;
            }
        }
    }
    Some(patch)
}

/// The index a row has once the removals before it have been applied.
fn index_after_removals(index: usize, removals: &[usize]) -> usize {
    index - removals.partition_point(|&removed| removed < index)
}

/// The lowercase spelling of `name`, matching [`Folded`] character for
/// character.
fn folded_name(name: &str) -> String {
    let mut folded = String::with_capacity(name.len());
    folded_into(name, &mut folded);
    folded
}

/// Writes [`folded_name`] into a reused buffer, for scanning many row names
/// without allocating each one. ASCII takes a byte-wise fast path.
fn folded_into(name: &str, out: &mut String) {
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
fn folded_starts_with(name: &str, needle: &str) -> bool {
    let mut name = Folded::new(name);
    for expected in needle.chars() {
        match name.next() {
            Some(actual) if actual == expected => {}
            _ => return false,
        }
    }
    true
}

/// The coarse Git state QML paints for one direct child.
///
/// The core keys entries by the spelling Git reported. On a case-insensitive
/// filesystem the directory listing can disagree about case, so fall back to a
/// lookup in `folded` — the same entries keyed by ASCII-lowercased name —
/// before treating the row as clean. `data()` runs per visible cell, so the
/// fallback must not scan `entries`: a clean row is the common case, and the
/// old linear scan made every one of them pay for the directory's dirty tail.
fn git_badge(
    entries: &HashMap<String, GitEntryStatusKind>,
    folded: &HashMap<String, GitEntryStatusKind>,
    directory_untracked: bool,
    name: &str,
) -> &'static str {
    if directory_untracked {
        return "untracked";
    }
    if entries.is_empty() {
        return "";
    }
    let kind = entries
        .get(name)
        .copied()
        .or_else(|| folded.get(&name.to_ascii_lowercase()).copied());
    match kind {
        Some(GitEntryStatusKind::Added) => "added",
        Some(GitEntryStatusKind::Modified) => "modified",
        Some(GitEntryStatusKind::Untracked) => "untracked",
        None => "",
    }
}

/// The listing's `mtime-size`, used to version a per-file icon URL. Type icons
/// are shared and deliberately not versioned.
fn icon_version(row: &StoredRow) -> String {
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
fn thumbnail_url(remote: bool, path: &str, name: &str, row: &StoredRow) -> String {
    if remote && !dae_core::fs::preview::is_thumbnail_path(path) {
        return String::new();
    }
    thumbnail_for(path, name, row.kind, &icon_version(row))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str) -> DirectoryEntry {
        DirectoryEntry {
            name: path.rsplit(['/', '\\']).next().unwrap_or(path).to_owned(),
            path: path.to_owned(),
            kind: EntryKind::File,
            modified_at: Some(1_000),
            created_at: Some(900),
            created_fallback: false,
            size: Some(2_048),
            hidden: true,
            read_only: true,
            broken_link: None,
            attributes: 0,
        }
    }

    fn pending_listing(name: &str, metadata_token: u32) -> ListingRow {
        ListingRow {
            name: name.to_owned(),
            path: None,
            kind: EntryKind::File,
            modified_at: None,
            created_at: None,
            created_fallback: false,
            size: None,
            hidden: false,
            read_only: false,
            executable: false,
            broken_link: None,
            attributes: 0,
            metadata_loaded: false,
            metadata_token,
        }
    }

    #[test]
    fn lazy_metadata_is_opt_in_via_exactly_one() {
        assert!(!lazy_metadata_flag(None));
        assert!(!lazy_metadata_flag(Some(std::ffi::OsStr::new(""))));
        assert!(!lazy_metadata_flag(Some(std::ffi::OsStr::new("0"))));
        assert!(!lazy_metadata_flag(Some(std::ffi::OsStr::new("true"))));
        assert!(lazy_metadata_flag(Some(std::ffi::OsStr::new("1"))));
    }

    #[test]
    fn lazy_metadata_gate_is_opt_in_and_default_view_only() {
        let model = DirectoryListModel::default_with_attached_qobject();
        let state = model.borrow();
        assert!(!state.lazy_metadata_eligible(false, false, false, false));
        assert_eq!(
            state.lazy_metadata_eligible(true, false, false, false),
            cfg!(target_os = "linux")
        );
        assert!(!state.lazy_metadata_eligible(true, true, false, false));
        assert!(!state.lazy_metadata_eligible(true, false, true, false));
        assert!(!state.lazy_metadata_eligible(true, false, false, true));
    }

    #[test]
    fn lazy_metadata_updates_fill_pending_rows_and_ignore_loaded_ones() {
        let mut rows = vec![
            StoredRow::from_listing(pending_listing("a.txt", 7)),
            StoredRow::from_listing(pending_listing("b.txt", 8)),
        ];
        assert!(rows.iter().all(|row| !row.metadata_loaded));
        let mut index = metadata_index_for_rows(&rows);
        assert_eq!(index.len(), 2);

        let update = RowMetadata {
            metadata_token: 7,
            modified_at: Some(1_234),
            created_at: Some(1_000),
            created_fallback: true,
            size: Some(4_096),
            read_only: true,
            executable: true,
            broken_link: None,
        };
        assert_eq!(
            apply_metadata_to_rows(&mut rows, &mut index, vec![update]),
            vec![0]
        );
        assert!(rows[0].metadata_loaded);
        assert_eq!(rows[0].size, Some(4_096));
        assert_eq!(rows[0].modified_at, Some(1_234));
        assert!(rows[0].created_fallback);
        assert!(rows[0].read_only);
        assert!(rows[0].executable);
        assert!(!rows[1].metadata_loaded, "b.txt is still waiting for its stat");

        // The watcher replaced a row while the lazy fill was in flight; the
        // delayed stat must not overwrite the newer metadata. Its token is no
        // longer in the pending index.
        let stale = RowMetadata {
            metadata_token: 7,
            size: Some(1),
            ..update
        };
        assert!(apply_metadata_to_rows(&mut rows, &mut index, vec![stale]).is_empty());
        assert_eq!(rows[0].size, Some(4_096));
    }

    #[test]
    fn remote_rows_thumbnail_only_the_formats_qt_decodes() {
        let row = StoredRow::from_entry(&entry("smb://nas/share/logo.png"), "smb://nas/share/");
        // A remote image is worth the wire: the fetch and the decode both
        // happen in process.
        assert!(thumbnail_url(true, "smb://nas/share/logo.png", "logo.png", &row).contains(
            "image://thumbnail/smb%3A//nas/share/logo.png"
        ));
        // A remote PDF stays a type glyph: megabytes no producer can read.
        let row = StoredRow::from_entry(&entry("smb://nas/share/report.pdf"), "smb://nas/share/");
        assert_eq!(
            thumbnail_url(true, "smb://nas/share/report.pdf", "report.pdf", &row),
            ""
        );
        // Local rows keep the desktop-produced types.
        let row = StoredRow::from_entry(&entry("K:/dae/report.pdf"), "K:/dae/");
        assert!(thumbnail_url(false, "K:/dae/report.pdf", "report.pdf", &row).contains(
            "image://thumbnail/K%3A/dae/report.pdf"
        ));
    }

    #[test]
    fn the_summary_counts_each_kind_once_and_finds_the_newest_stamp() {
        let mut folder = StoredRow::from_entry(&entry("K:/dae/src"), "K:/dae/");
        folder.kind = EntryKind::Directory;
        let mut image = StoredRow::from_entry(&entry("K:/dae/logo.png"), "K:/dae/");
        image.modified_at = Some(5_000);
        let mut document = StoredRow::from_entry(&entry("K:/dae/readme.md"), "K:/dae/");
        document.modified_at = None;
        let mut link = StoredRow::from_entry(&entry("K:/dae/link"), "K:/dae/");
        link.kind = EntryKind::Symlink;
        link.modified_at = Some(9_000);

        folder.group_label = "A".to_owned();
        image.group_label = "A".to_owned();
        document.group_label = "B".to_owned();
        link.group_label = "B".to_owned();

        let summary = summarize(&[folder, image, document, link]);
        assert_eq!(summary.folders, 1);
        assert_eq!(summary.files, 2);
        assert_eq!(summary.images, 1);
        assert_eq!(summary.groups.get("A"), Some(&2));
        assert_eq!(summary.groups.get("B"), Some(&2));
        assert_eq!(
            groups_json(&summary.groups),
            "[{\"label\":\"A\",\"count\":2},{\"label\":\"B\",\"count\":2}]"
        );
        // A symlink is neither kind, but its stamp is still a change in this
        // directory, so the heading's "updated" date follows it.
        assert_eq!(summary.newest, 9_000);
        assert_eq!(summarize(&[]), RowSummary::default());
    }

    #[test]
    fn rows_under_the_base_keep_only_the_name() {
        let row = StoredRow::from_entry(&entry("K:/dae/\u{6587}\u{4ef6}.txt"), "K:/dae/");
        assert!(row.path.is_none());
        assert_eq!(row.full_path("K:/dae/"), "K:/dae/\u{6587}\u{4ef6}.txt");
    }

    #[test]
    fn rows_outside_the_base_keep_their_spelling() {
        let row = StoredRow::from_entry(&entry("K:/elsewhere/file.txt"), "K:/dae/");
        assert_eq!(row.path.as_deref(), Some("K:/elsewhere/file.txt"));
    }

    #[test]
    fn git_badges_map_core_kinds_and_ignore_file_name_case() {
        let mut entries = HashMap::new();
        entries.insert("Readme.md".to_owned(), GitEntryStatusKind::Modified);
        entries.insert("logo.svg".to_owned(), GitEntryStatusKind::Added);
        let folded: HashMap<String, GitEntryStatusKind> = entries
            .iter()
            .map(|(name, kind)| (name.to_ascii_lowercase(), *kind))
            .collect();
        assert_eq!(git_badge(&entries, &folded, false, "Readme.md"), "modified");
        assert_eq!(git_badge(&entries, &folded, false, "readme.md"), "modified");
        assert_eq!(git_badge(&entries, &folded, false, "logo.svg"), "added");
        assert_eq!(git_badge(&entries, &folded, false, "clean.txt"), "");
        assert_eq!(git_badge(&entries, &folded, true, "clean.txt"), "untracked");
    }

    fn rows(names: &[&str]) -> Vec<StoredRow> {
        names
            .iter()
            .map(|name| StoredRow::from_entry(&entry(&format!("K:/dae/{name}")), "K:/dae/"))
            .collect()
    }

    #[test]
    fn an_unchanged_listing_edits_nothing() {
        let old = rows(&["a.txt", "b.txt"]);
        assert_eq!(row_edit(&old, &old.clone()), (2, 0, 0));
    }

    #[test]
    fn a_new_entry_is_one_insert_at_its_sorted_position() {
        let old = rows(&["a.txt", "b.txt"]);
        let new = rows(&["a.txt", "b.txt", "c.txt"]);
        assert_eq!(row_edit(&old, &new), (2, 0, 1));

        let middle = rows(&["a.txt", "ab.txt", "b.txt"]);
        assert_eq!(row_edit(&old, &middle), (1, 0, 1));
    }

    #[test]
    fn a_deleted_entry_is_one_remove() {
        let old = rows(&["a.txt", "b.txt", "c.txt"]);
        let new = rows(&["a.txt", "c.txt"]);
        assert_eq!(row_edit(&old, &new), (1, 1, 0));
    }

    #[test]
    fn a_changed_entry_is_one_replace() {
        let old = rows(&["a.txt", "b.txt"]);
        let mut new = old.clone();
        new[1].size = Some(4_096);
        assert_eq!(row_edit(&old, &new), (1, 1, 1));
    }

    #[test]
    fn a_tail_shared_with_a_shorter_list_does_not_overlap_the_prefix() {
        let old = rows(&["a.txt", "b.txt"]);
        let new = rows(&["a.txt"]);
        assert_eq!(row_edit(&old, &new), (1, 1, 0));
    }

    fn stored(name: &str, kind: EntryKind, size: u64, modified: u64, hidden: bool) -> StoredRow {
        StoredRow {
            name: name.to_owned(),
            path: None,
            kind,
            size: (kind == EntryKind::File).then_some(size),
            modified_at: Some(modified),
            created_at: Some(modified.saturating_sub(1)),
            created_fallback: false,
            metadata_loaded: true,
            metadata_token: 0,
            hidden,
            read_only: false,
            executable: false,
            broken_link: false,
            attributes: 0,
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

    fn row_tag_ids(row: &StoredRow) -> Vec<&str> {
        row.tags.ids().iter().map(String::as_str).collect()
    }

    fn names(rows: &[StoredRow]) -> Vec<&str> {
        rows.iter().map(|row| row.name.as_str()).collect()
    }

    #[test]
    fn re_sort_remaps_persistent_indexes_without_a_reset() {
        use qtbridge::QmlObject as _;

        let model = DirectoryListModel::default_with_attached_qobject();
        {
            let mut state = model.borrow_mut();
            state.test_install_rows(
                vec![
                    stored("b.txt", EntryKind::File, 1, 1, false),
                    stored("a.txt", EntryKind::File, 1, 1, false),
                    stored("c.txt", EntryKind::File, 1, 1, false),
                ],
                ViewOrder::default(),
            );
        }
        let pointer = {
            let state = model.borrow();
            state.get_qobject_ptr() as usize
        };
        assert_ne!(pointer, 0, "the test model needs its Qt proxy attached");
        crate::model_layout::capture_persistent(pointer, 0);
        {
            let mut state = model.borrow_mut();
            state.test_resort_rows();
            assert_eq!(state.test_row_names(), ["a.txt", "b.txt", "c.txt"]);
        }
        assert_eq!(
            crate::model_layout::persistent_row(),
            1,
            "the persistent index for b.txt must follow its row through the layout change"
        );
    }

    #[test]
    fn sort_tree_keeps_expanded_children_under_their_parent() {
        let mut parent_a = stored("alpha", EntryKind::Directory, 0, 10, false);
        parent_a.tree_expanded = true;
        let mut child_b = stored("b.txt", EntryKind::File, 200, 10, false);
        child_b.tree_depth = 1;
        child_b.tree_parent_path = "K:/root/alpha".to_owned();
        child_b.path = Some("K:/root/alpha/b.txt".to_owned());
        let mut child_a = stored("a.txt", EntryKind::File, 50, 10, false);
        child_a.tree_depth = 1;
        child_a.tree_parent_path = "K:/root/alpha".to_owned();
        child_a.path = Some("K:/root/alpha/a.txt".to_owned());
        let root_z = stored("zeta.txt", EntryKind::File, 500, 10, false);

        let order = ViewOrder::default();
        let sorted = sort_tree_preserving_hierarchy(
            vec![root_z, child_b, parent_a, child_a],
            &order,
            "K:/root/",
        );
        assert_eq!(names(&sorted), vec!["alpha", "a.txt", "b.txt", "zeta.txt"]);
    }

    #[test]
    fn a_selection_summary_counts_files_and_skips_folders() {
        let rows = vec![
            stored("a.bin", EntryKind::File, 100, 1, false),
            stored("b.bin", EntryKind::File, 250, 2, false),
            stored("folder", EntryKind::Directory, 0, 3, false),
        ];
        assert_eq!(
            selected_size_text(&rows, &[0, 1, 2]),
            crate::format::size(350)
        );
        assert_eq!(selected_size_text(&rows, &[2]), "");
        assert_eq!(selected_size_text(&rows, &[]), "");
    }

    #[test]
    fn natural_order_puts_file2_before_file10_and_ignores_case() {
        let mut values = ["file10", "File2", "file1", "folder"];
        values.sort_by(|left, right| natural_cmp(left, right));
        assert_eq!(values, ["file1", "File2", "file10", "folder"]);
        assert_eq!(natural_cmp("File", "file"), Ordering::Equal);
        assert_eq!(natural_cmp("file01", "file1"), Ordering::Greater);
    }

    /// The comparator as it was before it was made allocation-free. Kept as the
    /// oracle: the fast one has to answer every pair the same way, including the
    /// leading-zero tie-break, the digit-run tie-break and the folding of
    /// characters whose lowercase is more than one character.
    fn natural_cmp_allocating(left: &str, right: &str) -> Ordering {
        let mut left_chars = left.chars().flat_map(char::to_lowercase).peekable();
        let mut right_chars = right.chars().flat_map(char::to_lowercase).peekable();

        loop {
            match (left_chars.next(), right_chars.next()) {
                (None, None) => return Ordering::Equal,
                (None, Some(_)) => return Ordering::Less,
                (Some(_), None) => return Ordering::Greater,
                (Some(left_char), Some(right_char)) => {
                    if left_char.is_ascii_digit() && right_char.is_ascii_digit() {
                        let left_run = allocating_digit_run(left_char, &mut left_chars);
                        let right_run = allocating_digit_run(right_char, &mut right_chars);
                        let left_trimmed = left_run.trim_start_matches('0');
                        let right_trimmed = right_run.trim_start_matches('0');
                        let numbers = left_trimmed
                            .len()
                            .cmp(&right_trimmed.len())
                            .then_with(|| left_trimmed.cmp(right_trimmed));
                        if numbers != Ordering::Equal {
                            return numbers;
                        }
                        let zeros = left_run.len().cmp(&right_run.len());
                        if zeros != Ordering::Equal {
                            return zeros;
                        }
                    } else {
                        let ordering = left_char.cmp(&right_char);
                        if ordering != Ordering::Equal {
                            return ordering;
                        }
                    }
                }
            }
        }
    }

    fn allocating_digit_run<I: Iterator<Item = char>>(
        first: char,
        chars: &mut std::iter::Peekable<I>,
    ) -> String {
        let mut run = String::new();
        run.push(first);
        while let Some(&next) = chars.peek() {
            if next.is_ascii_digit() {
                run.push(next);
                chars.next();
            } else {
                break;
            }
        }
        run
    }

    /// Names whose ordering the two comparators must agree on: separators, case,
    /// digit runs with and without leading zeros, and characters whose lowercase
    /// is not the same character (CJK keeps its code point, `İ` expands to two).
    fn oracle_names() -> Vec<&'static str> {
        let mut names = vec![
            "", " ", ".", "..", "...", "a", "A", "a b", "a-b", "a_b", "1", "01", "001", "0", "00",
            "9", "10", "010",
        ];
        names.extend([
            "file1", "file01", "file001", "file2", "file10", "File2", "FILE10",
        ]);
        names.extend(["file1.txt", "file01.txt", "file10.txt", "file2.txt"]);
        names.extend([
            "IMG_1.png",
            "IMG_01.png",
            "IMG_0001.png",
            "img_1.PNG",
            "IMG_2.png",
        ]);
        names.extend([
            "IMG_10.png",
            "a1b2c3",
            "a01b2c03",
            "a1b20c3",
            "x0y",
            "x00y",
            "x000y",
        ]);
        names.extend(["文档1.txt", "文档01.txt", "文档2.txt", "文档10.txt", "文档"]);
        names.extend(["éclair", "Éclair", "ÉCLAIR", "eclair"]);
        names.extend(["İstanbul", "istanbul", "Istanbul", "İ", "i"]);
        names.extend(["ẞ", "ß", "SS", "ss"]);
        names.extend(["🎉", "🎉1", "1🎉", "🎉01"]);
        names
    }

    #[test]
    fn the_folded_cursor_holds_every_lowercase_expansion() {
        let mut widest = 0;
        for code in 0..=0x10FFFFu32 {
            let Some(character) = char::from_u32(code) else {
                continue;
            };
            widest = widest.max(character.to_lowercase().count());
        }
        assert!(
            widest <= FOLDED_PENDING,
            "a lowercase expansion needs {widest} chars, FOLDED_PENDING is {FOLDED_PENDING}"
        );
    }

    #[test]
    fn natural_order_agrees_with_the_allocating_comparator() {
        let names = oracle_names();
        for left in &names {
            for right in &names {
                assert_eq!(
                    natural_cmp(left, right),
                    natural_cmp_allocating(left, right),
                    "comparator disagreed on {left:?} vs {right:?}"
                );
            }
        }

        // The same corpus, sorted both ways: a stable sort over agreeing
        // comparators must produce the same sequence.
        let mut fast = names.clone();
        fast.sort_by(|left, right| natural_cmp(left, right));
        let mut slow = names.clone();
        slow.sort_by(|left, right| natural_cmp_allocating(left, right));
        assert_eq!(fast, slow);
    }

    /// Names drawn from an alphabet that mixes digits, separators, CJK,
    /// accented, multi-character-folding and supplementary-plane characters,
    /// so the generated sort exercises the digit cursor and the fold buffer.
    fn generated_names(count: usize) -> Vec<String> {
        let alphabet: Vec<char> = "abAB01_ -.文档Ääéßİẞ🎉".chars().collect();
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        (0..count)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                let len = (state % 7 + 1) as usize;
                let mut name = String::new();
                for _ in 0..len {
                    state = state
                        .wrapping_mul(6_364_136_223_846_793_005)
                        .wrapping_add(1_442_695_040_888_963_407);
                    name.push(alphabet[(state >> 33) as usize % alphabet.len()]);
                }
                name
            })
            .collect()
    }

    #[test]
    fn natural_order_agrees_with_the_allocating_comparator_on_generated_names() {
        let names = generated_names(4_000);
        for left in &names[..200] {
            for right in &names[..200] {
                assert_eq!(
                    natural_cmp(left, right),
                    natural_cmp_allocating(left, right),
                    "comparator disagreed on {left:?} vs {right:?}"
                );
            }
        }

        let mut fast = names.clone();
        fast.sort_by(|left, right| natural_cmp(left, right));
        let mut slow = names.clone();
        slow.sort_by(|left, right| natural_cmp_allocating(left, right));
        assert_eq!(fast, slow);
    }

    #[test]
    fn the_completion_permutation_matches_the_stable_sort() {
        let mut names = generated_names(2_000);
        // Case-only ties are where a stable sort and an index permutation can
        // disagree; the tie breaker has to keep arrival order.
        names.extend([
            "README".to_owned(),
            "readme".to_owned(),
            "ReadMe".to_owned(),
        ]);
        let entries: Vec<StoredRow> = names
            .iter()
            .map(|name| StoredRow::from_entry(&entry(&format!("K:/dae/{name}")), "K:/dae/"))
            .collect();
        let order = ViewOrder::default();

        let mut sorted = entries.clone();
        sort_rows(&mut sorted, &order);

        let snapshot = sort_snapshot(&entries);
        let perm = sort_permutation(&snapshot, &order);
        assert!(is_permutation(&perm, entries.len()));
        let applied = apply_permutation(entries, &perm).expect("a permutation");

        assert_eq!(
            applied
                .iter()
                .map(|row| row.name.clone())
                .collect::<Vec<_>>(),
            sorted
                .iter()
                .map(|row| row.name.clone())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_permutation_that_does_not_cover_every_row_is_rejected() {
        let rows = rows(&["a", "b", "c"]);
        assert!(apply_permutation(rows.clone(), &[0, 1]).is_none());
        assert!(apply_permutation(rows.clone(), &[0, 0, 2]).is_none());
        assert!(apply_permutation(rows, &[0, 1, 3]).is_none());
    }

    #[test]
    fn a_superseded_sort_reply_is_dropped() {
        let order = ViewOrder::default();
        let ticket = SortTicket {
            generation: 7,
            rows: 3,
            order,
            request: 4,
        };
        let perm = [2, 0, 1];
        assert!(worker_sort_is_current(false, 7, 3, order, 4, ticket, &perm));
        // A newer click bumps the request while generation and rows stay put.
        assert!(!worker_sort_is_current(
            false, 7, 3, order, 5, ticket, &perm
        ));
        assert!(!worker_sort_is_current(
            false, 8, 3, order, 4, ticket, &perm
        ));
        assert!(!worker_sort_is_current(
            false, 7, 2, order, 4, ticket, &perm
        ));
        let another = ViewOrder {
            key: SortKey::Size,
            ..order
        };
        assert!(!worker_sort_is_current(
            false, 7, 3, another, 4, ticket, &perm
        ));
        assert!(!worker_sort_is_current(true, 7, 3, order, 4, ticket, &perm));
        assert!(!worker_sort_is_current(
            false,
            7,
            3,
            order,
            4,
            ticket,
            &[0, 0, 2]
        ));
    }

    /// Where the model's completion re-sort spends its time, on a corpus shaped
    /// like a large folder's names. Ignored by default; run it with
    /// `--release` so the numbers are comparable to
    /// `docs/decisions/listing-shell-costs.md` §2.2:
    ///
    /// ```text
    /// cargo test -p dae-qt --lib --release -- --ignored --nocapture reports_where_the_completion_sort_spends_its_time
    /// ```
    #[test]
    #[ignore = "prints the completion sort's cost; run with --release --ignored --nocapture"]
    fn reports_where_the_completion_sort_spends_its_time() {
        for count in [35_803usize, 120_000] {
            let names: Vec<String> = (0..count)
                .map(|index| format!("IMG_{}{}.png", index % 997, index))
                .collect();
            let mut folding = 0.0;
            let mut allocating = 0.0;
            for _ in 0..5 {
                let mut fast = names.clone();
                let start = std::time::Instant::now();
                fast.sort_by(|left, right| natural_cmp(left, right));
                folding += start.elapsed().as_secs_f64() * 1000.0;

                let mut slow = names.clone();
                let start = std::time::Instant::now();
                slow.sort_by(|left, right| natural_cmp_allocating(left, right));
                allocating += start.elapsed().as_secs_f64() * 1000.0;
                assert_eq!(fast, slow, "the two orders must agree");
            }
            println!(
                "{count:>7} names: allocating {:>7.1} ms, folded {:>7.1} ms",
                allocating / 5.0,
                folding / 5.0
            );
        }
    }

    /// Where the in-memory name filter spends its time over a large listing.
    /// Ignored by default; the documented 120,000-row listing is the "huge"
    /// fixture shape (ASCII `Bundle-…` names, no `asset-` hits). Run with:
    ///
    /// ```text
    /// cargo test -p dae-qt --lib --release -- --ignored --nocapture \
    ///   reports_the_cost_of_filtering_rows_by_name
    /// ```
    #[test]
    #[ignore = "prints the name filter cost; run with --release --ignored --nocapture"]
    fn reports_the_cost_of_filtering_rows_by_name() {
        let count = 120_000usize;
        let raw: Vec<StoredRow> = (0..count)
            .map(|index| {
                stored(
                    &format!("Bundle-{index:05}.txt"),
                    EntryKind::File,
                    1024,
                    1_794_000_000_000,
                    false,
                )
            })
            .collect();
        let order = ViewOrder::default();
        let decorate = FilterDecorate::default();
        for needle in ["asset-", "bundle-", "bd"] {
            let filter = RowFilter {
                name: Some(needle.to_owned()),
                ..RowFilter::default()
            };
            let mut times = Vec::with_capacity(5);
            let mut kept = 0usize;
            for _ in 0..5 {
                let started = std::time::Instant::now();
                kept = filter_rows_for_listing(&raw, &filter, order, &decorate, true).len();
                times.push(started.elapsed().as_secs_f64() * 1000.0);
            }
            times.sort_by(|left, right| left.total_cmp(right));
            println!(
                "name filter {needle:?}: {kept} kept, median {:.2} ms, max {:.2} ms",
                times[times.len() / 2],
                times[times.len() - 1]
            );
        }
    }

    /// Prints what one screen of delegate creation pays the model's role
    /// formatting, and what a full 120k-row model would pay if the same work
    /// were done eagerly. Run with:
    ///
    /// ```text
    /// cargo test -p dae-qt --lib --release -- --ignored --nocapture \
    ///   reports_the_cost_of_role_formatting
    /// ```
    #[test]
    #[ignore = "prints the role formatting cost; run with --release --ignored --nocapture"]
    fn reports_the_cost_of_role_formatting() {
        let count = 120_000usize;
        let rows: Vec<StoredRow> = (0..count)
            .map(|index| {
                let mut row = StoredRow::from_entry(
                    &entry(&format!("IMG_{}{}.png", index % 997, index)),
                    "K:/bench/",
                );
                row.size = Some(index as u64);
                row.modified_at = Some(1_794_000_000_000);
                row
            })
            .collect();
        let base = "K:/bench/";

        let start = std::time::Instant::now();
        let mut sink = 0usize;
        for row in &rows {
            // The five allocating roles a details-view delegate reads.
            std::hint::black_box(crate::format::size(row.size.unwrap_or(0)));
            std::hint::black_box(crate::format::timestamp(row.modified_at.unwrap_or(0)));
            std::hint::black_box(crate::format::timestamp(row.modified_at.unwrap_or(0)));
            let path = row.full_path(base);
            let version = icon_version(row);
            std::hint::black_box(crate::icons::source_for(
                &path,
                row.kind == EntryKind::Directory,
                &version,
            ));
            sink += path.len();
        }
        let elapsed = start.elapsed().as_secs_f64() * 1000.0;
        println!(
            "{count} rows x 5 allocating roles: {elapsed:.1} ms total ({:.3} us/row); sink {sink}",
            elapsed / count as f64
        );

        // One screen: what a delegate build actually costs the model side.
        let start = std::time::Instant::now();
        for row in rows.iter().take(165) {
            for _ in 0..13 {
                std::hint::black_box(crate::format::size(row.size.unwrap_or(0)));
                std::hint::black_box(crate::format::timestamp(row.modified_at.unwrap_or(0)));
                std::hint::black_box(row.full_path(base));
            }
        }
        println!(
            "165-row screen, 13 reads each: {:.3} ms",
            start.elapsed().as_secs_f64() * 1000.0
        );
    }

    #[test]
    fn a_path_lookup_compares_borrowed_spellings() {
        let under_base = rows(&["a.txt", "b.txt"]);
        assert_eq!(
            row_for_path(&under_base, "K:/dae/", "K:/dae/b.txt"),
            Some(1)
        );
        assert_eq!(
            row_for_path(&under_base, "K:/dae/", "K:/dae/a.txt"),
            Some(0)
        );
        assert_eq!(row_for_path(&under_base, "K:/dae/", "K:/dae/c.txt"), None);
        assert_eq!(row_for_path(&under_base, "K:/dae/", "K:/dae/b.txt "), None);

        let outside = vec![StoredRow::from_entry(
            &entry("K:/elsewhere/file.txt"),
            "K:/dae/",
        )];
        assert_eq!(
            row_for_path(&outside, "K:/dae/", "K:/elsewhere/file.txt"),
            Some(0)
        );
        assert_eq!(row_for_path(&outside, "K:/dae/", "K:/dae/file.txt"), None);
    }

    #[test]
    fn a_patch_replaces_a_changed_row_and_inserts_a_new_one() {
        let base = "K:/dae/";
        let rows = rows(&["a.txt", "b.txt", "c.txt"]);
        let mut changed = entry("K:/dae/b.txt");
        changed.size = Some(4_096);
        let names = [
            "a.txt".to_owned(),
            "b.txt".to_owned(),
            "gone.txt".to_owned(),
            "d.txt".to_owned(),
        ];
        let entries = [
            Some(entry("K:/dae/a.txt")),
            Some(changed),
            None,
            Some(entry("K:/dae/d.txt")),
        ];

        let patch = plan_patch(&rows, base, &names, &entries).expect("the patch applies in place");
        assert!(patch.removals.is_empty(), "an unknown name is not a row");
        assert_eq!(patch.replacements.len(), 1);
        assert_eq!(patch.replacements[0].0, 1);
        assert_eq!(patch.replacements[0].1.size, Some(4_096));
        assert_eq!(patch.insertions.len(), 1);
        assert_eq!(patch.insertions[0].name, "d.txt");
    }

    #[test]
    fn a_patch_removes_a_row_whose_child_is_gone() {
        let rows = rows(&["a.txt", "b.txt"]);
        let patch = plan_patch(&rows, "K:/dae/", &["b.txt".to_owned()], &[None])
            .expect("the patch applies in place");
        assert_eq!(patch.removals, vec![1]);
        assert!(patch.replacements.is_empty());
        assert!(patch.insertions.is_empty());
    }

    #[test]
    fn applying_a_patch_to_the_raw_cache_keeps_name_order() {
        let base = "K:/dae/";
        let mut rows = rows(&["b.txt", "c.txt"]);
        let mut changed = entry("K:/dae/c.txt");
        changed.size = Some(4_096);
        let names = [
            "b.txt".to_owned(),
            "c.txt".to_owned(),
            "a.txt".to_owned(),
            "d.txt".to_owned(),
        ];
        let entries = [
            None,
            Some(changed),
            Some(entry("K:/dae/a.txt")),
            Some(entry("K:/dae/d.txt")),
        ];
        let patch = plan_patch(&rows, base, &names, &entries).expect("the patch applies in place");
        apply_patch_to_rows(&mut rows, patch, &ViewOrder::default());

        let names: Vec<&str> = rows.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(names, vec!["a.txt", "c.txt", "d.txt"]);
        let c = rows.iter().find(|row| row.name == "c.txt").unwrap();
        assert_eq!(c.size, Some(4_096));
    }

    /// Prices the watcher path while a filter is active: resolving one metadata
    /// change, one removal and one new child against a 120k raw cache, applying
    /// the patch in name order, then filtering the patched cache with the same
    /// name predicate as the filter benchmark. Run with:
    ///
    /// ```text
    /// cargo test -p dae-qt --lib --release -- --ignored --nocapture \
    ///   reports_the_cost_of_patching_the_filtered_cache
    /// ```
    #[test]
    #[ignore = "prints the filtered cache patch cost; run with --release --ignored --nocapture"]
    fn reports_the_cost_of_patching_the_filtered_cache() {
        let count = 120_000usize;
        let base = "K:/dae/";
        let raw: Vec<StoredRow> = (0..count)
            .map(|index| {
                stored(
                    &format!("Bundle-{index:05}.txt"),
                    EntryKind::File,
                    1024,
                    1_794_000_000_000,
                    false,
                )
            })
            .collect();
        let names = [
            "Bundle-00001.txt".to_owned(),
            "Bundle-00002.txt".to_owned(),
            "Bundle-00017a.txt".to_owned(),
        ];
        let mut changed = entry("K:/dae/Bundle-00001.txt");
        changed.size = Some(4_096);
        let entries = [
            Some(changed),
            None,
            Some(entry("K:/dae/Bundle-00017a.txt")),
        ];
        let order = ViewOrder::default();
        let decorate = FilterDecorate::default();
        let filter = RowFilter {
            name: Some("asset-".to_owned()),
            ..RowFilter::default()
        };
        let mut plan_times = Vec::with_capacity(7);
        let mut apply_times = Vec::with_capacity(7);
        let mut filter_times = Vec::with_capacity(7);
        let mut kept = 0usize;
        for _ in 0..7 {
            let mut work = raw.clone();
            let started = std::time::Instant::now();
            let patch = plan_patch(&work, base, &names, &entries).expect("the patch applies");
            plan_times.push(started.elapsed().as_secs_f64() * 1000.0);
            let started = std::time::Instant::now();
            apply_patch_to_rows(&mut work, patch, &order);
            apply_times.push(started.elapsed().as_secs_f64() * 1000.0);
            let started = std::time::Instant::now();
            kept = filter_rows_for_listing(&work, &filter, order, &decorate, true).len();
            filter_times.push(started.elapsed().as_secs_f64() * 1000.0);
        }
        let median = |times: &mut Vec<f64>| {
            times.sort_by(|left, right| left.total_cmp(right));
            times[times.len() / 2]
        };
        println!(
            "filtered cache patch (120k raw, {} kept): plan {:.3} ms, apply {:.3} ms, filter {:.3} ms",
            kept,
            median(&mut plan_times),
            median(&mut apply_times),
            median(&mut filter_times)
        );
    }

    #[test]
    fn a_child_that_changed_kind_needs_a_read() {
        let rows = rows(&["a.txt"]);
        let mut directory = entry("K:/dae/a.txt");
        directory.kind = EntryKind::Directory;
        let names = ["a.txt".to_owned()];
        assert!(plan_patch(&rows, "K:/dae/", &names, &[Some(directory)]).is_none());
    }

    #[test]
    fn a_spelling_that_differs_only_by_case_needs_a_read() {
        let rows = rows(&["readme.md"]);
        let names = ["README.md".to_owned()];
        let entries = [Some(entry("K:/dae/README.md"))];
        assert!(plan_patch(&rows, "K:/dae/", &names, &entries).is_none());
    }

    #[test]
    fn a_patch_resolves_names_given_out_of_row_order() {
        let rows = rows(&["a.txt", "b.txt", "c.txt", "d.txt"]);
        let names = [
            "d.txt".to_owned(),
            "b.txt".to_owned(),
            "a.txt".to_owned(),
        ];
        let entries = [None, Some(entry("K:/dae/b.txt")), None];
        let patch = plan_patch(&rows, "K:/dae/", &names, &entries).expect("the patch applies");
        let mut removals = patch.removals.clone();
        removals.sort_unstable();
        assert_eq!(removals, vec![0, 3]);
        assert!(patch.replacements.is_empty(), "an unchanged row is not replaced");
        assert!(patch.insertions.is_empty());
    }

    #[test]
    fn a_batch_with_new_children_checks_case_folded_names_once() {
        let rows = rows(&["a.txt", "readme.md"]);
        let names = [
            "new-1.txt".to_owned(),
            "README.md".to_owned(),
            "new-2.txt".to_owned(),
        ];
        let entries = [
            Some(entry("K:/dae/new-1.txt")),
            Some(entry("K:/dae/README.md")),
            Some(entry("K:/dae/new-2.txt")),
        ];
        assert!(
            plan_patch(&rows, "K:/dae/", &names, &entries).is_none(),
            "a spelling that differs only by case still needs a re-read"
        );

        let names = ["new-1.txt".to_owned(), "new-2.txt".to_owned()];
        let entries = [
            Some(entry("K:/dae/new-1.txt")),
            Some(entry("K:/dae/new-2.txt")),
        ];
        let patch = plan_patch(&rows, "K:/dae/", &names, &entries)
            .expect("genuinely new children patch in place");
        assert_eq!(patch.insertions.len(), 2);
    }

    #[test]
    fn a_case_folded_duplicate_still_matches_non_ascii_names() {
        let rows = rows(&["i\u{307}.txt"]);
        let names = ["\u{130}.txt".to_owned()];
        let entries = [Some(entry("K:/dae/\u{130}.txt"))];
        assert!(
            plan_patch(&rows, "K:/dae/", &names, &entries).is_none(),
            "İ folds to i + U+0307 and must still be treated as the existing row"
        );
    }

    #[test]
    fn a_full_tag_load_asks_once_per_spelling() {
        let mut rows = rows(&["a.txt", "b.txt"]);
        // Two rows that spell the same outside path ask for it once.
        rows.push(StoredRow::from_entry(&entry("K:/elsewhere/x.txt"), "K:/dae/"));
        rows.push(StoredRow::from_entry(&entry("K:/elsewhere/x.txt"), "K:/dae/"));
        assert_eq!(
            tag_load_paths(&rows, "K:/dae/"),
            vec![
                "K:/dae/a.txt".to_owned(),
                "K:/dae/b.txt".to_owned(),
                "K:/elsewhere/x.txt".to_owned(),
            ]
        );
    }

    #[test]
    fn replacements_keep_their_index_past_the_removals_before_them() {
        let removals = [1usize, 4, 9];
        assert_eq!(index_after_removals(0, &removals), 0);
        assert_eq!(index_after_removals(2, &removals), 1);
        assert_eq!(index_after_removals(5, &removals), 3);
        assert_eq!(index_after_removals(10, &removals), 7);
    }

    #[test]
    fn type_ahead_finds_the_first_prefix_from_the_cursor_and_wraps() {
        let rows = rows(&["apple.txt", "banana.txt", "berry.txt", "cherry.txt"]);
        assert_eq!(find_name_prefix(&rows, 0, "b"), Some(1));
        assert_eq!(find_name_prefix(&rows, 1, "b"), Some(1));
        assert_eq!(find_name_prefix(&rows, 2, "b"), Some(2));
        assert_eq!(
            find_name_prefix(&rows, 3, "b"),
            Some(1),
            "a start past the last match wraps once"
        );
        assert_eq!(find_name_prefix(&rows, 0, "be"), Some(2));
        assert_eq!(find_name_prefix(&rows, 0, "zzz"), None);
        assert_eq!(find_name_prefix(&[], 0, "a"), None);
    }

    #[test]
    fn a_prefix_match_ignores_case_and_folds_like_the_comparator() {
        let rows = rows(&["İstanbul.txt", "École.txt"]);
        assert_eq!(find_name_prefix(&rows, 0, "i"), Some(0));
        assert_eq!(
            find_name_prefix(&rows, 0, "istan"),
            None,
            "the folded name is i + U+0307 + stan, exactly like JS toLowerCase"
        );
        assert_eq!(find_name_prefix(&rows, 0, "i\u{307}stan"), Some(0));
        assert_eq!(find_name_prefix(&rows, 0, "école"), Some(1));
        assert!(
            !folded_starts_with("École", "ECOLE"),
            "the caller folds the needle; an unfolded one must not match"
        );
    }

    #[test]
    fn folders_lead_in_both_directions() {
        let mut rows = vec![
            stored("b.txt", EntryKind::File, 10, 1, false),
            stored("a", EntryKind::Directory, 0, 9, false),
            stored("c.txt", EntryKind::File, 20, 2, false),
        ];
        let ascending = ViewOrder::default();
        sort_rows(&mut rows, &ascending);
        assert_eq!(names(&rows), ["a", "b.txt", "c.txt"]);

        let descending = ViewOrder {
            order: SortOrder::Desc,
            ..ascending
        };
        sort_rows(&mut rows, &descending);
        assert_eq!(
            names(&rows),
            ["a", "c.txt", "b.txt"],
            "a folder stays ahead even when the key is reversed"
        );
    }

    #[test]
    fn files_first_is_the_mirror_of_folders_first() {
        let mut rows = vec![
            stored("a", EntryKind::Directory, 0, 1, false),
            stored("b.txt", EntryKind::File, 1, 2, false),
        ];
        sort_rows(
            &mut rows,
            &ViewOrder {
                folders: FolderOrder::FilesFirst,
                ..ViewOrder::default()
            },
        );
        assert_eq!(names(&rows), ["b.txt", "a"]);

        sort_rows(
            &mut rows,
            &ViewOrder {
                folders: FolderOrder::Mixed,
                ..ViewOrder::default()
            },
        );
        assert_eq!(names(&rows), ["a", "b.txt"], "mixed keeps the name order");
    }

    #[test]
    fn created_time_is_its_own_sort_key() {
        let mut rows = vec![
            stored("old.txt", EntryKind::File, 1, 1, false),
            stored("new.txt", EntryKind::File, 1, 1, false),
        ];
        // `stored` derives the birth time from the modification time, so give
        // the second row a newer one explicitly.
        rows[1].created_at = Some(9_000);
        sort_rows(
            &mut rows,
            &ViewOrder {
                key: SortKey::Created,
                order: SortOrder::Desc,
                ..ViewOrder::default()
            },
        );
        assert_eq!(names(&rows), ["new.txt", "old.txt"]);
    }

    #[test]
    fn tag_sort_reads_the_precomputed_key_and_puts_untagged_last() {
        use dae_core::fs::tags::TagDefinition;
        let definitions = vec![TagDefinition {
            id: "work".into(),
            name: "Work".into(),
            color: "#111111".into(),
        }];
        let mut tagged = stored("b.txt", EntryKind::File, 1, 1, false);
        tagged.tags = TagAssignment::new(vec!["work".to_owned()], &definitions);
        let untagged = stored("a.txt", EntryKind::File, 1, 1, false);
        let mut rows = vec![untagged, tagged];

        sort_rows(
            &mut rows,
            &ViewOrder {
                key: SortKey::Tag,
                order: SortOrder::Desc,
                ..ViewOrder::default()
            },
        );
        assert_eq!(names(&rows), ["b.txt", "a.txt"]);

        sort_rows(
            &mut rows,
            &ViewOrder {
                key: SortKey::Tag,
                order: SortOrder::Asc,
                ..ViewOrder::default()
            },
        );
        assert_eq!(names(&rows), ["b.txt", "a.txt"], "untagged stays last");
    }

    #[test]
    fn name_grouping_uses_the_first_letter_and_puts_non_letters_under_hash() {
        let mut rows = vec![
            stored("beta.txt", EntryKind::File, 1, 1, false),
            stored("alpha.txt", EntryKind::File, 1, 1, false),
            stored("1.txt", EntryKind::File, 1, 1, false),
        ];
        assign_groups(
            &mut rows,
            Grouping {
                key: GroupKey::Name,
                date: GroupDate::Month,
            },
        );
        assert_eq!(rows[0].group_label, "B");
        assert_eq!(rows[1].group_label, "A");
        assert_eq!(rows[2].group_label, "#");

        sort_rows(
            &mut rows,
            &ViewOrder {
                grouping: Grouping {
                    key: GroupKey::Name,
                    date: GroupDate::Month,
                },
                ..ViewOrder::default()
            },
        );
        assert_eq!(
            names(&rows),
            ["1.txt", "alpha.txt", "beta.txt"],
            "the hash bucket leads because it sorts before letters"
        );
    }

    #[test]
    fn date_groups_rank_chronologically_whatever_the_label_locale() {
        let mut older = stored("old.txt", EntryKind::File, 1, 1_000, false);
        older.created_at = Some(1_000);
        let mut newer = stored("new.txt", EntryKind::File, 1, 9_000_000_000_000, false);
        newer.created_at = Some(9_000_000_000_000);
        let mut rows = vec![older, newer];
        assign_groups(
            &mut rows,
            Grouping {
                key: GroupKey::Created,
                date: GroupDate::Year,
            },
        );
        assert!(rows[0].group_rank < rows[1].group_rank);
        assert!(!rows[0].group_label.is_empty());
        assert_ne!(rows[0].group_label, rows[1].group_label);
    }

    #[test]
    fn tag_assignment_shares_ids_and_recomputes_sort_on_definition_change() {
        use dae_core::fs::tags::TagDefinition;
        let first = vec![
            TagDefinition {
                id: "work".into(),
                name: "Work".into(),
                color: "#111111".into(),
            },
            TagDefinition {
                id: "home".into(),
                name: "Home".into(),
                color: "#222222".into(),
            },
        ];
        let tags = TagAssignment::new(vec!["home".to_owned(), "work".to_owned()], &first);
        assert_eq!(tags.sort(), "Work, Home");
        assert_eq!(tags.ids(), ["home".to_owned(), "work".to_owned()]);

        let renamed = vec![
            TagDefinition {
                id: "work".into(),
                name: "Job".into(),
                color: "#111111".into(),
            },
            TagDefinition {
                id: "home".into(),
                name: "Home".into(),
                color: "#222222".into(),
            },
        ];
        let updated = tags.with_definitions(&renamed);
        assert_eq!(updated.sort(), "Job, Home");
        assert_eq!(updated.ids(), tags.ids());
        assert!(Arc::ptr_eq(
            tags.ids.as_ref().unwrap(),
            updated.ids.as_ref().unwrap()
        ));

        assert_eq!(TagAssignment::new(Vec::new(), &first), TagAssignment::default());
    }

    #[test]
    fn tag_groups_order_by_definition_and_untagged_last() {
        use dae_core::fs::tags::TagDefinition;
        let definitions = vec![
            TagDefinition {
                id: "work".into(),
                name: "Work".into(),
                color: "#111111".into(),
            },
            TagDefinition {
                id: "home".into(),
                name: "Home".into(),
                color: "#222222".into(),
            },
        ];
        let mut tagged = stored("a.txt", EntryKind::File, 1, 1, false);
        tagged.tags = TagAssignment::new(
            vec!["home".to_owned(), "work".to_owned()],
            &definitions,
        );
        let untagged = stored("b.txt", EntryKind::File, 1, 1, false);
        let grouping = Grouping {
            key: GroupKey::Tag,
            date: GroupDate::Month,
        };

        let (tagged_rank, tagged_label) = group_of(&tagged, grouping, &definitions);
        let (untagged_rank, untagged_label) = group_of(&untagged, grouping, &definitions);
        assert_eq!(tagged_label, "Work, Home", "definition order, not id order");
        assert!(tagged_rank < untagged_rank, "untagged sorts last");
        assert_eq!(untagged_label, "");
    }

    #[test]
    fn decorate_tags_matches_by_name_and_by_stored_path() {
        use dae_core::fs::tags::TagDefinition;
        let definitions = vec![TagDefinition {
            id: "work".into(),
            name: "Work".into(),
            color: "#111111".into(),
        }];
        let relative = stored("a.txt", EntryKind::File, 1, 1, false);
        let mut outside = stored("b.txt", EntryKind::File, 1, 1, false);
        outside.path = Some("D:/other/b.txt".to_owned());
        let untagged = stored("c.txt", EntryKind::File, 1, 1, false);
        let mut rows = vec![relative, outside, untagged];
        let cache = HashMap::from([
            (
                "C:/dir/a.txt".to_owned(),
                TagAssignment::new(vec!["work".to_owned()], &definitions),
            ),
            (
                "D:/other/b.txt".to_owned(),
                TagAssignment::new(vec!["work".to_owned()], &definitions),
            ),
        ]);

        decorate_tags(&mut rows, &cache, "C:/dir/");

        assert_eq!(row_tag_ids(&rows[0]), ["work"], "rows under the base match by name");
        assert_eq!(rows[0].tags.sort(), "Work");
        assert_eq!(row_tag_ids(&rows[1]), ["work"], "rows with a path match on it");
        assert!(rows[2].tags.is_empty());
    }

    #[test]
    fn decorate_tags_does_not_match_a_sibling_prefix_or_a_subdirectory() {
        use dae_core::fs::tags::TagDefinition;
        let definitions = vec![TagDefinition {
            id: "work".into(),
            name: "Work".into(),
            color: "#111111".into(),
        }];
        let mut rows = vec![stored("a.txt", EntryKind::File, 1, 1, false)];
        let cache = HashMap::from([
            (
                "C:/dir2/a.txt".to_owned(),
                TagAssignment::new(vec!["work".to_owned()], &definitions),
            ),
            (
                "C:/dir/sub/a.txt".to_owned(),
                TagAssignment::new(vec!["work".to_owned()], &definitions),
            ),
        ]);

        decorate_tags(&mut rows, &cache, "C:/dir/");

        assert!(rows[0].tags.is_empty());
    }

    #[test]
    fn folders_interleave_when_the_preference_is_off() {
        let mut rows = vec![
            stored("b.txt", EntryKind::File, 10, 1, false),
            stored("a", EntryKind::Directory, 0, 9, false),
        ];
        let order = ViewOrder {
            folders: FolderOrder::Mixed,
            ..ViewOrder::default()
        };
        sort_rows(&mut rows, &order);
        assert_eq!(names(&rows), ["a", "b.txt"]);
    }

    #[test]
    fn size_and_timestamp_orders_are_directional_and_name_broken() {
        let mut rows = vec![
            stored("small.txt", EntryKind::File, 10, 30, false),
            stored("large.txt", EntryKind::File, 30, 10, false),
            stored("middle.txt", EntryKind::File, 20, 20, false),
        ];
        let by_size = ViewOrder {
            key: SortKey::Size,
            order: SortOrder::Desc,
            ..ViewOrder::default()
        };
        sort_rows(&mut rows, &by_size);
        assert_eq!(names(&rows), ["large.txt", "middle.txt", "small.txt"]);

        let by_modified = ViewOrder {
            key: SortKey::Modified,
            ..by_size
        };
        sort_rows(&mut rows, &by_modified);
        assert_eq!(names(&rows), ["small.txt", "middle.txt", "large.txt"]);
    }

    #[test]
    fn type_order_groups_categories_and_orders_by_extension() {
        let mut rows = vec![
            stored("main.rs", EntryKind::File, 1, 1, false),
            stored("photo.png", EntryKind::File, 1, 1, false),
            stored("archive.zip", EntryKind::File, 1, 1, false),
            stored("notes.txt", EntryKind::File, 1, 1, false),
        ];
        let order = ViewOrder {
            key: SortKey::Type,
            ..ViewOrder::default()
        };
        sort_rows(&mut rows, &order);
        assert_eq!(
            names(&rows),
            ["photo.png", "notes.txt", "main.rs", "archive.zip"]
        );
    }

    #[test]
    fn hidden_kind_modified_and_size_filters_are_applied() {
        let now = 1_800_000_000_000u64;
        let rows = vec![
            stored("hidden.txt", EntryKind::File, 10, now, true),
            stored("photo.png", EntryKind::File, 2 * 1024 * 1024, now, false),
            stored("folder", EntryKind::Directory, 0, now, false),
            stored("old.txt", EntryKind::File, 10, now - 40 * 86_400_000, false),
            stored("huge.iso", EntryKind::File, 200 * 1024 * 1024, now, false),
        ];

        let without_hidden = RowFilter {
            show_hidden: false,
            ..RowFilter::default()
        };
        let kept: Vec<&str> = rows
            .iter()
            .filter(|row| without_hidden.keeps(row, 0))
            .map(|row| row.name.as_str())
            .collect();
        assert_eq!(kept, ["photo.png", "folder", "old.txt", "huge.iso"]);

        let folders = RowFilter {
            kind: KindFilter::Folders,
            ..RowFilter::default()
        };
        assert_eq!(
            names(
                &rows
                    .iter()
                    .filter(|row| folders.keeps(row, 0))
                    .cloned()
                    .collect::<Vec<_>>()
            ),
            ["folder"]
        );

        let images = RowFilter {
            kind: KindFilter::Images,
            ..RowFilter::default()
        };
        assert_eq!(
            names(
                &rows
                    .iter()
                    .filter(|row| images.keeps(row, 0))
                    .cloned()
                    .collect::<Vec<_>>()
            ),
            ["photo.png"]
        );

        let small = RowFilter {
            size: SizeFilter::Small,
            ..RowFilter::default()
        };
        let kept: Vec<&str> = rows
            .iter()
            .filter(|row| small.keeps(row, 0))
            .map(|row| row.name.as_str())
            .collect();
        assert_eq!(
            kept,
            ["hidden.txt", "folder", "old.txt"],
            "a directory is not sized out of the listing"
        );

        let this_month = RowFilter {
            modified: ModifiedFilter::Month,
            ..RowFilter::default()
        };
        let kept: Vec<&str> = rows
            .iter()
            .filter(|row| this_month.keeps(row, now - 30 * 86_400_000))
            .map(|row| row.name.as_str())
            .collect();
        assert_eq!(kept, ["hidden.txt", "photo.png", "folder", "huge.iso"]);
    }

    #[test]
    fn only_entry_chips_make_a_listing_narrowed() {
        assert!(!RowFilter::default().narrows_entries());
        assert!(
            !RowFilter {
                show_hidden: false,
                ..RowFilter::default()
            }
            .narrows_entries(),
            "hiding dotfiles is the default, not a narrow filter"
        );
        assert!(
            RowFilter {
                kind: KindFilter::Folders,
                ..RowFilter::default()
            }
            .narrows_entries()
        );
        assert!(
            RowFilter {
                modified: ModifiedFilter::Today,
                ..RowFilter::default()
            }
            .narrows_entries()
        );
        assert!(
            RowFilter {
                size: SizeFilter::Small,
                ..RowFilter::default()
            }
            .narrows_entries()
        );
        assert!(
            RowFilter {
                name: Some("report".to_owned()),
                ..RowFilter::default()
            }
            .narrows_entries()
        );
    }

    #[test]
    fn a_name_filter_matches_ignoring_ascii_case() {
        let rows = vec![
            stored("Report Q3.docx", EntryKind::File, 10, 1, false),
            stored("photo.png", EntryKind::File, 10, 1, false),
            stored("report.csv", EntryKind::File, 10, 1, false),
        ];

        let filter = RowFilter {
            name: Some("report".to_owned()),
            ..RowFilter::default()
        };
        assert_eq!(
            names(
                &rows
                    .iter()
                    .filter(|row| filter.keeps(row, 0))
                    .cloned()
                    .collect::<Vec<_>>()
            ),
            ["Report Q3.docx", "report.csv"]
        );

        // An empty needle matches every name, which is why `set_filters`
        // folds it to `None` on the way in.
        let empty = RowFilter {
            name: Some(String::new()),
            ..RowFilter::default()
        };
        assert_eq!(
            rows.iter().filter(|row| empty.keeps(row, 0)).count(),
            rows.len()
        );

        // The needle arrives folded (set_filters does it); É matches as-is
        // because folding is ASCII-only, like Windows name matching.
        assert!(ascii_fold_contains("RÉSUMÉ.txt", "sumÉ"));
        assert!(ascii_fold_contains("计划报告.docx", "报告"));
        assert!(ascii_fold_contains("README", "readme"));
        assert!(!ascii_fold_contains("README", "amd"));
        assert!(ascii_fold_contains("any", ""));
    }

    #[test]
    fn filter_cache_budget_has_hard_row_and_byte_limits() {
        assert!(filter_cache_budget_allows(120_000, 32 * 1024 * 1024));
        assert!(!filter_cache_budget_allows(FILTER_CACHE_MAX_ROWS + 1, 0));
        assert!(!filter_cache_budget_allows(1, FILTER_CACHE_MAX_BYTES + 1));

        let batch = rows(&["a.txt", "b.txt", "c.txt"]);
        let mut build = FilterCacheBuild::with_limits(2, usize::MAX);
        assert!(build.push_batch(&batch[..2]));
        assert_eq!(build.rows.len(), 2);
        assert!(!build.push_batch(&batch[2..]));
        assert_eq!(build.rows.len(), 2, "an overflowing batch is not cloned");

        let row_bytes = stored_row_bytes(&batch[0]);
        let mut build = FilterCacheBuild::with_limits(10, row_bytes);
        assert!(build.push_batch(&batch[..1]));
        assert!(!build.push_batch(&batch[1..2]));
        assert_eq!(build.rows.len(), 1);
        // The default builder accepts ordinary listings and stays under the
        // same limits the app uses.
        let mut default_build = FilterCacheBuild::default();
        assert!(default_build.push_batch(&batch));
        assert_eq!(default_build.rows.len(), 3);
    }

    #[test]
    fn filter_rows_for_listing_applies_all_chips_and_strips_view_state() {
        let now = chrono::Local::now().timestamp_millis().max(0) as u64;
        let mut report = stored("Report.PNG", EntryKind::File, 2 * 1024 * 1024, now, false);
        report.selected = true;
        report.group_label = "Old".to_owned();
        report.group_rank = 7;
        report.tags = TagAssignment {
            ids: Some(Arc::from(vec!["stale".to_owned()])),
            sort: Some(Arc::from("Stale")),
        };
        let raw = vec![
            report,
            stored("Report-Hidden.png", EntryKind::File, 2 * 1024 * 1024, now, true),
            stored("report-folder", EntryKind::Directory, 0, now, false),
            stored(
                "report-old.png",
                EntryKind::File,
                2 * 1024 * 1024,
                now.saturating_sub(40 * 86_400_000),
                false,
            ),
            stored("report-data.bin", EntryKind::File, 4096, now, false),
        ];
        let filter = RowFilter {
            show_hidden: false,
            kind: KindFilter::Images,
            modified: ModifiedFilter::Month,
            size: SizeFilter::Medium,
            name: Some("report".to_owned()),
        };
        let kept = filter_rows_for_listing(
            &raw,
            &filter,
            ViewOrder::default(),
            &FilterDecorate::default(),
            false,
        );
        assert_eq!(names(&kept), ["Report.PNG"]);
        assert!(!kept[0].selected, "selection is not carried by the cache");
        assert!(kept[0].group_label.is_empty());
        assert_eq!(kept[0].group_rank, 0);
        assert!(kept[0].tags.is_empty());
        assert!(kept[0].tags.sort().is_empty());
    }

    #[test]
    fn filter_rows_for_listing_sorts_unless_the_cache_is_presorted() {
        let raw = rows(&["b.txt", "a.txt", "c.txt"]);
        let order = ViewOrder::default();
        let filter = RowFilter::default();
        let decorate = FilterDecorate::default();

        let sorted = filter_rows_for_listing(&raw, &filter, order, &decorate, false);
        assert_eq!(names(&sorted), ["a.txt", "b.txt", "c.txt"]);
        let preserved = filter_rows_for_listing(&sorted, &filter, order, &decorate, true);
        assert_eq!(names(&preserved), ["a.txt", "b.txt", "c.txt"]);

        let only_b = RowFilter {
            name: Some("b".to_owned()),
            ..RowFilter::default()
        };
        let kept = filter_rows_for_listing(&raw, &only_b, order, &decorate, false);
        assert_eq!(names(&kept), ["b.txt"]);
    }

    #[test]
    fn filter_rows_for_listing_decorates_groups_and_tags_from_the_snapshot() {
        let definitions = vec![dae_core::fs::tags::TagDefinition {
            id: "work".into(),
            name: "Work".into(),
            color: "#111111".into(),
        }];
        let mut alpha = stored("alpha.txt", EntryKind::File, 1, 1, false);
        alpha.selected = true;
        alpha.tags = TagAssignment {
            ids: Some(Arc::from(vec!["stale".to_owned()])),
            sort: None,
        };
        let raw = vec![
            alpha,
            stored("beta.txt", EntryKind::File, 1, 1, false),
            stored("1.txt", EntryKind::File, 1, 1, false),
        ];
        let grouping = Grouping {
            key: GroupKey::Name,
            date: GroupDate::Month,
        };
        let order = ViewOrder {
            key: SortKey::Name,
            grouping,
            ..ViewOrder::default()
        };
        let decorate = FilterDecorate {
            grouping,
            tags_cache: HashMap::from([(
                "K:/dae/alpha.txt".to_owned(),
                TagAssignment::new(vec!["work".to_owned()], &definitions),
            )]),
            base: "K:/dae/".to_owned(),
        };
        let kept = filter_rows_for_listing(&raw, &RowFilter::default(), order, &decorate, false);
        let alpha = kept.iter().find(|row| row.name == "alpha.txt").unwrap();
        assert_eq!(alpha.group_label, "A");
        assert_eq!(row_tag_ids(alpha), ["work"]);
        assert_eq!(alpha.tags.sort(), "Work");
        assert!(!alpha.selected);
        let beta = kept.iter().find(|row| row.name == "beta.txt").unwrap();
        assert_eq!(beta.group_label, "B");
        assert!(beta.tags.is_empty());
        let numeric = kept.iter().find(|row| row.name == "1.txt").unwrap();
        assert_eq!(numeric.group_label, "#");
    }

    #[test]
    fn categories_cover_the_files_the_glyphs_paint() {
        assert_eq!(category_of(EntryKind::Directory, "docs"), "folder");
        assert_eq!(category_of(EntryKind::File, "photo.PNG"), "image");
        assert_eq!(category_of(EntryKind::File, "main.rs"), "code");
        assert_eq!(category_of(EntryKind::File, "Button.qml"), "code");
        assert_eq!(category_of(EntryKind::File, "song.flac"), "audio");
        assert_eq!(category_of(EntryKind::File, "bundle.7z"), "archive");
        assert_eq!(category_of(EntryKind::File, "sheet.xlsx"), "spreadsheet");
        assert_eq!(category_of(EntryKind::File, "deck.pptx"), "presentation");
        assert_eq!(category_of(EntryKind::File, "paper.pdf"), "pdf");
        assert_eq!(category_of(EntryKind::File, "README"), "file");
        assert_eq!(extension_of("README"), "");
        assert_eq!(extension_of("a.tar.gz"), "gz");
    }

    /// §7.1.6: the type column's label comes from the same table as the glyph,
    /// and a common extension is named after its format rather than its family.
    #[test]
    fn type_labels_name_the_format_before_the_family() {
        assert_eq!(type_label(EntryKind::Directory, "src"), "Folder");
        assert_eq!(type_label(EntryKind::Symlink, "link"), "Link");
        assert_eq!(type_label(EntryKind::File, "Button.qml"), "QML source");
        assert_eq!(type_label(EntryKind::File, "report.docx"), "Word document");
        assert_eq!(type_label(EntryKind::File, "notes.md"), "Markdown");
        assert_eq!(type_label(EntryKind::File, "sheet.csv"), "CSV");
        assert_eq!(type_label(EntryKind::File, "holiday.jpeg"), "Image");
        assert_eq!(type_label(EntryKind::File, "README"), "File");
        assert_eq!(type_label(EntryKind::File, "thing.weird"), "File");
    }

    /// M1 acceptance: the tag work must stay out of the 120,000-entry listing's
    /// hot path, and the listing's p95 must stay within 5% of the same pipeline
    /// without it. Two hot-path variants are measured because they are the ones
    /// the model actually runs: the default listing (cold tag cache, where
    /// `decorate_rows` is a no-op) and a re-listing with a warm cache, where
    /// `decorate_rows` builds every row's path, looks it up and stamps a hit.
    /// Grouping is opt-in (`GroupKey::None` by default), so its cost is reported
    /// without the listing budget; the tag read of the visible rows happens
    /// after the listing on the blocking pool and is measured on its own.
    ///
    /// Runs the real code paths — `open_canonical_listing` + growing batches,
    /// `StoredRow::from_listing`, `decorate_tags`, `assign_groups`, the worker
    /// sort trio — not a mirror.
    ///
    /// Fixture: `bench/listing-pipeline prepare <dir> 120000`, then
    /// `DAE_LISTING_BENCH_DIR=<dir> cargo test -p dae-qt --lib --release -- \
    ///   --ignored --nocapture reports_the_tag_group_listing_regression`
    ///
    /// The test binary runs on the system heap (no mimalloc), so absolute
    /// numbers differ from the app; every arm shares the heap, which is what
    /// the regression ratio needs.
    #[test]
    #[ignore = "needs DAE_LISTING_BENCH_DIR pointing at a 120,000-entry fixture"]
    fn reports_the_tag_group_listing_regression() {
        use std::collections::HashMap;
        use std::time::{Duration, Instant};

        let Ok(dir) = std::env::var("DAE_LISTING_BENCH_DIR") else {
            eprintln!("DAE_LISTING_BENCH_DIR not set; skipping");
            return;
        };
        let path = std::path::PathBuf::from(&dir);

        // The enumeration half of `open_streamed_listing`: the head batch,
        // then the reader's doubling batches up to MAX_BATCH_SIZE.
        fn enumerate(path: &std::path::Path) -> (Vec<StoredRow>, String, Duration) {
            let started = Instant::now();
            let listing =
                dae_core::fs::local::open_canonical_listing(path.to_path_buf(), 512)
                    .expect("fixture listing");
            // The model builds rows against `base_of(view.path)`, the string
            // that makes `base + name` the iterator's own path.
            let base = dae_core::fs::entry_codec::base_of(&listing.view.path);
            let mut rows: Vec<StoredRow> = listing
                .view
                .entries
                .iter()
                .cloned()
                .map(|entry| StoredRow::from_entry(&entry, &base))
                .collect();
            if let Some(mut cursor) = listing.cursor {
                let mut batch = 512usize;
                loop {
                    let (chunk, done) = cursor.take_rows(batch);
                    rows.extend(chunk.into_iter().map(StoredRow::from_listing));
                    if done {
                        break;
                    }
                    batch = (batch * 2).min(8192);
                }
            }
            (rows, base, started.elapsed())
        }

        fn worker_sort(rows: Vec<StoredRow>, order: &ViewOrder) -> Vec<StoredRow> {
            let entries = sort_snapshot(&rows);
            let perm = sort_permutation(&entries, order);
            apply_permutation(rows, &perm).expect("permutation")
        }

        let (probe, base, _) = enumerate(&path);
        assert!(
            probe.len() >= 100_000,
            "fixture has {} entries; prepare one with 120,000",
            probe.len()
        );
        let visible_count = 512.min(probe.len());
        let visible_paths: Vec<String> = probe[..visible_count]
            .iter()
            .map(|row| row.full_path(&base))
            .collect();
        drop(probe);

        // A re-listing after the first screen has painted: the model's cache
        // holds those rows' tags, and every row in the new listing pays a path
        // build plus a lookup.
        let definitions = dae_core::fs::tags::definitions();
        let stamp = definitions
            .first()
            .map(|definition| definition.id.clone())
            .unwrap_or_else(|| "smoke".to_owned());
        let tags = TagAssignment::new(vec![stamp], &definitions);
        let cache: HashMap<String, TagAssignment> = visible_paths
            .iter()
            .map(|path| (path.clone(), tags.clone()))
            .collect();

        let plain = ViewOrder::default();
        let by_name = ViewOrder {
            grouping: Grouping {
                key: GroupKey::Name,
                date: GroupDate::Month,
            },
            ..ViewOrder::default()
        };
        let by_month = ViewOrder {
            grouping: Grouping {
                key: GroupKey::Modified,
                date: GroupDate::Month,
            },
            ..ViewOrder::default()
        };

        let mut samples: [Vec<Duration>; 4] = Default::default();
        let mut walk_samples: Vec<Duration> = Vec::new();
        let mut tag_samples: Vec<Duration> = Vec::new();
        let passes = 12;
        for pass in 0..passes + 3 {
            let measured = pass >= 3;
            // Rotate the arm order so a warming cache cannot favor one arm.
            for slot in 0..4 {
                let arm = (slot + pass) % 4;
                let (mut rows, base_now, walk) = enumerate(&path);
                let started = Instant::now();
                match arm {
                    // The listing as it ships: no grouping, no cache hits.
                    0 => rows = worker_sort(rows, &plain),
                    // A re-listing with the first screen's tags cached.
                    1 => {
                        // `decorate_rows` runs this exact pass per batch.
                        decorate_tags(&mut rows, &cache, &base_now);
                        rows = worker_sort(rows, &plain);
                    }
                    2 => {
                        assign_groups(&mut rows, by_name.grouping);
                        rows = worker_sort(rows, &by_name);
                    }
                    _ => {
                        assign_groups(&mut rows, by_month.grouping);
                        rows = worker_sort(rows, &by_month);
                    }
                }
                let total = walk + started.elapsed();
                if measured {
                    samples[arm].push(total);
                    if arm == 0 {
                        walk_samples.push(walk);
                    }
                }
                drop(rows);
            }
            if measured {
                // The post-listing tag phase: visible rows only, exactly what
                // `requestTags` asks for once the listing lands.
                let started = Instant::now();
                let tags = dae_core::fs::tags::tags_for(&visible_paths);
                tag_samples.push(started.elapsed());
                assert_eq!(tags.len(), visible_paths.len());
            }
        }

        fn median(values: &mut [Duration]) -> Duration {
            values.sort();
            values[values.len() / 2]
        }
        fn p95(values: &mut [Duration]) -> Duration {
            values.sort();
            values[(values.len() * 95).div_ceil(100) - 1]
        }
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;

        let labels = [
            "listing (baseline)",
            "listing + warm tags",
            "name groups (opt-in)",
            "month groups (opt-in)",
        ];
        println!("\n{} entries, {passes} measured passes:", probe_len(&path));
        for arm in 0..4 {
            println!(
                "  {:<22} median {:7.2} ms   p95 {:7.2} ms",
                labels[arm],
                ms(median(&mut samples[arm])),
                ms(p95(&mut samples[arm])),
            );
        }
        println!(
            "  {:<22} median {:7.2} ms (walk + row build, shared by every arm)",
            "enumeration",
            ms(median(&mut walk_samples))
        );
        println!(
            "  tags, {visible_count} visible rows after listing: median {:.2} ms, p95 {:.2} ms",
            ms(median(&mut tag_samples)),
            ms(p95(&mut tag_samples)),
        );
        let baseline = p95(&mut samples[0]);
        let tagged = p95(&mut samples[1]);
        let regression = (tagged.as_secs_f64() / baseline.as_secs_f64() - 1.0) * 100.0;
        println!("  warm-tag p95 regression: {regression:+.2}% (budget +5%)");
        assert!(
            tagged.as_secs_f64() <= baseline.as_secs_f64() * 1.05,
            "warm-cache tag decoration regressed p95 by {regression:.2}%"
        );
        // Grouping is a view the user opts into; its numbers are printed above
        // so a change that makes it pathological is visible, without applying
        // the listing budget to a deliberately heavier order.

        fn probe_len(path: &std::path::Path) -> usize {
            std::fs::read_dir(path).map(|it| it.count()).unwrap_or(0)
        }
    }

    /// Prices `decorate_tags` when a warm tag cache meets streamed batches:
    /// `decorate_rows` calls it once per batch and each call rebuilds the
    /// by-name map from the whole cache. Compares the empty cache, the visible
    /// screen's 512 cached paths, and a full 120,000-path cache, both over the
    /// real head + doubling batch sequence and in one whole-list pass.
    ///
    /// ```text
    /// cargo test -p dae-qt --lib --release -- --ignored --nocapture \
    ///   reports_the_cost_of_tag_patching
    /// ```
    #[test]
    #[ignore = "prints the tag decoration cost; run with --release --ignored --nocapture"]
    fn reports_the_cost_of_tag_patching() {
        use dae_core::fs::tags::TagDefinition;
        use std::time::{Duration, Instant};

        const COUNT: usize = 120_000;
        let base = "K:/bench/";
        let definitions = vec![TagDefinition {
            id: "work".to_owned(),
            name: "Work".to_owned(),
            color: "#111111".to_owned(),
        }];
        let names: Vec<String> = (0..COUNT)
            .map(|index| format!("file-{index:06}.txt"))
            .collect();
        let mut rows: Vec<StoredRow> = names
            .iter()
            .map(|name| {
                StoredRow::from_entry(&entry(&format!("{base}{name}")), base)
            })
            .collect();
        let assignment = TagAssignment::new(vec!["work".to_owned()], &definitions);
        let cache = |count: usize| -> HashMap<String, TagAssignment> {
            names[..count]
                .iter()
                .map(|name| (format!("{base}{name}"), assignment.clone()))
                .collect()
        };
        let empty: HashMap<String, TagAssignment> = HashMap::new();
        let visible = cache(512);
        let full = cache(COUNT);

        // The model receives the 512-row head, then doubling batches up to 8192.
        let mut spans = Vec::new();
        let mut start = 0usize;
        let mut size = 512usize;
        while start < COUNT {
            let end = (start + size).min(COUNT);
            spans.push((start, end));
            start = end;
            size = (size * 2).min(8192);
        }
        let run = |rows: &mut [StoredRow],
                   cache: &HashMap<String, TagAssignment>,
                   per_batch: bool| {
            if per_batch {
                for &(start, end) in &spans {
                    decorate_tags(&mut rows[start..end], cache, base);
                }
            } else {
                decorate_tags(rows, cache, base);
            }
        };
        fn median(mut body: impl FnMut()) -> f64 {
            body();
            let mut samples: Vec<Duration> = Vec::new();
            for _ in 0..7 {
                let started = Instant::now();
                body();
                samples.push(started.elapsed());
            }
            samples.sort();
            samples[samples.len() / 2].as_secs_f64() * 1e3
        }

        println!("\n{COUNT} rows, {} batches:", spans.len());
        for (label, cache, per_batch) in [
            ("empty cache, per batch", &empty, true),
            ("visible 512 cache, per batch", &visible, true),
            ("full 120k cache, per batch", &full, true),
            ("visible 512 cache, one pass", &visible, false),
            ("full 120k cache, one pass", &full, false),
        ] {
            let ms = median(|| {
                run(&mut rows, cache, per_batch);
                std::hint::black_box(&rows);
            });
            println!("  {label:<32} {ms:>8.3} ms");
        }
    }

    /// Prices the Qt-side half of a watcher patch: resolving 1/8/64 requested
    /// children against a 120,000-row listing with `plan_patch`, after the core
    /// has stat'ed the names. `replace` changes metadata on existing rows and
    /// `insert` asks for children the listing does not have yet.
    ///
    /// ```text
    /// cargo test -p dae-qt --lib --release -- --ignored --nocapture \
    ///   reports_the_cost_of_planning_a_watcher_patch
    /// ```
    #[test]
    #[ignore = "prints the watcher patch plan cost; run with --release --ignored --nocapture"]
    fn reports_the_cost_of_planning_a_watcher_patch() {
        use std::time::{Duration, Instant};

        const COUNT: usize = 120_000;
        let base = "K:/bench/";
        let rows: Vec<StoredRow> = (0..COUNT)
            .map(|index| {
                StoredRow::from_entry(
                    &entry(&format!("{base}file-{index:06}.txt")),
                    base,
                )
            })
            .collect();
        let names: Vec<String> = rows.iter().map(|row| row.name.clone()).collect();
        fn median(mut body: impl FnMut()) -> f64 {
            body();
            let mut samples: Vec<Duration> = Vec::new();
            for _ in 0..7 {
                let started = Instant::now();
                body();
                samples.push(started.elapsed());
            }
            samples.sort();
            samples[samples.len() / 2].as_secs_f64() * 1e3
        }

        println!("\n{COUNT} rows:");
        for count in [1usize, 8, 64] {
            let requested: Vec<String> = (0..count)
                .map(|index| names[index * names.len() / count].clone())
                .collect();
            let entries: Vec<Option<DirectoryEntry>> = requested
                .iter()
                .map(|name| {
                    let mut changed = entry(&format!("{base}{name}"));
                    changed.size = Some(4_096);
                    Some(changed)
                })
                .collect();
            let ms = median(|| {
                let patch = plan_patch(&rows, base, &requested, &entries)
                    .expect("a metadata change patches in place");
                std::hint::black_box(patch);
            });
            println!("  replace {count:>2}  {ms:>8.3} ms");

            let requested: Vec<String> = (0..count)
                .map(|index| format!("new-{index:06}.txt"))
                .collect();
            let entries: Vec<Option<DirectoryEntry>> = requested
                .iter()
                .map(|name| Some(entry(&format!("{base}{name}"))))
                .collect();
            let ms = median(|| {
                let patch = plan_patch(&rows, base, &requested, &entries)
                    .expect("new children patch in place");
                std::hint::black_box(patch);
            });
            println!("  insert  {count:>2}  {ms:>8.3} ms");
        }
    }

    #[test]
    fn wildcard_matches_patterns_lists_case_and_substrings() {
        assert!(wildcard_matches("*.rs", "main.RS"));
        assert!(wildcard_matches("*.png; *.jpg", "photo.JPG"));
        assert!(wildcard_matches("report-?.csv, notes.*", "REPORT-2.csv"));
        assert!(!wildcard_matches("report-?.csv", "report-12.csv"));
        assert!(wildcard_matches("alpha", "my-ALPHA-file.txt"));
        assert!(!wildcard_matches("*.md", "notes.txt"));
        assert!(!wildcard_matches("   , ; ", "anything.txt"));
    }
}
