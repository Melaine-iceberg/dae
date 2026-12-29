//! Extracted `DirectoryListModel` methods for WDX custom metadata columns.

use std::collections::HashMap;

use qtbridge::qtbridge_type_lib::QModelIndex;
use qtbridge::{QAbstractItemModel, QAbstractItemModelBase, QmlObject};

use super::{DirectoryListModel, ROLE_CUSTOM_VALUES};

impl DirectoryListModel {
    /// Requests lazy WDX custom column values for visible rows `[first..=last]`.
    pub(super) fn request_custom_columns_impl(
        &mut self,
        first: i32,
        last: i32,
        column_ids: Vec<String>,
    ) {
        if self.remote || column_ids.is_empty() || self.rows.is_empty() {
            return;
        }
        let registry = dae_core::extensions::global();
        if !registry.has_columns() {
            return;
        }
        let Ok(first) = usize::try_from(first) else {
            return;
        };
        let last = usize::try_from(last)
            .unwrap_or(usize::MAX)
            .min(self.rows.len().saturating_sub(1));
        if first > last || first >= self.rows.len() {
            return;
        }

        let mut entries: Vec<(String, String, bool, String)> = Vec::new();
        for row in &self.rows[first..=last] {
            let path = row.full_path(&self.base);
            let cached = self.custom_values_cache.get(&path);
            let needs_any = column_ids
                .iter()
                .any(|col_id| cached.is_none_or(|map| !map.contains_key(col_id)));
            if needs_any {
                let is_dir = row.kind == dae_core::types::EntryKind::Directory;
                let rev = format!(
                    "{}-{}",
                    row.modified_at.unwrap_or(0),
                    row.size.unwrap_or(0)
                );
                entries.push((path, row.name.clone(), is_dir, rev));
            }
        }
        if entries.is_empty() {
            return;
        }

        let generation = self.generation;
        let epoch = self.custom_values_generation;
        let cancel = self.nav_scope.child_token();
        let thread = self.get_thread_handle();
        crate::runtime::spawn_in_lane(
            dae_core::scheduler::TaskLane::Extension,
            dae_core::scheduler::Priority::Low,
            cancel.clone(),
            async move {
                let worker_cancel = cancel.clone();
                let fetched = tokio::task::spawn_blocking(move || {
                    let mut per_path: HashMap<String, HashMap<String, String>> = HashMap::new();
                    let reg = dae_core::extensions::global();
                    for col_id in column_ids {
                        if worker_cancel.is_cancelled() {
                            return None;
                        }
                        let values = reg.fetch_column_values(&col_id, &entries, &worker_cancel);
                        for (path, _, _, _) in &entries {
                            let cell = values.get(path).cloned().unwrap_or_default();
                            per_path
                                .entry(path.clone())
                                .or_default()
                                .insert(col_id.clone(), cell);
                        }
                    }
                    Some(per_path)
                })
                .await;

                if let Ok(Some(per_path)) = fetched
                    && !cancel.is_cancelled()
                {
                    let _ = thread.invoke_mut(move |model| {
                        model.adopt_custom_columns(generation, epoch, per_path)
                    });
                }
            },
        );
    }

    pub(super) fn adopt_custom_columns(
        &mut self,
        generation: u64,
        epoch: u64,
        updates: HashMap<String, HashMap<String, String>>,
    ) {
        if self.generation != generation || self.custom_values_generation != epoch {
            return;
        }
        let mut changed_paths = std::collections::HashSet::new();
        for (path, cols) in updates {
            let entry = self.custom_values_cache.entry(path.clone()).or_default();
            let mut dirty = false;
            for (col_id, value) in cols {
                if entry.get(&col_id) != Some(&value) {
                    entry.insert(col_id, value);
                    dirty = true;
                }
            }
            if dirty {
                changed_paths.insert(path);
            }
        }
        if changed_paths.is_empty() {
            return;
        }

        let dirty_indices: Vec<i32> = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| {
                let path = row.full_path(&self.base);
                changed_paths.contains(&path).then_some(index as i32)
            })
            .collect();
        let parent = QModelIndex::default();
        let _ = ROLE_CUSTOM_VALUES;
        for row_index in dirty_indices {
            let cell = self.index(row_index, 0, &parent);
            self.data_changed(&cell, &cell);
        }
    }

    pub(super) fn custom_values_json_for(&self, row_path: &str) -> String {
        let Some(map) = self.custom_values_cache.get(row_path) else {
            return String::new();
        };
        if map.values().all(String::is_empty) {
            return String::new();
        }
        serde_json::to_string(map).unwrap_or_default()
    }
}
