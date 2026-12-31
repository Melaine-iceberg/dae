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

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use qtbridge::qtbridge_type_lib::{
    QByteArray, QHash_i32_QByteArray, QModelIndex, QString, QVariant,
};
use qtbridge::{QAbstractItemModel, QAbstractItemModelBase, QmlElement, qobject};
use dae_core::fs::git::GitEntryStatusKind;
use dae_core::fs::watch;
use dae_core::types::EntryKind;

use crate::selection::Selection;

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
const ROLE_CUSTOM_VALUES: i32 = 0x0120;

mod extensions_ops;
mod filtering;
mod git_ops;
mod grouping;
mod listing_ops;
mod patch;
mod row;
mod selection_ops;
mod sorting;
mod stream;
mod tags;
#[cfg(test)]
mod tests;
mod tree_compare;

use filtering::*;
use grouping::*;
use patch::*;
pub(crate) use row::{category_of, extension_of, icon_version_of, thumbnail_for, type_label};
use row::*;
pub(crate) use sorting::natural_cmp;
use sorting::*;
use stream::*;

macro_rules! notifying_setters {
    ($($setter:ident($ty:ty) => $field:ident, $notify:ident;)*) => {
        $(pub(super) fn $setter(&mut self, value: $ty) {
            self.$field = value;
            self.$notify();
        })*
    };
}

#[qobject(Base = QAbstractItemModel, NoQmlElement, ConvertToCamelCase)]
mod rows {
    use super::*;

    pub struct DirectoryListModel {
        pub(super) loaded: i32,
        pub(super) images: i32,
        pub(super) files: i32,
        pub(super) folders: i32,
        /// Per-family file counts of the finished listing, as JSON. See the
        /// property declaration above for the shape.
        pub(super) family_counts: String,
        /// Per-section row counts of the finished listing, as JSON.
        pub(super) group_counts: String,
        pub(super) newest_modified: String,
        /// Rows currently selected, published as the `selectedCount` property so
        /// the status bar never recounts the selection.
        pub(super) selected_count: i32,
        /// Byte total of the selected files, already formatted.
        pub(super) selected_size_text: String,
        pub(super) finished: bool,
        pub(super) status: String,
        pub(super) path: String,
        /// The ancestors of `path`, as the breadcrumb bar reads them. Both lists
        /// come from the same `Vec<Breadcrumb>`, so they always pair up index for
        /// index.
        pub(super) breadcrumb_names: Vec<String>,
        pub(super) breadcrumb_paths: Vec<String>,
        pub(super) rows: Vec<StoredRow>,
        pub(super) base: String,
        /// `Some` while a same-directory refresh runs; the rows above are the
        /// previous listing until the stage is swapped in.
        pub(super) refresh: Option<RefreshStage>,
        /// `Some` while a completed refresh waits for its worker sort; the rows
        /// are the replacement listing, not yet diffed against the visible one.
        pub(super) refresh_sort: Option<RefreshSort>,
        pub(super) stream_id: Option<String>,
        pub(super) generation: u64,
        /// Rows came from a network backend. Their `name` is the only part that
        /// carries a file extension, so the icon URL is built from it rather than
        /// from the full path. Exposed to QML so local-only actions can be gated.
        pub(super) remote: bool,
        /// This model's identity in the core watcher registry. One id for the
        /// model's whole life: navigation re-targets the observation rather than
        /// minting a new one, so a slow arm cannot leave a stale watcher behind.
        pub(super) watcher_id: String,
        /// A change arrived while a read was in flight. Re-reading now would cancel
        /// that read, so the reload waits for it to finish instead.
        pub(super) reload_pending: bool,
        /// The last read failed, so the rows on screen are not a listing of `path`.
        /// A watcher patch must not add to or edit them; only a read can recover.
        pub(super) load_failed: bool,
        /// `dispose` ran and released the watcher; a reload already queued on the
        /// Qt thread must not revive a closed model.
        pub(super) closed: bool,
        /// A sort is running on a worker. Patches are refused while it is: they
        /// plan insertions against the row order, and the rows are still in their
        /// old order until the permutation lands.
        pub(super) sorting: bool,
        /// Identifies the newest worker sort. A reply carrying an older value is
        /// stale even when the generation and row count still match, which is how
        /// an interactive re-sort can be superseded without a load.
        pub(super) sort_request: u64,
        pub(super) order: ViewOrder,
        pub(super) filter: RowFilter,
        /// Live in-memory filter text from `/` instant filter bar. Empty when
        /// inactive.
        pub(super) instant_filter: String,
        /// Snapshot of all filter-eligible rows kept only while `instant_filter`
        /// is active so keystrokes filter in memory without disk reloads.
        pub(super) instant_unfiltered: Option<Vec<StoredRow>>,
        /// Unfiltered rows retained for in-memory filter switches. `None` when
        /// the visible rows already are the unfiltered listing or when the
        /// listing exceeded the cache budget.
        pub(super) filter_cache: Option<Arc<Vec<StoredRow>>>,
        /// The metadata order `filter_cache` is already sorted under, when
        /// known. `None` means a worker must sort the filtered rows.
        pub(super) filter_cache_order: Option<ViewOrder>,
        /// Raw rows collected while a filtered listing streams in; promoted to
        /// `filter_cache` at completion when within budget.
        pub(super) filter_build: Option<FilterCacheBuild>,
        /// Whether the raw filter cache covers rows inside hidden directories.
        /// A flattened crawl with hidden excluded never visited those
        /// directories, so turning hidden rows on has to re-read instead of
        /// filtering an incomplete cache.
        pub(super) filter_cache_hidden: bool,
        /// Lets a newer filter request, load or order change supersede a
        /// worker's result without touching the rows.
        pub(super) filter_request: u64,
        /// True while a filter worker runs; watcher patches and reloads
        /// serialize behind it.
        pub(super) filtering: bool,
        /// True while a lazy local listing's metadata fill is still landing.
        /// Sorting or filtering by metadata re-reads eagerly instead of acting
        /// on rows whose size/date are not filled yet.
        pub(super) metadata_pending: bool,
        /// Token → row index for rows still waiting on the lazy fill; built on
        /// the first metadata batch and dropped when the fill finishes or the
        /// rows are reordered.
        pub(super) metadata_index: Option<HashMap<u32, usize>>,
        /// Reused directory fd for viewport-prioritized Linux lazy metadata.
        #[cfg(target_os = "linux")]
        pub(super) viewport_metadata_reader: Option<Arc<dae_core::fs::local::LazyMetadataReader>>,
        /// Cancellation flag for the active viewport metadata batch.
        pub(super) viewport_metadata_cancel: Option<Arc<AtomicBool>>,
        /// Tokens currently queued on the viewport metadata worker.
        pub(super) viewport_metadata_in_flight: HashSet<u32>,
        /// Most recent visible row range requested by the view.
        pub(super) last_visible_range: (usize, usize),
        /// Number of rows currently waiting on lazy metadata.
        pub(super) unloaded_metadata_count: usize,
        /// When true, recursively flat-lists nested files from subdirectories.
        pub(super) flattened: bool,
        /// When true, list view rows show expand/collapse disclosure triangles.
        pub(super) tree_mode: bool,
        /// True when the active path resides inside a writable `.zip` archive.
        pub(super) writable_archive: bool,
        /// True when dual-pane comparison badges are displayed on this model.
        pub(super) compare_active: bool,
        /// True when only non-identical comparison rows should be displayed.
        pub(super) compare_diff_only: bool,
        /// Normalized directory paths currently expanded in Tree-in-List mode.
        pub(super) expanded_tree_dirs: HashSet<String>,
        pub(super) tree_load_seq: u64,
        /// Normalized path key -> comparison status (`onlyLeft`, `onlyRight`, `newer`, `older`, `diffHash`, `same`).
        pub(super) compare_statuses: HashMap<String, String>,
        /// Unfiltered row snapshot retained while `compare_diff_only` hides `same` rows.
        pub(super) compare_unfiltered: Option<Vec<StoredRow>>,
        /// The name/kind/date/size chips can hide rows. The hidden-file switch
        /// is excluded: hiding dotfiles is the default, not a narrow filter.
        /// Empty states read this to say "no matches" instead of "the folder
        /// is empty" when the listing is zero only because of a filter.
        pub(super) entry_filters_active: bool,
        /// Which rows are selected. The flags live on the rows; this is the index
        /// that keeps a click from scanning the whole listing.
        pub(super) selection: Selection,
        /// The worktree root and the branch facts the status bar paints. Written
        /// together from one branch listing; the status-only refresh leaves the
        /// branch lists alone so a 1000-branch repository is not re-enumerated on
        /// every directory reload.
        pub(super) git_root: String,
        pub(super) git_branch: String,
        pub(super) git_detached: bool,
        pub(super) git_has_upstream: bool,
        pub(super) git_ahead: i32,
        pub(super) git_behind: i32,
        pub(super) git_busy: bool,
        pub(super) git_remotes: Vec<String>,
        pub(super) git_local_branches: Vec<String>,
        pub(super) git_remote_branches: Vec<String>,
        pub(super) git_current_branch: String,
        /// Direct children with a working-tree change, keyed by name. Kept beside
        /// the rows rather than inside `StoredRow`: a status refresh must not make
        /// the row diff treat the whole directory as changed.
        pub(super) git_entries: HashMap<String, GitEntryStatusKind>,
        /// The same entries keyed by ASCII-lowercased name, so the `ROLE_GIT`
        /// read of a clean row — the common case — is a hash lookup instead of a
        /// scan over every dirty entry (`git_badge`). Kept in lockstep with
        /// `git_entries`; two entries differing only in case keep the first one
        /// folded, where the old scan's pick was iteration-order anyway.
        pub(super) git_entries_folded: HashMap<String, GitEntryStatusKind>,
        /// Tag ids per full path, filled in batches after the listing lands.
        /// Keyed by path rather than stored on the row so a refresh can carry the
        /// ids over when a row's metadata changed but its path did not.
        pub(super) tags_cache: HashMap<String, TagAssignment>,
        /// Drops a tag read that lands after a load or a newer read.
        pub(super) tag_generation: u64,
        /// Every row's tags have been read, so a tag sort does not have to start
        /// another pass.
        pub(super) tags_complete: bool,
        /// The tag definitions, read once per load and after an edit in the tag
        /// manager. `data()` runs per visible cell, so it must not open
        /// `tags.toml`.
        pub(super) tag_definitions: Vec<dae_core::fs::tags::TagDefinition>,
        /// The shown directory is entirely untracked; every child gets the `U`
        /// badge without an entry per file.
        pub(super) git_directory_untracked: bool,
        /// Drops a Git read that lands after the user navigated away or a newer
        /// request replaced it.
        pub(super) git_generation: u64,
        /// Cancellation scope for navigation-bound background tasks (Git,
        /// Tags, link checks). Reset on every non-refresh load and disposal.
        pub(super) nav_scope: dae_core::scheduler::TaskScope,
        /// Child cancellation scope for tag reads; reset on tag edits without
        /// cancelling sibling Git or link-check work.
        pub(super) tag_scope: dae_core::scheduler::TaskScope,
        /// Byte totals for directories the user asked to measure, keyed by full
        /// path. Folders are never walked during enumeration; this map only holds
        /// the totals a "calculate size" pass returned.
        pub(super) folder_sizes: HashMap<String, u64>,
        /// Lazily populated WDX custom column cell values keyed by `full_path -> (col_id -> value)`.
        pub(super) custom_values_cache: HashMap<String, HashMap<String, String>>,
        /// Incremented on navigation/refresh to drop stale WDX column responses.
        pub(super) custom_values_generation: u64,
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
                #[cfg(target_os = "linux")]
                viewport_metadata_reader: None,
                viewport_metadata_cancel: None,
                viewport_metadata_in_flight: HashSet::new(),
                last_visible_range: (0, 64),
                unloaded_metadata_count: 0,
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
                custom_values_cache: HashMap::new(),
                custom_values_generation: 0,
                git_generation: 0,
                nav_scope: dae_core::scheduler::TaskScope::default(),
                tag_scope: dae_core::scheduler::TaskScope::default(),
            }
        }
    }

    impl Drop for DirectoryListModel {
        fn drop(&mut self) {
            self.nav_scope.cancel();
            self.tag_scope.cancel();
            let previous_path = self.path.clone();
            let previous_flattened = self.flattened;
            // `dispose` normally released this already; a model the shell let go
            // without disposing must not leave an OS watcher running.
            watch::unwatch_directory(self.watcher_id.clone());
            if !previous_path.is_empty()
                && dae_core::fs::directory_cache::global().active_watcher_count(&previous_path)
                    == 0
            {
                dae_core::scheduler::global()
                    .cancel_directory_thumbnails(&previous_path, previous_flattened);
            }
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
                ROLE_CUSTOM_VALUES => {
                    if self.custom_values_cache.is_empty() {
                        QVariant::from(&QString::default())
                    } else {
                        let json = self.custom_values_json_for(&row.full_path(&self.base));
                        QVariant::from(&QString::from(json.as_str()))
                    }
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
            roles.insert(ROLE_CUSTOM_VALUES, QByteArray::from("customValues"));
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

        pub(super) fn emit_archive_password_required(
            &mut self,
            archive_target: String,
            message: String,
        ) {
            self.archive_password_required(archive_target, message);
        }

        pub(super) fn emit_about_to_reload(&mut self) {
            self.about_to_reload();
        }

        pub(super) fn emit_sort_applied(&mut self) {
            self.sort_applied();
        }

        pub(super) fn emit_git_operation_finished(&mut self, operation: String, message: String) {
            self.git_operation_finished(operation, message);
        }

        pub(super) fn emit_git_operation_failed(&mut self, operation: String, message: String) {
            self.git_operation_failed(operation, message);
        }

        #[qslot]
        fn load(&mut self, path: String) {
            self.load_impl(path)
        }

        #[qslot]
        fn reload(&mut self) {
            self.reload_impl()
        }

        #[qslot]
        fn load_elevated(&mut self) {
            self.load_elevated_impl()
        }

        #[qslot]
        fn refresh_git(&mut self) {
            self.refresh_git_impl()
        }

        #[qslot]
        fn git_checkout_branch(&mut self, name: String, remote: bool) {
            self.git_checkout_branch_impl(name, remote)
        }

        #[qslot]
        fn git_create_branch(&mut self, name: String, checkout: bool) {
            self.git_create_branch_impl(name, checkout)
        }

        #[qslot]
        fn git_fetch(&mut self) {
            self.git_fetch_impl()
        }

        #[qslot]
        fn git_pull(&mut self) {
            self.git_pull_impl()
        }

        #[qslot]
        fn git_push(&mut self) {
            self.git_push_impl()
        }

        #[qslot]
        fn git_sync(&mut self) {
            self.git_sync_impl()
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
            self.request_tags_impl(first, last)
        }

        #[qslot]
        fn request_custom_columns(&mut self, first: i32, last: i32, column_ids: Vec<String>) {
            self.request_custom_columns_impl(first, last, column_ids)
        }

        #[qslot]
        fn request_visible_metadata(&mut self, first: i32, last: i32) {
            self.request_visible_metadata_impl(first, last)
        }

        #[qslot]
        fn refresh_tags(&mut self, paths: Vec<String>) {
            self.refresh_tags_impl(paths)
        }

        #[qslot]
        fn refresh_tag_definitions(&mut self) {
            self.refresh_tag_definitions_impl()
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
            self.set_filters_impl(show_hidden, kind, modified, size, name)
        }

        #[qslot]
        fn set_flattened(&mut self, value: bool) {
            self.set_flattened_impl(value)
        }

        #[qslot]
        fn toggle_flattened(&mut self) {
            let next = !self.flattened;
            self.set_flattened(next);
        }

        #[qslot]
        fn set_tree_mode(&mut self, value: bool) {
            self.set_tree_mode_impl(value)
        }

        #[qslot]
        fn toggle_tree_expand(&mut self, row_index: i32) {
            self.toggle_tree_expand_impl(row_index)
        }

        #[qslot]
        fn set_compare_state(&mut self, active: bool, diff_only: bool, statuses_json: String) {
            self.set_compare_state_impl(active, diff_only, statuses_json)
        }

        /// Filters already-loaded rows in memory (supporting literal substrings
        /// and Pinyin) without touching disk. Passing an empty string restores
        /// the unfiltered snapshot immediately.
        #[qslot]
        fn set_instant_filter(&mut self, query: String) {
            self.set_instant_filter_impl(query)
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
            self.selection_breakdown_impl()
        }

        #[qslot]
        fn select_only(&mut self, row: i32) {
            self.select_only_impl(row)
        }

        #[qslot]
        fn toggle_at(&mut self, row: i32) {
            self.toggle_at_impl(row)
        }

        #[qslot]
        fn select_range(&mut self, first: i32, last: i32) {
            self.select_range_impl(first, last)
        }

        #[qslot]
        fn select_all(&mut self) {
            self.select_all_impl()
        }

        #[qslot]
        fn clear_selection(&mut self) {
            self.clear_selection_impl()
        }

        #[qslot]
        fn invert_selection(&mut self) {
            self.invert_selection_impl()
        }

        #[qslot]
        fn select_family(&mut self, family: String) -> i32 {
            self.select_family_impl(family)
        }

        #[qslot]
        fn select_by_pattern(&mut self, pattern: String) -> i32 {
            self.select_by_pattern_impl(pattern)
        }

        #[qslot]
        fn select_same_extension(&mut self, path: String) -> i32 {
            self.select_same_extension_impl(path)
        }

        #[qslot]
        fn select_files_only(&mut self) -> i32 {
            self.select_files_only_impl()
        }

        #[qslot]
        fn select_dirs_only(&mut self) -> i32 {
            self.select_dirs_only_impl()
        }

        #[qslot]
        fn selection_snapshot(&mut self) -> String {
            self.selection_snapshot_impl()
        }

        #[qslot]
        fn restore_selection_snapshot(&mut self, snapshot: String) {
            self.restore_selection_snapshot_impl(snapshot)
        }

        #[qslot]
        fn set_selected_paths(&mut self, paths: Vec<String>) {
            self.set_selected_paths_impl(paths)
        }

        #[qslot]
        fn selected_paths(&mut self) -> Vec<String> {
            self.selected_paths_impl()
        }

        #[qslot]
        fn begin_marquee(&mut self, keep: bool) {
            self.begin_marquee_impl(keep)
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
            self.marquee_cells_impl(first_row, first_column, last_row, last_column, columns)
        }

        #[qslot]
        fn end_marquee(&mut self) {
            self.end_marquee_impl()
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

        #[qslot]
        fn dispose(&mut self) {
            self.dispose_impl()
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
