//! The recycle bin's rows.
//!
//! `dae_core::fs::trash_view` lists the system trash; this module is the Qt
//! half: it runs the scan off the Qt thread, keeps one row per entry, and
//! exposes the strings a delegate paints. Restore, purge and empty are
//! commands rather than model methods and live on `Workspace`, because they
//! run as tracked operations with progress and a toast.
//!
//! A refresh bumps a generation. The scan is slow enough that a second refresh
//! (a tab switch, an operation finishing) can overtake the first, and the older
//! answer must not replace the newer list.

use dae_core::error::FileSystemError;
use dae_core::fs::trash_view::{self, TrashEntry};
use dae_core::types::EntryKind;
use qtbridge::qtbridge_type_lib::{
    QByteArray, QHash_i32_QByteArray, QModelIndex, QString, QVariant,
};
use qtbridge::{QAbstractItemModel, QAbstractItemModelBase, QmlElement, QmlObject, qobject};

use crate::format;
use crate::runtime;
use crate::selection::{Run, SelectableRow, Selection};

const ROLE_ENTRY_ID: i32 = 0x0300;
const ROLE_NAME: i32 = 0x0301;
const ROLE_ORIGINAL_PARENT: i32 = 0x0302;
const ROLE_DELETED_TEXT: i32 = 0x0303;
const ROLE_SIZE_TEXT: i32 = 0x0304;
const ROLE_IS_DIR: i32 = 0x0305;
const ROLE_CATEGORY: i32 = 0x0306;
const ROLE_SELECTED: i32 = 0x0307;
const ROLE_SELECTED_PREV: i32 = 0x0308;
const ROLE_SELECTED_NEXT: i32 = 0x0309;

#[derive(Clone)]
struct TrashRow {
    entry_id: String,
    name: String,
    original_parent: String,
    time_deleted: i64,
    size_bytes: Option<u64>,
    deleted_text: String,
    size_text: String,
    is_directory: bool,
    category: String,
    selected: bool,
}

impl TrashRow {
    fn from_entry(entry: &TrashEntry) -> Self {
        let kind = if entry.is_directory {
            EntryKind::Directory
        } else {
            EntryKind::File
        };
        Self {
            entry_id: entry.id.clone(),
            name: entry.name.clone(),
            original_parent: entry.original_parent.clone(),
            time_deleted: entry.time_deleted,
            size_bytes: entry.size_bytes,
            deleted_text: deleted_text(entry.time_deleted),
            size_text: entry
                .size_bytes
                .map(format::size)
                .unwrap_or_else(|| "—".to_owned()),
            is_directory: entry.is_directory,
            category: crate::model::category_of(kind, &entry.name).to_owned(),
            selected: false,
        }
    }
}

fn trash_row_matches(row: &TrashRow, query: &str) -> bool {
    let needle = query.trim();
    if needle.is_empty() {
        return true;
    }
    dae_core::pinyin::matches_query(&row.name, needle)
        || dae_core::pinyin::matches_query(&row.original_parent, needle)
}

fn compare_trash_rows(left: &TrashRow, right: &TrashRow, key: &str, ascending: bool) -> std::cmp::Ordering {
    let ord = match key {
        "name" => crate::model::natural_cmp(&left.name, &right.name),
        "location" => crate::model::natural_cmp(&left.original_parent, &right.original_parent)
            .then_with(|| crate::model::natural_cmp(&left.name, &right.name)),
        "size" => left
            .size_bytes
            .unwrap_or(0)
            .cmp(&right.size_bytes.unwrap_or(0))
            .then_with(|| crate::model::natural_cmp(&left.name, &right.name)),
        _ => left
            .time_deleted
            .cmp(&right.time_deleted)
            .then_with(|| crate::model::natural_cmp(&left.name, &right.name)),
    };
    if ascending { ord } else { ord.reverse() }
}

impl SelectableRow for TrashRow {
    fn is_selected(&self) -> bool {
        self.selected
    }

    fn set_selected(&mut self, selected: bool) {
        self.selected = selected;
    }

    fn selection_key(&self) -> &str {
        &self.entry_id
    }
}

/// The deletion timestamp as the same `YYYY-MM-DD HH:MM` the listing uses.
/// Entries without a usable timestamp (some platforms cannot recover one)
/// show a dash rather than 1970.
fn deleted_text(time_deleted: i64) -> String {
    if time_deleted <= 0 {
        return "—".to_owned();
    }
    format::timestamp(time_deleted as u64 * 1000)
}

#[qobject(Base = QAbstractItemModel, NoQmlElement, ConvertToCamelCase)]
mod rows {
    use super::*;

    pub struct TrashModel {
        all_rows: Vec<TrashRow>,
        rows: Vec<TrashRow>,
        selection: Selection,
        count: i32,
        total_count: i32,
        selected_count: i32,
        filter_text: String,
        sort_key: String,
        sort_order: String,
        loaded: bool,
        status: String,
        error: String,
        generation: u64,
    }

    impl Default for TrashModel {
        fn default() -> Self {
            Self {
                all_rows: Vec::new(),
                rows: Vec::new(),
                selection: Selection::default(),
                count: 0,
                total_count: 0,
                selected_count: 0,
                filter_text: String::new(),
                sort_key: "deleted".to_owned(),
                sort_order: "desc".to_owned(),
                loaded: false,
                status: String::new(),
                error: String::new(),
                generation: 0,
            }
        }
    }

    impl QAbstractItemModel for TrashModel {
        fn index(&self, row: i32, column: i32, parent: &QModelIndex) -> QModelIndex {
            if parent.is_valid() || column != 0 || row < 0 || row as usize >= self.rows.len() {
                return QModelIndex::default();
            }
            self.create_index(row, column, 0)
        }

        fn parent(&self, _child: &QModelIndex) -> QModelIndex {
            QModelIndex::default()
        }

        fn row_count(&self, parent: &QModelIndex) -> i32 {
            if parent.is_valid() {
                0
            } else {
                self.rows.len() as i32
            }
        }

        fn column_count(&self, parent: &QModelIndex) -> i32 {
            if parent.is_valid() { 0 } else { 1 }
        }

        fn data(&self, index: &QModelIndex, role: i32) -> QVariant {
            if !index.is_valid() || index.column() != 0 || index.row() < 0 {
                return QVariant::default();
            }
            let Some(row) = self.rows.get(index.row() as usize) else {
                return QVariant::default();
            };
            match role {
                ROLE_ENTRY_ID => QVariant::from(&QString::from(row.entry_id.as_str())),
                ROLE_NAME => QVariant::from(&QString::from(row.name.as_str())),
                ROLE_ORIGINAL_PARENT => {
                    QVariant::from(&QString::from(row.original_parent.as_str()))
                }
                ROLE_DELETED_TEXT => QVariant::from(&QString::from(row.deleted_text.as_str())),
                ROLE_SIZE_TEXT => QVariant::from(&QString::from(row.size_text.as_str())),
                ROLE_IS_DIR => QVariant::from(&row.is_directory),
                ROLE_CATEGORY => QVariant::from(&QString::from(row.category.as_str())),
                ROLE_SELECTED => QVariant::from(&row.selected),
                ROLE_SELECTED_PREV => {
                    let selected = index.row() > 0
                        && self
                            .rows
                            .get(index.row() as usize - 1)
                            .is_some_and(|row| row.selected);
                    QVariant::from(&selected)
                }
                ROLE_SELECTED_NEXT => {
                    let selected = self
                        .rows
                        .get(index.row() as usize + 1)
                        .is_some_and(|row| row.selected);
                    QVariant::from(&selected)
                }
                _ => QVariant::default(),
            }
        }

        fn role_names(&self) -> QHash_i32_QByteArray {
            let mut roles = QHash_i32_QByteArray::default();
            roles.insert(ROLE_ENTRY_ID, QByteArray::from("entryId"));
            roles.insert(ROLE_NAME, QByteArray::from("fileName"));
            roles.insert(ROLE_ORIGINAL_PARENT, QByteArray::from("originalParent"));
            roles.insert(ROLE_DELETED_TEXT, QByteArray::from("deletedText"));
            roles.insert(ROLE_SIZE_TEXT, QByteArray::from("sizeText"));
            roles.insert(ROLE_IS_DIR, QByteArray::from("isDir"));
            roles.insert(ROLE_CATEGORY, QByteArray::from("category"));
            roles.insert(ROLE_SELECTED, QByteArray::from("selected"));
            roles.insert(ROLE_SELECTED_PREV, QByteArray::from("rowAboveSelected"));
            roles.insert(ROLE_SELECTED_NEXT, QByteArray::from("rowBelowSelected"));
            roles
        }

        fn set_data(&mut self, _index: &QModelIndex, _value: &QVariant, _role: i32) -> bool {
            false
        }
    }

    impl TrashModel {
        qproperty!("count", Member = count, Notify = count_changed);
        qproperty!("totalCount", Member = total_count, Notify = total_count_changed);
        qproperty!("loaded", Member = loaded, Notify = loaded_changed);
        qproperty!("selectedCount", Member = selected_count, Notify = selected_count_changed);
        qproperty!("filterText", Member = filter_text, Notify = filter_text_changed);
        qproperty!("sortKey", Member = sort_key, Notify = sort_key_changed);
        qproperty!("sortOrder", Member = sort_order, Notify = sort_order_changed);
        qproperty!("status", Member = status, Notify = status_changed);
        qproperty!("error", Member = error, Notify = error_changed);

        #[qsignal]
        fn count_changed(&mut self);
        #[qsignal]
        fn total_count_changed(&mut self);
        #[qsignal]
        fn loaded_changed(&mut self);
        #[qsignal]
        fn selected_count_changed(&mut self);
        #[qsignal]
        fn filter_text_changed(&mut self);
        #[qsignal]
        fn sort_key_changed(&mut self);
        #[qsignal]
        fn sort_order_changed(&mut self);
        #[qsignal]
        fn status_changed(&mut self);
        #[qsignal]
        fn error_changed(&mut self);

        #[qslot]
        fn set_filter_text(&mut self, text: String) {
            if self.filter_text == text {
                return;
            }
            self.filter_text = text;
            self.filter_text_changed();
            self.rebuild_visible_rows(true);
        }

        #[qslot]
        fn toggle_sort(&mut self, key: String) {
            let valid = match key.as_str() {
                "name" | "location" | "size" | "deleted" => key,
                _ => return,
            };
            if self.sort_key == valid {
                self.sort_order = if self.sort_order == "asc" {
                    "desc".to_owned()
                } else {
                    "asc".to_owned()
                };
                self.sort_order_changed();
            } else {
                let default_order = if valid == "deleted" || valid == "size" {
                    "desc"
                } else {
                    "asc"
                };
                self.sort_key = valid;
                self.sort_order = default_order.to_owned();
                self.sort_key_changed();
                self.sort_order_changed();
            }
            self.rebuild_visible_rows(true);
        }

        /// Re-scans the system trash off the Qt thread.
        #[qslot]
        fn refresh(&mut self) {
            let generation = self.generation.wrapping_add(1);
            self.generation = generation;
            self.loaded = false;
            self.loaded_changed();
            self.error.clear();
            self.error_changed();
            self.status = "Loading Trash…".to_owned();
            self.status_changed();

            let handle = self.get_thread_handle();
            runtime::spawn(async move {
                let result = trash_view::list_trash().await;
                handle.invoke_mut(move |model| {
                    model.apply_result(generation, result);
                });
            });
        }

        /// The system trash id of `row`, or an empty string. Ids remain the
        /// command boundary: restore and purge address trash entries, not rows.
        #[qslot]
        fn id_at(&self, row: i32) -> String {
            self.rows
                .get(row as usize)
                .map(|entry| entry.entry_id.clone())
                .unwrap_or_default()
        }

        /// The preview pane reads one row at a time and cannot reach a
        /// delegate's `required` properties once that row has been recycled,
        /// so the fields it paints are asked for by row instead.
        #[qslot]
        fn name_at(&self, row: i32) -> String {
            self.rows
                .get(row as usize)
                .map(|entry| entry.name.clone())
                .unwrap_or_default()
        }

        #[qslot]
        fn original_parent_at(&self, row: i32) -> String {
            self.rows
                .get(row as usize)
                .map(|entry| entry.original_parent.clone())
                .unwrap_or_default()
        }

        #[qslot]
        fn deleted_text_at(&self, row: i32) -> String {
            self.rows
                .get(row as usize)
                .map(|entry| entry.deleted_text.clone())
                .unwrap_or_default()
        }

        #[qslot]
        fn size_text_at(&self, row: i32) -> String {
            self.rows
                .get(row as usize)
                .map(|entry| entry.size_text.clone())
                .unwrap_or_default()
        }

        #[qslot]
        fn is_dir_at(&self, row: i32) -> bool {
            self.rows
                .get(row as usize)
                .map(|entry| entry.is_directory)
                .unwrap_or(false)
        }

        #[qslot]
        fn is_selected_at(&self, row: i32) -> bool {
            self.rows
                .get(row as usize)
                .is_some_and(|entry| entry.selected)
        }

        /// Repaints only the flags that moved, widened by one row on each side so
        /// the selection block's neighbours update their outer corners as well.
        fn publish_selection(&mut self, runs: Vec<Run>) {
            let count = self.selection.count();
            if self.selected_count != count {
                self.selected_count = count;
                self.selected_count_changed();
            }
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

        /// Selection uses the same row-based contract as the directory and
        /// search models, so a range never round-trips one id per row.
        #[qslot]
        fn select_only(&mut self, row: i32) {
            let row = usize::try_from(row).unwrap_or(usize::MAX);
            let runs = self.selection.select_only(&mut self.rows, row);
            self.publish_selection(runs);
        }

        #[qslot]
        fn toggle_at(&mut self, row: i32) {
            let Ok(row) = usize::try_from(row) else {
                return;
            };
            let runs = self.selection.toggle(&mut self.rows, row);
            self.publish_selection(runs);
        }

        #[qslot]
        fn select_range(&mut self, first: i32, last: i32) {
            let runs = self.selection.select_range(&mut self.rows, first, last);
            self.publish_selection(runs);
        }

        #[qslot]
        fn select_all(&mut self) {
            let runs = self.selection.select_all(&mut self.rows);
            self.publish_selection(runs);
        }

        #[qslot]
        fn clear_selection(&mut self) {
            let runs = self.selection.clear(&mut self.rows);
            self.publish_selection(runs);
        }

        /// The selected system trash ids, in display order.
        #[qslot]
        fn selected_ids(&mut self) -> Vec<String> {
            if self.selection.count() == 0 {
                return Vec::new();
            }
            let Self {
                rows, selection, ..
            } = self;
            let indices = selection.ensure_indices(rows);
            let mut ids = Vec::with_capacity(indices.len());
            for &index in indices {
                if let Some(row) = rows.get(index) {
                    ids.push(row.entry_id.clone());
                }
            }
            ids
        }

        fn apply_result(
            &mut self,
            generation: u64,
            result: Result<Vec<TrashEntry>, FileSystemError>,
        ) {
            if self.generation != generation {
                return;
            }

            match result {
                Ok(entries) => {
                    self.all_rows = entries.iter().map(TrashRow::from_entry).collect();
                    let total_count = self.all_rows.len() as i32;
                    if self.total_count != total_count {
                        self.total_count = total_count;
                        self.total_count_changed();
                    }
                    self.rebuild_visible_rows(false);
                }
                Err(error) => {
                    self.all_rows.clear();
                    if self.total_count != 0 {
                        self.total_count = 0;
                        self.total_count_changed();
                    }
                    self.replace_rows(Vec::new(), None);
                    self.count = 0;
                    self.count_changed();
                    self.status = "Could not read Trash".to_owned();
                    self.status_changed();
                    self.error = error.to_string();
                    self.error_changed();
                }
            }
            self.loaded = true;
            self.loaded_changed();
        }

        fn rebuild_visible_rows(&mut self, preserve_selection: bool) {
            let selected_ids: Option<std::collections::HashSet<String>> = preserve_selection
                .then(|| {
                    self.rows
                        .iter()
                        .filter(|row| row.selected)
                        .map(|row| row.entry_id.clone())
                        .collect()
                });

            let mut visible: Vec<TrashRow> = self
                .all_rows
                .iter()
                .filter(|row| trash_row_matches(row, &self.filter_text))
                .cloned()
                .collect();
            let ascending = self.sort_order == "asc";
            let key = self.sort_key.clone();
            visible.sort_by(|left, right| compare_trash_rows(left, right, &key, ascending));

            let total_bytes: u64 = visible.iter().filter_map(|row| row.size_bytes).sum();
            let count = visible.len() as i32;
            let status = summary(visible.len(), total_bytes);
            self.replace_rows(visible, selected_ids.as_ref());
            if self.count != count {
                self.count = count;
                self.count_changed();
            }
            self.status = status;
            self.status_changed();
        }

        fn replace_rows(
            &mut self,
            mut rows: Vec<TrashRow>,
            keep_selected: Option<&std::collections::HashSet<String>>,
        ) {
            self.begin_reset_model();
            self.selection.reset();
            if let Some(selected_ids) = keep_selected
                && !selected_ids.is_empty()
            {
                let indices: Vec<usize> = rows
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| selected_ids.contains(&row.entry_id))
                    .map(|(index, _)| index)
                    .collect();
                self.selection.select_indices(&mut rows, indices);
            }
            self.rows = rows;
            self.end_reset_model();
            let next_count = self.selection.count();
            if self.selected_count != next_count {
                self.selected_count = next_count;
                self.selected_count_changed();
            }
        }
    }
}

pub use rows::TrashModel;

impl QmlElement for TrashModel {
    const URI: &str = "dae";
    const ELEMENT_NAME: &str = "TrashModel";
    const MINOR_VERSION: u8 = 0;
    const MAJOR_VERSION: u8 = 1;
    const IS_SINGLETON: bool = false;
}

fn summary(count: usize, total_bytes: u64) -> String {
    if count == 0 {
        return "Trash is empty".to_owned();
    }
    if total_bytes > 0 {
        format!("Items: {count} · {}", format::size(total_bytes))
    } else {
        format!("Items: {count}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(time_deleted: i64, size_bytes: Option<u64>, is_directory: bool) -> TrashEntry {
        TrashEntry {
            id: "id-1".to_owned(),
            name: "note.txt".to_owned(),
            original_parent: "C:/Users/me/Documents".to_owned(),
            time_deleted,
            is_directory,
            size_bytes,
        }
    }

    #[test]
    fn an_unknown_deletion_time_is_a_dash() {
        assert_eq!(deleted_text(0), "—");
        assert_eq!(deleted_text(-1), "—");
    }

    #[test]
    fn a_known_deletion_time_uses_the_listing_format() {
        // The trash column and the listing share one formatter; assert the
        // relationship instead of a wall-clock string so the test does not
        // depend on the machine's time zone.
        let seconds = 1_792_886_400i64;
        assert_eq!(
            deleted_text(seconds),
            crate::format::timestamp(seconds as u64 * 1000)
        );
    }

    #[test]
    fn a_directory_has_no_size_and_a_file_does() {
        let directory = TrashRow::from_entry(&entry(1, None, true));
        assert_eq!(directory.size_text, "—");
        assert!(directory.is_directory);

        let file = TrashRow::from_entry(&entry(1, Some(2_048), false));
        assert_eq!(file.size_text, "2.0 KiB");
    }

    #[test]
    fn the_summary_counts_entries_and_their_bytes() {
        assert_eq!(summary(0, 0), "Trash is empty");
        assert_eq!(summary(1, 0), "Items: 1");
        assert_eq!(summary(2, 2_048), "Items: 2 · 2.0 KiB");
    }

    #[test]
    fn selection_uses_trash_ids_so_equal_names_cannot_collide() {
        let rows = (0..3)
            .map(|index| {
                let mut item = entry(1, Some(1), false);
                item.id = format!("trash-{index}");
                item.name = "report.txt".to_owned();
                TrashRow::from_entry(&item)
            })
            .collect::<Vec<_>>();
        let mut rows = rows;
        let mut selection = Selection::default();

        // Two files deleted from different folders can share a display name.
        // Selecting the middle one must still address exactly its own id.
        selection.select_only(&mut rows, 1);
        assert_eq!(selection.count(), 1);
        assert_eq!(selection.selected_keys(&rows), vec!["trash-1".to_owned()]);
        assert!(rows[1].selected);
        assert!(!rows[0].selected && !rows[2].selected);

        // A Shift range is one model call and flags every row in it.
        selection.select_range(&mut rows, 0, 2);
        assert_eq!(selection.count(), 3);
        assert_eq!(
            selection.selected_keys(&rows),
            vec![
                "trash-0".to_owned(),
                "trash-1".to_owned(),
                "trash-2".to_owned()
            ]
        );
    }

    #[test]
    fn filtering_matches_name_location_and_pinyin() {
        let mut e = entry(10, Some(100), false);
        e.name = "项目文档.docx".to_owned();
        e.original_parent = "/home/me/Work".to_owned();
        let row = TrashRow::from_entry(&e);
        assert!(trash_row_matches(&row, ""));
        assert!(trash_row_matches(&row, "work"));
        assert!(trash_row_matches(&row, "xmwd"));
        assert!(!trash_row_matches(&row, "music"));
    }

    #[test]
    fn sorting_uses_raw_sizes_timestamps_and_natural_names() {
        let mut a = entry(100, Some(900), false);
        a.name = "item2.txt".to_owned();
        a.original_parent = "/b".to_owned();
        let mut b = entry(200, Some(1024), false);
        b.name = "item10.txt".to_owned();
        b.original_parent = "/a".to_owned();
        let ra = TrashRow::from_entry(&a);
        let rb = TrashRow::from_entry(&b);
        assert_eq!(compare_trash_rows(&ra, &rb, "name", true), std::cmp::Ordering::Less);
        assert_eq!(compare_trash_rows(&ra, &rb, "location", true), std::cmp::Ordering::Greater);
        assert_eq!(compare_trash_rows(&ra, &rb, "size", false), std::cmp::Ordering::Greater);
        assert_eq!(compare_trash_rows(&ra, &rb, "deleted", false), std::cmp::Ordering::Greater);
    }
}
