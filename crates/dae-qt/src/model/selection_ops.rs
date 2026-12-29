//! Extracted `DirectoryListModel` methods for `selection_ops`.

use std::collections::BTreeMap;

use dae_core::types::EntryKind;
use qtbridge::qtbridge_type_lib::QModelIndex;
use qtbridge::{QAbstractItemModel, QAbstractItemModelBase};

use super::DirectoryListModel;
use super::filtering::*;
use super::patch::*;
use super::row::*;
use crate::selection::{Band, Run};

impl DirectoryListModel {
    pub(super) fn selection_breakdown_impl(&mut self) -> String {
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
    pub(super) fn publish_selection(&mut self, runs: Vec<Run>) {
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

    pub(super) fn publish_selection_count(&mut self) {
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

    pub(super) fn select_only_impl(&mut self, row: i32) {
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

    pub(super) fn toggle_at_impl(&mut self, row: i32) {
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

    pub(super) fn select_range_impl(&mut self, first: i32, last: i32) {
        let runs = {
            let Self {
                rows, selection, ..
            } = self;
            selection.select_range(rows, first, last)
        };
        self.publish_selection(runs);
    }

    pub(super) fn select_all_impl(&mut self) {
        let runs = {
            let Self {
                rows, selection, ..
            } = self;
            selection.select_all(rows)
        };
        self.publish_selection(runs);
    }

    pub(super) fn clear_selection_impl(&mut self) {
        let runs = {
            let Self {
                rows, selection, ..
            } = self;
            selection.clear(rows)
        };
        self.publish_selection(runs);
    }

    pub(super) fn invert_selection_impl(&mut self) {
        let runs = {
            let Self {
                rows, selection, ..
            } = self;
            selection.invert(rows)
        };
        self.publish_selection(runs);
    }

    pub(super) fn select_family_impl(&mut self, family: String) -> i32 {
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

    pub(super) fn select_by_pattern_impl(&mut self, pattern: String) -> i32 {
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

    pub(super) fn select_same_extension_impl(&mut self, path: String) -> i32 {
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

    pub(super) fn select_files_only_impl(&mut self) -> i32 {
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

    pub(super) fn select_dirs_only_impl(&mut self) -> i32 {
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

    pub(super) fn selection_snapshot_impl(&mut self) -> String {
        let Self {
            rows, selection, ..
        } = self;
        selection.snapshot(rows)
    }

    pub(super) fn restore_selection_snapshot_impl(&mut self, snapshot: String) {
        let runs = {
            let Self {
                rows, selection, ..
            } = self;
            selection.restore_snapshot(rows, &snapshot)
        };
        self.publish_selection(runs);
    }

    pub(super) fn set_selected_paths_impl(&mut self, paths: Vec<String>) {
        let base = self.base.to_string();
        let runs = {
            let Self {
                rows, selection, ..
            } = self;
            selection.restore(rows, &paths, &base)
        };
        self.publish_selection(runs);
    }

    pub(super) fn selected_paths_impl(&mut self) -> Vec<String> {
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

    pub(super) fn begin_marquee_impl(&mut self, keep: bool) {
        let runs = {
            let Self {
                rows, selection, ..
            } = self;
            selection.begin_marquee(rows, keep)
        };
        self.publish_selection(runs);
    }

    pub(super) fn marquee_cells_impl(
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

    pub(super) fn end_marquee_impl(&mut self) {
        self.selection.end_marquee();
    }
}
