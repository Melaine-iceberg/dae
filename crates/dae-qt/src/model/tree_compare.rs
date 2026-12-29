//! Extracted `DirectoryListModel` methods for `tree_compare`.

use std::collections::HashMap;

use dae_core::fs::vfs;
use dae_core::types::EntryKind;
use qtbridge::qtbridge_type_lib::QModelIndex;
use qtbridge::{QAbstractItemModel, QAbstractItemModelBase, QmlObject};

use super::DirectoryListModel;
use super::filtering::*;
use super::row::*;
use super::sorting::*;

impl DirectoryListModel {
    pub(super) fn set_tree_mode_impl(&mut self, value: bool) {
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
                    self.reload_impl();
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

    pub(super) fn toggle_tree_expand_impl(&mut self, row_index: i32) {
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

    pub(super) fn finish_expand_tree_dir(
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

    pub(super) fn set_compare_state_impl(&mut self, active: bool, diff_only: bool, statuses_json: String) {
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

    pub(super) fn rebuild_compare_diff_filter(&mut self) {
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
}
