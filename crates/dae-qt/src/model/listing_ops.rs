//! Extracted `DirectoryListModel` methods for `listing_ops`.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use dae_core::fs::entry_codec::{self, RowMetadata};
use dae_core::fs::listing;
use dae_core::fs::url::Scheme;
use dae_core::fs::vfs;
use dae_core::fs::watch;
use dae_core::host::Host;
use dae_core::types::{Breadcrumb, DirectoryEntry, EntryKind};
use qtbridge::qtbridge_type_lib::QModelIndex;
use qtbridge::{QAbstractItemModel, QAbstractItemModelBase, QObjectHolder, QmlObject};

use super::DirectoryListModel;
use super::filtering::*;
use super::grouping::*;
use super::patch::*;
use super::row::*;
use super::sorting::*;
use super::stream::*;
use crate::selection::Selection;

const LARGE_DIR_TRIM_THRESHOLD: usize = 4_096;
const VIEWPORT_METADATA_BUFFER: usize = 128;

impl DirectoryListModel {
    pub(super) fn load_impl(&mut self, path: String) {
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
        let previous_path = self.path.clone();
        let previous_flattened = self.flattened;
        if !refreshing {
            // A view can only remember where it was scrolled before the reset
            // below; afterwards the rows — and the position with them — are gone.
            self.emit_about_to_reload();
            let nav_token = self.nav_scope.reset();
            self.tag_scope.reset_under(&nav_token);
            if !previous_path.is_empty() {
                watch::unwatch_directory(self.watcher_id.clone());
                if dae_core::fs::directory_cache::global().active_watcher_count(&previous_path)
                    == 0
                {
                    dae_core::scheduler::global()
                        .cancel_directory_thumbnails(&previous_path, previous_flattened);
                }
            }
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
            rust.custom_values_generation = rust.custom_values_generation.wrapping_add(1);
            if !refreshing {
                rust.custom_values_cache.clear();
            }
            // A pending filter answer describes the listing about to be
            // replaced; every load starts with a clean filter cache.
            rust.filter_request = rust.filter_request.wrapping_add(1);
            rust.filtering = false;
            rust.metadata_pending = false;
            rust.metadata_index = None;
            rust.reset_viewport_metadata_state();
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
            let was_large = self.rows.len() >= LARGE_DIR_TRIM_THRESHOLD;
            self.begin_reset_model();
            {
                let rust = &mut *self;
                rust.generation = generation;
                if was_large {
                    rust.rows = Vec::new();
                    rust.base = String::new();
                    rust.tags_cache = HashMap::new();
                    rust.custom_values_cache = HashMap::new();
                    rust.folder_sizes = HashMap::new();
                } else {
                    rust.rows.clear();
                    rust.base.clear();
                    rust.folder_sizes.clear();
                }
                rust.instant_unfiltered = None;
                rust.compare_unfiltered = None;
                rust.expanded_tree_dirs.clear();
                rust.tree_load_seq = rust.tree_load_seq.wrapping_add(1);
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
            if was_large {
                crate::allocator::schedule_idle_trim(3_000);
            }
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
        let cache_policy = if refreshing {
            listing::ListingCachePolicy::BypassAndRefresh
        } else {
            listing::ListingCachePolicy::ReuseIfFresh
        };

        std::thread::spawn(move || {
            if remote {
                match vfs::resolve(&requested_path) {
                    Ok(backend) => {
                        match listing::open_backend_streamed_listing_with_policy(
                            watch_host,
                            backend,
                            requested_path.clone(),
                            stream_id,
                            Some(watcher_id),
                            worker.clone(),
                            cache_policy,
                        ) {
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
            } else {
                listing::open_streamed_listing_with_policy(
                    watch_host,
                    PathBuf::from(&requested_path),
                    stream_id,
                    Some(watcher_id),
                    worker.clone(),
                    lazy_metadata,
                    cache_policy,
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

    pub(super) fn reload_impl(&mut self) {
        let path = self.path.clone();
        if !path.is_empty() {
            self.load_impl(path);
        }
    }

    pub(super) fn load_elevated_impl(&mut self) {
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
        let nav_token = self.nav_scope.reset();
        self.tag_scope.reset_under(&nav_token);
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
            rust.reset_viewport_metadata_state();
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

    /// Adopts `next`, recomputes the section labels it implies and re-sorts.
    /// A tag order or tag grouping needs every row's tags first; that read is
    /// started here and re-applies the sort when it lands.
    pub(super) fn apply_order(&mut self, next: ViewOrder) {
        if self.order == next {
            return;
        }
        if self.metadata_pending && order_uses_metadata(&next) {
            self.order = next;
            self.reload_impl();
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

    pub(super) fn set_filters_impl(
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
            self.reload_impl();
            return;
        }
        if !self.path.is_empty() && !self.try_start_memory_filter(&previous) {
            self.invalidate_filter_job();
            self.reload_impl();
        }
    }

    pub(super) fn set_flattened_impl(&mut self, value: bool) {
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
            self.reload_impl();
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
        self.reset_viewport_metadata_state();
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
        self.emit_archive_password_required(archive_target, message);
    }

    /// Filters already-loaded rows in memory (supporting literal substrings
    /// and Pinyin) without touching disk. Passing an empty string restores
    /// the unfiltered snapshot immediately.
    pub(super) fn set_instant_filter_impl(&mut self, query: String) {
        let next = query.trim().to_owned();
        if self.instant_filter == next {
            return;
        }
        if self.metadata_pending && !next.is_empty() {
            self.set_instant_filter_prop(next);
            self.reload_impl();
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
                self.emit_about_to_reload();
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
        self.emit_about_to_reload();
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
    pub(super) fn resort_rows(&mut self) {
        let order = self.order;
        // A sync re-sort supersedes any worker sort still in flight: its
        // permutation no longer describes the rows this call is about to sort.
        {
            let rust = &mut *self;
            rust.sorting = false;
            rust.sort_request = rust.sort_request.wrapping_add(1);
            rust.metadata_index = None;
        }
        self.emit_about_to_reload();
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
        self.emit_sort_applied();
        if self.metadata_pending {
            self.request_visible_metadata_for_current_viewport();
        }
    }

    /// Whether the current listing shape can be filtered from an unfiltered
    /// in-memory row cache. Flat listings stream every descendant (hidden
    /// ancestors marked on their rows) so the raw cache covers hidden
    /// toggles too; tree rows carry expanded children and comparison
    /// diff-only views have their own snapshot, so those keep the reload path.
    pub(super) fn filter_cache_eligible(&self) -> bool {
        !self.tree_mode && !self.compare_diff_only && self.compare_unfiltered.is_none()
    }

    /// A filter-aware view keeps its unfiltered rows; the plain listing
    /// keeps none and seeds the cache when the first filter is applied.
    pub(super) fn wants_filter_cache(&self) -> bool {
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

    pub(super) fn can_memory_filter(&self) -> bool {
        self.finished
            && self.stream_id.is_none()
            && self.refresh.is_none()
            && self.refresh_sort.is_none()
            && !self.load_failed
            && !self.closed
            && self.filter_cache_eligible()
    }

    pub(super) fn invalidate_filter_job(&mut self) {
        self.filter_request = self.filter_request.wrapping_add(1);
        self.filtering = false;
    }

    /// Runs the filter predicate and ordering on a worker over the cached
    /// unfiltered rows. The visible rows stay in place until the replacement
    /// lands, so the view never flashes empty between filter states.
    pub(super) fn start_filter_worker(&mut self, cache: Arc<Vec<StoredRow>>) {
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
    pub(super) fn try_start_memory_filter(&mut self, previous: &RowFilter) -> bool {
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

    pub(super) fn apply_filter_result(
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
            self.reload_impl();
            return;
        }
        if self.order != ticket.order || self.filter != ticket.filter {
            if let Some(cache) = self.filter_cache.clone() {
                self.start_filter_worker(cache);
            } else {
                self.filtering = false;
                self.reload_impl();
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
            self.reload_impl();
        }
    }

    /// Applies the visibility filter to a batch that is about to be appended.
    /// A refresh stage is left unfiltered: it is filtered once, at the swap,
    /// so a filter that changed during the read is honoured too.
    pub(super) fn keep_visible(&self, rows: Vec<StoredRow>) -> Vec<StoredRow> {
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
    pub(super) fn publish_counts(&mut self) {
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

    pub(super) fn dispose_impl(&mut self) {
        self.nav_scope.cancel();
        self.tag_scope.cancel();
        let previous_path = self.path.clone();
        let previous_flattened = self.flattened;
        watch::unwatch_directory(self.watcher_id.clone());
        if !previous_path.is_empty()
            && dae_core::fs::directory_cache::global().active_watcher_count(&previous_path) == 0
        {
            dae_core::scheduler::global()
                .cancel_directory_thumbnails(&previous_path, previous_flattened);
        }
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
            rust.reset_viewport_metadata_state();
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
    pub(super) fn adopt_breadcrumbs(&mut self, breadcrumbs: Vec<Breadcrumb>) {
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
    pub(super) fn schedule_link_checks<'a>(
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
        let cancel = self.nav_scope.child_token();
        let thread = self.get_thread_handle();
        crate::runtime::spawn_in_lane(
            dae_core::scheduler::TaskLane::LinkCheck,
            dae_core::scheduler::Priority::Low,
            cancel.clone(),
            async move {
                let worker_cancel = cancel.clone();
                let Ok(results) = tokio::task::spawn_blocking(move || {
                    let mut out = Vec::with_capacity(candidates.len());
                    for path in candidates {
                        if worker_cancel.is_cancelled() {
                            return None;
                        }
                        let broken = std::fs::metadata(&path).is_err();
                        out.push((path, broken));
                    }
                    Some(out)
                })
                .await
                else {
                    return;
                };
                if let Some(results) = results
                    && !cancel.is_cancelled()
                {
                    thread.invoke_mut(move |model| model.apply_link_results(generation, results));
                }
            },
        );
    }

    /// Publishes the background link verdicts. A batch that navigated away
    /// is dropped by the generation check; rows that moved or vanished are
    /// simply not found.
    pub(super) fn apply_link_results(&mut self, generation: u64, results: Vec<(String, bool)>) {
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
            self.reset_viewport_metadata_state();
            self.publish_counts();
        }
    }

    pub(super) fn reset_viewport_metadata_state(&mut self) {
        if let Some(cancel) = self.viewport_metadata_cancel.take() {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        #[cfg(target_os = "linux")]
        {
            self.viewport_metadata_reader = None;
        }
        self.viewport_metadata_in_flight.clear();
        self.last_visible_range = (0, 64);
        self.unloaded_metadata_count = 0;
    }

    pub(super) fn request_visible_metadata_impl(&mut self, first: i32, last: i32) {
        let first_idx = usize::try_from(first).unwrap_or(0);
        let last_idx = usize::try_from(last).unwrap_or(first_idx).max(first_idx);
        self.last_visible_range = (first_idx, last_idx);
        self.request_visible_metadata_for_current_viewport();
    }

    pub(super) fn request_visible_metadata_for_current_viewport(&mut self) {
        #[cfg(not(target_os = "linux"))]
        {
            return;
        }
        #[cfg(target_os = "linux")]
        {
            use std::sync::atomic::{AtomicBool, Ordering};

            if !self.metadata_pending || self.remote || self.closed || self.rows.is_empty() {
                return;
            }
            if self.unloaded_metadata_count == 0 {
                if self.finished {
                    self.metadata_pending = false;
                    self.metadata_index = None;
                    self.reset_viewport_metadata_state();
                }
                return;
            }

            let (first, last) = self.last_visible_range;
            let (visible_items, buffer_items) = plan_viewport_metadata(
                &self.rows,
                first,
                last,
                VIEWPORT_METADATA_BUFFER,
                &self.viewport_metadata_in_flight,
            );
            if visible_items.is_empty() && buffer_items.is_empty() {
                return;
            }

            // Supersede any stale batch when the new viewport introduces
            // unloaded visible rows that are not already in flight.
            if !visible_items.is_empty()
                && let Some(prev) = self.viewport_metadata_cancel.take()
            {
                prev.store(true, Ordering::Relaxed);
                self.viewport_metadata_in_flight.clear();
            }

            let (visible_items, buffer_items) = plan_viewport_metadata(
                &self.rows,
                first,
                last,
                VIEWPORT_METADATA_BUFFER,
                &self.viewport_metadata_in_flight,
            );
            if visible_items.is_empty() && buffer_items.is_empty() {
                return;
            }

            for &(token, _) in visible_items.iter().chain(buffer_items.iter()) {
                self.viewport_metadata_in_flight.insert(token);
            }

            let reader = match self.viewport_metadata_reader.clone() {
                Some(reader) => reader,
                None => {
                    let dir_path = self.base.clone();
                    let Ok(opened) =
                        dae_core::fs::local::LazyMetadataReader::open(std::path::Path::new(&dir_path))
                    else {
                        self.viewport_metadata_in_flight.clear();
                        return;
                    };
                    let arc = Arc::new(opened);
                    self.viewport_metadata_reader = Some(Arc::clone(&arc));
                    arc
                }
            };

            let cancel = Arc::new(AtomicBool::new(false));
            self.viewport_metadata_cancel = Some(Arc::clone(&cancel));
            let nav_token = self.nav_scope.child_token();
            let generation = self.generation;
            let thread = self.get_thread_handle();

            crate::runtime::spawn_in_lane(
                dae_core::scheduler::TaskLane::LinkCheck,
                dae_core::scheduler::Priority::High,
                nav_token.clone(),
                async move {
                    let cancel_worker = Arc::clone(&cancel);
                    let reader_vis = Arc::clone(&reader);
                    if !visible_items.is_empty() {
                        let requested_tokens: Vec<u32> =
                            visible_items.iter().map(|&(t, _)| t).collect();
                        let updates = tokio::task::spawn_blocking(move || {
                            reader_vis.stat_batch(&visible_items, &cancel_worker)
                        })
                        .await
                        .unwrap_or_default();
                        if !cancel.load(Ordering::Relaxed) && !nav_token.is_cancelled() {
                            let _ = thread.invoke_mut(move |model| {
                                model.apply_viewport_metadata(generation, requested_tokens, updates)
                            });
                        }
                    }

                    if !buffer_items.is_empty()
                        && !cancel.load(Ordering::Relaxed)
                        && !nav_token.is_cancelled()
                    {
                        let cancel_worker = Arc::clone(&cancel);
                        let reader_buf = Arc::clone(&reader);
                        let requested_tokens: Vec<u32> =
                            buffer_items.iter().map(|&(t, _)| t).collect();
                        let updates = tokio::task::spawn_blocking(move || {
                            reader_buf.stat_batch(&buffer_items, &cancel_worker)
                        })
                        .await
                        .unwrap_or_default();
                        if !cancel.load(Ordering::Relaxed) && !nav_token.is_cancelled() {
                            let _ = thread.invoke_mut(move |model| {
                                model.apply_viewport_metadata(generation, requested_tokens, updates)
                            });
                        }
                    }
                },
            );
        }
    }

    pub(super) fn apply_viewport_metadata(
        &mut self,
        generation: u64,
        requested_tokens: Vec<u32>,
        updates: Vec<RowMetadata>,
    ) {
        if self.closed || self.generation != generation {
            return;
        }
        for token in requested_tokens {
            self.viewport_metadata_in_flight.remove(&token);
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
                self.unloaded_metadata_count = self
                    .unloaded_metadata_count
                    .saturating_sub(changed.len());
                let mut changed = changed;
                changed.sort_unstable();
                let parent = QModelIndex::default();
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
                if self.selection.count() > 0 {
                    self.publish_selection_count();
                }
            }
        }
        if self.unloaded_metadata_count == 0 && self.finished {
            self.metadata_pending = false;
            self.metadata_index = None;
            self.reset_viewport_metadata_state();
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
    pub(super) fn decorate_rows(&self, rows: &mut [StoredRow]) {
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
            {
                let start = first as usize;
                let count = added as usize;
                let Self {
                    rows,
                    metadata_index,
                    unloaded_metadata_count,
                    ..
                } = self;
                for (offset, row) in rows[start..start + count].iter().enumerate() {
                    if !row.metadata_loaded {
                        *unloaded_metadata_count = unloaded_metadata_count.saturating_add(1);
                        if let Some(index) = metadata_index.as_mut() {
                            index.insert(row.metadata_token, start + offset);
                        }
                    }
                }
            }
            self.set_loaded(first + added);
            self.publish_selection_count();
            if self.metadata_pending {
                self.request_visible_metadata_for_current_viewport();
            }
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
            if self.rows.len() >= LARGE_DIR_TRIM_THRESHOLD {
                crate::allocator::schedule_idle_trim(5_000);
            }
            // A change arrived during this read, so the rows just shown may
            // already be stale. Re-read now that the stream is over instead of
            // cancelling it mid-flight.
            if pending {
                self.reload_impl();
            }
        }
    }

    pub(super) fn sort_at_completion(&mut self) {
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
    pub(super) fn start_worker_sort(&mut self) {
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
    pub(super) fn apply_worker_sort(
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
        self.emit_about_to_reload();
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
        self.emit_sort_applied();
        if self.metadata_pending {
            self.request_visible_metadata_for_current_viewport();
        }
    }

    /// Applies a completed refresh. The new rows are already in hand, so the
    /// model can edit itself in place: the diff keeps every unchanged row and
    /// only inserts, removes or replaces the ones that differ. A full reset is
    /// reserved for a refresh that also changes the base or path, where the
    /// rows would address different files.
    pub(super) fn finish_refresh(&mut self, generation: u64) {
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
    pub(super) fn start_refresh_sort(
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
    pub(super) fn apply_refresh_sort(&mut self, ticket: SortTicket, perm: Vec<u32>) {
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
    pub(super) fn apply_refresh(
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
            self.emit_about_to_reload();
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
            self.reload_impl();
        }
    }

    /// Turns `fresh` into the smallest set of row operations that reaches it
    /// from the rows on screen. Unchanged rows keep their delegates, so a
    /// create/delete does not rebuild the whole view. `keep` holds the selected
    /// rows' keys: the ones that were re-inserted get their flags back, and the
    /// ones that are gone leave the count with them.
    pub(super) fn apply_refreshed_rows(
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
                self.reload_impl();
            }
        }
    }

    /// The state checks shared by both watcher patch destinations: a local
    /// finished view with no stream, sort, filter job or burst too large to
    /// resolve against the current rows.
    pub(super) fn can_resolve_patch(&self, names: &[String]) -> bool {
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
    pub(super) fn can_patch(&self, names: &[String]) -> bool {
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
    pub(super) fn can_patch_filtered_cache(&self, names: &[String]) -> bool {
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
    pub(super) fn patch_rows(&mut self, names: Vec<String>) {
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
    pub(super) fn patch_filter_cache(&mut self, names: Vec<String>) {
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

    pub(super) fn apply_filter_cache_patch(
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
            self.reload_impl();
            return;
        }
        let Ok(entries) = result else {
            log::debug!(
                target: "dae::listing",
                "watcher: filtered cache read failed, re-reading {}",
                self.path
            );
            self.reload_impl();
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
            self.reload_impl();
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

    pub(super) fn apply_patch(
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
            self.reload_impl();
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
            self.reload_impl();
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
            self.reload_impl();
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
    pub(super) fn apply_row_patch(&mut self, patch: RowPatch) {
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

    pub(super) fn mark_failed(&mut self, generation: u64, message: String) {
        if self.generation != generation {
            return;
        }
        self.stream_id = None;
        self.reload_pending = false;
        self.metadata_pending = false;
        self.metadata_index = None;
        self.reset_viewport_metadata_state();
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
