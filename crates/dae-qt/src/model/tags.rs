//! Extracted `DirectoryListModel` methods for `tags`.

use std::collections::HashMap;

use qtbridge::qtbridge_type_lib::QModelIndex;
use qtbridge::{QAbstractItemModel, QAbstractItemModelBase, QmlObject};

use super::DirectoryListModel;
use super::grouping::*;
use super::patch::*;
use super::row::*;
use super::sorting::*;
use super::stream::*;

impl DirectoryListModel {
    pub(super) fn request_tags_impl(&mut self, first: i32, last: i32) {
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

    pub(super) fn refresh_tags_impl(&mut self, paths: Vec<String>) {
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
        let nav_token = self.nav_scope.token();
        self.tag_scope.reset_under(&nav_token);
        // A tag edit can change a sort or grouping that reads the tags, so a
        // refresh also re-runs the order once the new ids are in.
        self.start_tag_load(paths, false, None);
    }

    /// Reads `paths`' tags on a blocking thread. Results carry the load's
    /// generation and the tag epoch; a load that started before an edit (or
    /// before a navigation) is dropped instead of repainting stale ids.
    pub(super) fn start_tag_load(&mut self, paths: Vec<String>, full: bool, rows: Option<Vec<usize>>) {
        let generation = self.generation;
        let epoch = self.tag_generation;
        let cancel = self.tag_scope.child_token();
        let priority = if full {
            dae_core::scheduler::Priority::Low
        } else {
            dae_core::scheduler::Priority::Normal
        };
        let thread = self.get_thread_handle();
        crate::runtime::spawn_in_lane(
            dae_core::scheduler::TaskLane::Tags,
            priority,
            cancel.clone(),
            async move {
                let worker_cancel = cancel.clone();
                let read = tokio::task::spawn_blocking(move || {
                    dae_core::fs::tags::tags_for_cancellable(&paths, &worker_cancel)
                });
                if let Ok(Some(entries)) = read.await
                    && !cancel.is_cancelled()
                {
                    let _ = thread.invoke_mut(move |model| {
                        model.adopt_tags(generation, epoch, full, rows, entries)
                    });
                }
            },
        );
    }

    pub(super) fn start_full_tag_load(&mut self) {
        if self.rows.is_empty() || self.tags_complete {
            return;
        }
        let paths = tag_load_paths(&self.rows, &self.base);
        self.start_tag_load(paths, true, None);
    }

    pub(super) fn adopt_tags(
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
    pub(super) fn emit_tag_roles(&mut self) {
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
    pub(super) fn emit_group_role(&mut self) {
        let count = self.rows.len();
        if count == 0 {
            return;
        }
            let parent = QModelIndex::default();
            let top = self.index(0, 0, &parent);
            let bottom = self.index(count as i32 - 1, 0, &parent);
            self.data_changed(&top, &bottom);

    }

    pub(super) fn resort_if_needed(&mut self) {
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

    pub(super) fn refresh_tag_definitions_impl(&mut self) {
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

    /// The visible names of `ids`, in definition order. Unknown ids are
    /// dropped: a definition the user deleted must not keep painting.
    pub(super) fn tag_names(&self, ids: &[String]) -> String {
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

    pub(super) fn tag_colors(&self, ids: &[String]) -> String {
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
}
